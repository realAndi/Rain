//! Command history, and the inline suggestion drawn from it.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::lex;

/// Commands kept in memory. The file is trimmed to this many when it doubles.
const MAX_ENTRIES: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(rename = "c")]
    pub command: String,
    #[serde(rename = "d", default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(rename = "x", default)]
    pub exit: i32,
    /// Seconds since the epoch, or 0 if unknown.
    #[serde(rename = "t", default)]
    pub at: u64,
}

#[derive(Debug, Default)]
struct Stats {
    count: u32,
    failures: u32,
    last: u64,
    /// Position in history, which orders entries that have no time.
    order: usize,
    directories: HashMap<PathBuf, u32>,
}

#[derive(Debug, Default)]
pub struct History {
    path: Option<PathBuf>,
    entries: Vec<Entry>,
    commands: BTreeMap<String, Stats>,
    /// What was run right after a command, and how often.
    followers: HashMap<String, HashMap<String, u32>>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl History {
    /// Loads Rain's history from `path`, merged with the shell's own.
    pub fn load(path: PathBuf, shell_history: &[PathBuf]) -> Self {
        let mut own: Vec<Entry> = fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        if own.len() > MAX_ENTRIES * 2 {
            own.drain(..own.len() - MAX_ENTRIES);
            if let Err(error) = rewrite(&path, &own) {
                log::warn!("could not trim the history file: {error}");
            }
        }
        // The shell records commands run in Rain too. Same command within two
        // seconds is the same run.
        let seen: HashSet<(&str, u64)> =
            own.iter().map(|entry| (entry.command.as_str(), entry.at / 2)).collect();
        let mut entries: Vec<Entry> = shell_history
            .iter()
            .filter_map(|path| fs::read(path).ok())
            .flat_map(|bytes| parse_shell_history(&bytes))
            .filter(|entry| {
                let slot = entry.at / 2;
                entry.at == 0
                    || ![slot.saturating_sub(1), slot, slot + 1]
                        .iter()
                        .any(|slot| seen.contains(&(entry.command.as_str(), *slot)))
            })
            .collect();
        entries.append(&mut own);
        entries.sort_by_key(|entry| entry.at);
        let excess = entries.len().saturating_sub(MAX_ENTRIES);
        entries.drain(..excess);

        let mut history = Self { path: Some(path), ..Default::default() };
        for entry in entries {
            history.index(entry);
        }
        history
    }

    fn index(&mut self, entry: Entry) {
        if let Some(previous) = self.entries.last() {
            *self
                .followers
                .entry(previous.command.clone())
                .or_default()
                .entry(entry.command.clone())
                .or_default() += 1;
        }
        let stats = self.commands.entry(entry.command.clone()).or_default();
        stats.count += 1;
        stats.failures += u32::from(entry.exit != 0);
        stats.last = stats.last.max(entry.at);
        stats.order = self.entries.len();
        if let Some(cwd) = &entry.cwd {
            *stats.directories.entry(cwd.clone()).or_default() += 1;
        }
        self.entries.push(entry);
    }

    /// Records a finished command. A leading space keeps it private, as in
    /// zsh and bash.
    pub fn record(&mut self, command: &str, cwd: &Path, exit: i32) {
        if command.starts_with(' ') || command.trim().is_empty() {
            return;
        }
        let entry =
            Entry { command: command.trim_end().to_owned(), cwd: Some(cwd.to_owned()), exit, at: now() };
        if let Err(error) = self.append(&entry) {
            log::warn!("could not save history: {error}");
        }
        self.index(entry);
    }

    fn append(&self, entry: &Entry) -> Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut line = serde_json::to_string(entry)?;
        line.push('\n');
        // One write call, so windows running side by side don't mix lines.
        private_file(OpenOptions::new().append(true).create(true)).open(path)?.write_all(line.as_bytes())?;
        Ok(())
    }

    /// Distinct commands, newest first.
    pub fn recent(&self) -> impl Iterator<Item = &str> {
        let mut seen = HashSet::new();
        self.entries
            .iter()
            .rev()
            .map(|entry| entry.command.as_str())
            .filter(move |command| seen.insert(*command))
    }

    /// How often each program was run, for ranking command names.
    pub fn program_counts(&self) -> HashMap<String, u32> {
        let mut out = HashMap::new();
        for (command, stats) in &self.commands {
            if let Some(program) = command.split_whitespace().next() {
                *out.entry(program.to_owned()).or_default() += stats.count;
            }
        }
        out
    }

    /// What followed these words in past commands, and how often. `["git"]`
    /// counts git's subcommands.
    pub fn next_words(&self, words: &[String]) -> HashMap<String, u32> {
        let mut out = HashMap::new();
        let Some(program) = words.first() else { return self.program_counts() };
        for (command, stats) in self.commands.range(program.clone()..) {
            if !command.starts_with(program.as_str()) {
                break;
            }
            let mut rest = lex::lex(command).into_iter().map_while(|token| match token.kind {
                lex::TokenKind::Word { value, .. } => Some(value),
                _ => None,
            });
            if words.iter().all(|word| rest.next().as_ref() == Some(word))
                && let Some(next) = rest.next()
            {
                *out.entry(next.trim_end_matches('/').to_owned()).or_default() += stats.count;
            }
        }
        out
    }

    /// Directories commands were run in, most used first.
    pub fn directories(&self) -> Vec<PathBuf> {
        let mut counts: HashMap<&PathBuf, u32> = HashMap::new();
        for stats in self.commands.values() {
            for (directory, count) in &stats.directories {
                *counts.entry(directory).or_default() += count;
            }
        }
        let mut out: Vec<_> = counts.into_iter().collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        out.into_iter().map(|(path, _)| path.clone()).collect()
    }

    /// The full command Rain suggests for what has been typed, if any.
    /// `previous` is the last command run in this session.
    pub fn suggest(&self, line: &str, cwd: &Path, previous: Option<&str>) -> Option<&str> {
        let followers = previous.and_then(|previous| self.followers.get(previous));
        if line.trim().is_empty() {
            // Only guess from nothing when there's a clear habit.
            let followers = followers.filter(|_| line.is_empty())?;
            let total: u32 = followers.values().sum();
            let (next, count) = followers.iter().max_by_key(|(next, count)| (**count, *next))?;
            let habit = *count >= 2 && f64::from(*count) / f64::from(total) >= 0.4;
            return (habit && Some(next.as_str()) != previous && is_plausible(next, cwd))
                .then_some(next.as_str());
        }
        let now = now();
        let mut matches: Vec<(f64, &str)> = self
            .commands
            .range::<str, _>((std::ops::Bound::Excluded(line), std::ops::Bound::Unbounded))
            .take_while(|(command, _)| command.starts_with(line))
            .map(|(command, stats)| {
                let follows = followers.and_then(|f| f.get(command)).copied().unwrap_or(0);
                (self.score(stats, cwd, follows, now), command.as_str())
            })
            .collect();
        matches.sort_by(|a, b| b.0.total_cmp(&a.0));
        matches.into_iter().map(|(_, command)| command).take(20).find(|command| is_plausible(command, cwd))
    }

    fn score(&self, stats: &Stats, cwd: &Path, follows: u32, now: u64) -> f64 {
        let recency = if stats.last == 0 {
            // Without times, position in the file is the best clue.
            (stats.order as f64 / self.entries.len().max(1) as f64) * 0.5
        } else {
            let days = now.saturating_sub(stats.last) as f64 / 86_400.0;
            1.0 / (1.0 + days / 7.0)
        };
        let here = stats.directories.get(cwd).copied().unwrap_or(0);
        let mut score = f64::from(stats.count).ln_1p() + recency * 3.0;
        score += f64::from(here).ln_1p() * 2.5;
        score += f64::from(follows).ln_1p() * 2.0;
        if stats.failures == stats.count {
            // Most likely a typo.
            score -= 4.0;
        }
        score
    }
}

/// Commands whose first argument has to exist for the command to make sense.
const NEEDS_PATH: &[&str] = &[
    "cd", "pushd", "ls", "cat", "bat", "less", "more", "head", "tail", "vim", "nvim", "vi", "nano", "hx",
    "code", "zed", "open", "source", ".", "rm", "rmdir", "cp", "mv", "python", "python3", "node", "sh",
    "bash", "zsh",
];

/// Rejects suggestions that name files missing from this directory.
fn is_plausible(command: &str, cwd: &Path) -> bool {
    let words: Vec<String> = lex::lex(command)
        .into_iter()
        .map_while(|token| match token.kind {
            lex::TokenKind::Word { value, .. } => Some(value),
            _ => None,
        })
        .collect();
    let Some((program, arguments)) = words.split_first() else { return true };
    if !NEEDS_PATH.contains(&program.as_str()) {
        return true;
    }
    match arguments.iter().find(|word| !word.starts_with('-')) {
        Some(path) if !path.contains(['$', '*', '?', '`', '{']) => resolve(path, cwd).exists(),
        _ => true,
    }
}

/// Resolves a path the way the shell would.
pub fn resolve(path: &str, cwd: &Path) -> PathBuf {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    if path == "~" {
        home().unwrap_or_else(|| path.into())
    } else if let Some(rest) = path.strip_prefix("~/") {
        home().map_or_else(|| path.into(), |home| home.join(rest))
    } else {
        cwd.join(path)
    }
}

fn private_file(options: &mut OpenOptions) -> &mut OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600)
}

fn rewrite(path: &Path, entries: &[Entry]) -> Result<()> {
    let temporary = path.with_extension("tmp");
    let mut out = String::new();
    for entry in entries {
        out.push_str(&serde_json::to_string(entry)?);
        out.push('\n');
    }
    private_file(OpenOptions::new().write(true).create(true).truncate(true))
        .open(&temporary)?
        .write_all(out.as_bytes())?;
    fs::rename(temporary, path)?;
    Ok(())
}

/// Parses zsh history, plain or extended, and bash history.
fn parse_shell_history(bytes: &[u8]) -> Vec<Entry> {
    // zsh stores some bytes as 0x83 followed by the byte xor 32.
    let mut raw = Vec::with_capacity(bytes.len());
    let mut iter = bytes.iter();
    while let Some(&byte) = iter.next() {
        match byte {
            0x83 => raw.extend(iter.next().map(|next| next ^ 32)),
            _ => raw.push(byte),
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let mut out = Vec::new();
    let mut lines = text.lines();
    let mut bash_time = 0;
    while let Some(line) = lines.next() {
        // bash writes `#<time>` above a command when HISTTIMEFORMAT is set.
        if let Some(time) = line.strip_prefix('#').and_then(|time| time.parse().ok()) {
            bash_time = time;
            continue;
        }
        let mut at = std::mem::take(&mut bash_time);
        let mut command = line.to_owned();
        if let Some((head, rest)) = line.strip_prefix(": ").and_then(|rest| rest.split_once(';'))
            && let Some((time, _)) = head.split_once(':')
            && let Ok(time) = time.trim().parse()
        {
            at = time;
            command = rest.to_owned();
        }
        // A trailing backslash continues the entry on the next line.
        while command.ends_with('\\') && !command.ends_with("\\\\") {
            let Some(next) = lines.next() else { break };
            command.pop();
            command.push('\n');
            command.push_str(next);
        }
        let command = command.trim_end();
        if !command.is_empty() && !command.starts_with(' ') {
            out.push(Entry { command: command.to_owned(), cwd: None, exit: 0, at });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(entries: &[(&str, &str, i32)]) -> History {
        let mut history = History::default();
        for (command, cwd, exit) in entries {
            history.record(command, Path::new(cwd), *exit);
        }
        history
    }

    #[test]
    fn prefers_what_was_run_in_this_directory() {
        let history =
            history(&[("cargo test --all", "/a", 0), ("cargo build", "/b", 0), ("cargo build", "/b", 0)]);
        assert_eq!(history.suggest("car", Path::new("/a"), None), Some("cargo test --all"));
        assert_eq!(history.suggest("car", Path::new("/b"), None), Some("cargo build"));
    }

    #[test]
    fn uses_the_previous_command() {
        let history = history(&[
            ("git add .", "/a", 0),
            ("git commit", "/a", 0),
            ("git push", "/a", 0),
            ("git status", "/a", 0),
            ("git add .", "/a", 0),
            ("git commit", "/a", 0),
            ("git push", "/a", 0),
        ]);
        let here = Path::new("/a");
        assert_eq!(history.suggest("git ", here, Some("git add .")), Some("git commit"));
        assert_eq!(history.suggest("git ", here, Some("git commit")), Some("git push"));
        // With nothing typed, a repeated habit is enough.
        assert_eq!(history.suggest("", here, Some("git add .")), Some("git commit"));
        assert_eq!(history.suggest("", here, Some("git push")), None);
        assert_eq!(history.suggest("", here, None), None);
    }

    #[test]
    fn avoids_failed_and_impossible_commands() {
        let history =
            history(&[("git stash", "/a", 0), ("git statsu", "/a", 1), ("cd no-such-dir", "/a", 0)]);
        assert_eq!(history.suggest("git st", Path::new("/a"), None), Some("git stash"));
        assert_eq!(history.suggest("cd ", Path::new("/a"), None), None);
        assert_eq!(history.suggest("git stash", Path::new("/a"), None), None);
    }

    #[test]
    fn private_commands_are_not_recorded() {
        assert!(history(&[(" export TOKEN=x", "/", 0)]).entries.is_empty());
    }

    #[test]
    fn reads_zsh_and_bash_formats() {
        let parsed = |bytes: &[u8]| -> Vec<(u64, String)> {
            parse_shell_history(bytes).into_iter().map(|e| (e.at, e.command)).collect()
        };
        assert_eq!(
            parsed(b": 1700000000:0;ls -l\n: 1700000001:5;echo a\\\necho b\nplain\n"),
            [(1_700_000_000, "ls -l".into()), (1_700_000_001, "echo a\necho b".into()), (0, "plain".into()),]
        );
        assert_eq!(parsed(b"#1700000002\nmake\n"), [(1_700_000_002, "make".into())]);
        // zsh writes the bytes of "é" (c3 a9) with the second one encoded.
        assert_eq!(parsed(b"echo \xc3\x83\x89\n"), [(0, "echo é".into())]);
    }

    #[test]
    fn saves_and_merges_with_the_shells_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rain/history.jsonl");
        let mut history = History::load(path.clone(), &[]);
        history.record("cargo run", Path::new("/a"), 0);
        history.record("line one\nline two", Path::new("/a"), 0);
        let at = history.entries[0].at;

        let zsh = dir.path().join("zsh");
        fs::write(&zsh, format!(": {at}:0;cargo run\n: 100:0;old command\n")).unwrap();
        let loaded = History::load(path.clone(), &[zsh]);
        let commands: Vec<_> = loaded.recent().collect();
        assert_eq!(commands, ["line one\nline two", "cargo run", "old command"]);
        assert_eq!(loaded.commands["cargo run"].count, 1, "the same run counts once");

        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn stays_fast_with_a_full_history() {
        let mut history = History::default();
        for n in 0..MAX_ENTRIES {
            let command = format!("git commit -m 'change {n}'");
            history.index(Entry { command, cwd: Some("/a".into()), exit: 0, at: n as u64 });
        }
        let start = std::time::Instant::now();
        for _ in 0..10 {
            assert!(history.suggest("g", Path::new("/a"), None).is_some());
        }
        let each = start.elapsed() / 10;
        // Unoptimised test builds are far slower than the app itself.
        assert!(each.as_millis() < 150, "{each:?}");
    }
}
