//! Asks a hidden zsh what its completion system would offer, so every
//! completion function already installed on the machine works in Rain.

use std::{
    collections::HashMap,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

const HELPER: &str = include_str!("../../../assets/shell/capture/.zshrc");
const DONE: u8 = 0x1e;
/// Some tools take seconds the first time, for example while a Rust toolchain
/// is loading. Past this the helper is considered stuck.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Answers go stale as files and branches change.
const KEEP: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub value: String,
    pub description: String,
}

/// The parts of the user's shell environment that completions depend on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Environment {
    pub path: Option<String>,
    pub function_path: Option<String>,
}

struct Helper {
    dir: PathBuf,
    child: Box<dyn Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    done: Receiver<()>,
    number: u64,
    _master: Box<dyn MasterPty + Send>,
}

impl Helper {
    fn start(cache: &Path, environment: &Environment) -> Result<Self> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let unique = COUNT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("rain-complete-{}-{unique}", std::process::id()));
        fs::create_dir_all(&dir)?;
        fs::create_dir_all(cache)?;
        fs::write(dir.join(".zshrc"), HELPER)?;

        let mut hasher = DefaultHasher::new();
        environment.function_path.hash(&mut hasher);
        let dump = cache.join(format!("zcompdump-{:016x}", hasher.finish()));

        let mut command = CommandBuilder::new("/bin/zsh");
        command.args(["-d", "-i"]);
        command.env("ZDOTDIR", &dir);
        command.env("RAIN_CAPTURE", &dir);
        command.env("RAIN_CAPTURE_DUMP", dump);
        command.env("TERM", "dumb");
        if let Some(path) = &environment.path {
            command.env("PATH", path);
        }
        if let Some(path) = &environment.function_path {
            command.env("RAIN_FPATH", path);
        }
        let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 200, ..Default::default() })?;
        let child = pair.slave.spawn_command(command)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let (signal, done) = channel();
        std::thread::Builder::new().name("complete-read".into()).spawn(move || {
            let mut buffer = [0u8; 4096];
            while let Ok(n @ 1..) = reader.read(&mut buffer) {
                for _ in buffer[..n].iter().filter(|b| **b == DONE) {
                    if signal.send(()).is_err() {
                        return;
                    }
                }
            }
        })?;
        let helper = Self { dir, child, writer, done, number: 0, _master: pair.master };
        helper.done.recv_timeout(TIMEOUT).context("zsh did not start")?;
        Ok(helper)
    }

    fn ask(&mut self, cwd: &Path, line: &str) -> Result<Vec<Match>> {
        self.number += 1;
        let request = format!("{}\n{}\n{line}", self.number, cwd.display());
        fs::write(self.dir.join("request"), request)?;
        self.writer.write_all(b"\x14")?;
        self.writer.flush()?;
        self.done.recv_timeout(TIMEOUT).context("no answer in time")?;
        let response = fs::read(self.dir.join("response"))?;
        let response = String::from_utf8_lossy(&response);
        let mut lines = response.lines();
        if lines.next() != Some(self.number.to_string().as_str()) {
            bail!("answer to a different request");
        }
        let mut seen = std::collections::HashSet::new();
        Ok(lines
            .filter_map(|line| line.split_once('\x1f'))
            .filter(|(value, _)| !value.is_empty() && seen.insert(value.to_string()))
            .map(|(value, description)| Match {
                value: value.to_owned(),
                description: description.trim().to_owned(),
            })
            .collect())
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Request {
    cwd: PathBuf,
    line: String,
    reply: Sender<Arc<Vec<Match>>>,
}

type Cache = HashMap<(PathBuf, String), (Instant, Arc<Vec<Match>>)>;

/// Runs the helper on its own thread and remembers recent answers.
#[derive(Clone)]
pub struct Native {
    requests: Sender<Request>,
    cache: Arc<Mutex<Cache>>,
    environment: Arc<Mutex<Environment>>,
}

impl Native {
    pub fn new(cache_dir: PathBuf) -> Self {
        let (requests, incoming) = channel::<Request>();
        let cache = Arc::new(Mutex::new(Cache::new()));
        let environment = Arc::new(Mutex::new(Environment::default()));
        let native = Self { requests, cache: cache.clone(), environment: environment.clone() };
        let run = move || serve(&cache_dir, &incoming, &cache, &environment);
        if let Err(error) = std::thread::Builder::new().name("complete".into()).spawn(run) {
            log::error!("completions are limited: {error}");
        }
        native
    }

    pub fn set_environment(&self, environment: Environment) {
        *self.environment.lock().expect("not poisoned") = environment;
    }

    /// Forgets answers, because a command may have changed what they'd be.
    pub fn invalidate(&self) {
        self.cache.lock().expect("not poisoned").clear();
    }

    /// Asks for completions of `line`. The answer comes through the receiver,
    /// which disconnects if a newer request replaces this one.
    pub fn ask(&self, cwd: &Path, line: &str) -> Receiver<Arc<Vec<Match>>> {
        let (reply, answer) = channel();
        let key = (cwd.to_owned(), line.to_owned());
        if let Some((at, matches)) = self.cache.lock().expect("not poisoned").get(&key)
            && at.elapsed() < KEEP
        {
            let _ = reply.send(matches.clone());
            return answer;
        }
        let _ = self.requests.send(Request { cwd: key.0, line: key.1, reply });
        answer
    }
}

fn serve(
    cache_dir: &Path,
    incoming: &Receiver<Request>,
    cache: &Mutex<Cache>,
    environment: &Mutex<Environment>,
) {
    let mut helper: Option<(Environment, Helper)> = None;
    while let Ok(mut request) = incoming.recv() {
        // Only the newest request still matters.
        while let Ok(newer) = incoming.try_recv() {
            request = newer;
        }
        let wanted = environment.lock().expect("not poisoned").clone();
        if helper.as_ref().is_some_and(|(current, _)| *current != wanted) {
            helper = None;
        }
        if helper.is_none() {
            match Helper::start(cache_dir, &wanted) {
                Ok(started) => helper = Some((wanted, started)),
                Err(error) => {
                    log::warn!("could not start the completion helper: {error:#}");
                    continue;
                }
            }
        }
        let Some((_, running)) = &mut helper else { continue };
        match running.ask(&request.cwd, &request.line) {
            Ok(matches) => {
                let matches = Arc::new(matches);
                let mut cache = cache.lock().expect("not poisoned");
                cache.retain(|_, (at, _)| at.elapsed() < KEEP);
                cache.insert((request.cwd, request.line), (Instant::now(), matches.clone()));
                let _ = request.reply.send(matches);
            }
            Err(error) => {
                log::warn!("completion of {:?} failed: {error:#}", request.line);
                helper = None;
            }
        }
    }
}

/// Waits for an answer, returning early if it won't come.
pub fn wait(
    answer: &Receiver<Arc<Vec<Match>>>,
    limit: Duration,
) -> Result<Arc<Vec<Match>>, RecvTimeoutError> {
    answer.recv_timeout(limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn ask(native: &Native, cwd: &Path, line: &str) -> Vec<Match> {
        let answer = native.ask(cwd, line);
        wait(&answer, Duration::from_secs(8)).unwrap_or_else(|e| panic!("{line}: {e}")).to_vec()
    }

    #[test]
    fn answers_with_what_zsh_would_offer() {
        let cache = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let git = |arguments: &[&str]| {
            let done = Command::new("git").args(arguments).current_dir(work.path()).output().unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "x"]);
        git(&["branch", "feature/one"]);
        fs::write(work.path().join("My File.txt"), "").unwrap();
        let native = Native::new(cache.path().to_owned());

        let branches = ask(&native, work.path(), "git checkout ");
        assert!(branches.iter().any(|m| m.value == "feature/one"), "{branches:?}");
        let options = ask(&native, work.path(), "git commit --");
        let amend = options.iter().find(|m| m.value == "--amend").expect("--amend is offered");
        assert!(!amend.description.is_empty());
        let files = ask(&native, work.path(), "cat ");
        assert_eq!(files[0].value, "My File.txt", "names arrive without quoting");

        // A second request must not see the first one's answer.
        let start = Instant::now();
        assert_eq!(ask(&native, work.path(), "git commit --"), options);
        assert!(start.elapsed() < Duration::from_millis(50), "cached");
    }

    #[test]
    fn newer_requests_replace_waiting_ones() {
        let cache = tempfile::tempdir().unwrap();
        let native = Native::new(cache.path().to_owned());
        let root = Path::new("/");
        let start = Instant::now();
        let answers: Vec<_> = ["ls -", "cat -", "cp -", "mv -"].iter().map(|l| native.ask(root, l)).collect();
        let at_once = start.elapsed() < Duration::from_millis(20);
        let last = wait(answers.last().unwrap(), Duration::from_secs(8)).unwrap();
        assert!(last.iter().any(|m| m.value == "-i"), "{last:?}");
        // The helper was still starting, so those in between were dropped. On a
        // busy Mac it may have been faster than the requests.
        assert!(!at_once || answers[1].recv().is_err());
    }
}
