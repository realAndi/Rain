//! Starting the user's shell with Rain's integration loaded, and reading the
//! marks that integration sends back.

use std::{
    collections::HashMap,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use anyhow::{Context, Result};
use portable_pty::CommandBuilder;

use crate::screen::TERMINFO_NAME;

const ZSHENV: &str = include_str!("../../../assets/shell/zsh/.zshenv");
const BASHRC: &str = include_str!("../../../assets/shell/bash/rain.bash");
const TERMINFO: &str = include_str!("../../../assets/terminfo/xterm-ghostty.terminfo");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Zsh,
    Bash,
    /// Runs as an ordinary terminal, without blocks or Rain's editor.
    Other,
}

impl Shell {
    pub fn of(path: &Path) -> Self {
        match path.file_name().and_then(|name| name.to_str()) {
            Some("zsh") => Self::Zsh,
            Some("bash") => Self::Bash,
            _ => Self::Other,
        }
    }
}

/// Directory with the integration scripts and terminfo entry. Written once
/// per process, so an updated Rain never runs with old scripts.
fn resources() -> Result<&'static Path> {
    static DIR: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    DIR.get_or_init(|| install_resources().map_err(|error| format!("{error:#}")))
        .as_deref()
        .map_err(|error| anyhow::anyhow!("could not set up shell integration: {error}"))
}

fn install_resources() -> Result<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    let cache = std::env::var_os("XDG_CACHE_HOME").map_or_else(|| home.join(".cache"), PathBuf::from);
    let dir = cache.join("rain").join(concat!("shell-", env!("CARGO_PKG_VERSION")));
    write_if_changed(&dir.join("zsh/.zshenv"), ZSHENV)?;
    write_if_changed(&dir.join("bash/rain.bash"), BASHRC)?;
    let source = dir.join("xterm-ghostty.terminfo");
    let changed = write_if_changed(&source, TERMINFO)?;
    let terminfo = dir.join("terminfo");
    if changed || !terminfo.is_dir() {
        fs::create_dir_all(&terminfo)?;
        let status = Command::new("/usr/bin/tic").arg("-x").arg("-o").arg(&terminfo).arg(&source).output();
        if !matches!(&status, Ok(output) if output.status.success()) {
            log::warn!("tic failed, falling back to xterm-256color: {status:?}");
        }
    }
    Ok(dir)
}

fn write_if_changed(path: &Path, content: &str) -> io::Result<bool> {
    if fs::read_to_string(path).is_ok_and(|old| old == content) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Another Rain may be starting at the same time.
    let temporary = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&temporary, content)?;
    fs::rename(&temporary, path)?;
    Ok(true)
}

fn has_terminfo(dir: &Path) -> bool {
    // macOS names the directory after the first letter's hex code.
    ["78", "x"].iter().any(|letter| dir.join(letter).join(TERMINFO_NAME).exists())
}

/// Builds the command that starts `shell`. `token` authenticates its marks.
pub fn command(
    shell: &Path,
    cwd: &Path,
    token: &str,
    environment: &HashMap<String, String>,
) -> Result<CommandBuilder> {
    let resources = resources()?;
    let mut command = CommandBuilder::new(shell);
    command.cwd(cwd);
    // Tells the shell the name of a directory that is a symbolic link. Shells
    // ignore this if it isn't where they are.
    command.env("PWD", cwd);
    match Shell::of(shell) {
        Shell::Zsh => {
            command.arg("-l");
            // The mark for a missing newline would land in the block of
            // whatever the startup files printed.
            command.args(["-o", "no_prompt_sp"]);
            if let Some(dir) = std::env::var_os("ZDOTDIR") {
                command.env("RAIN_ZDOTDIR", dir);
            }
            command.env("ZDOTDIR", resources.join("zsh"));
            command.env("RAIN_TOKEN", token);
        }
        Shell::Bash => {
            command.arg("--rcfile");
            command.arg(resources.join("bash/rain.bash"));
            command.arg("-i");
            command.env("RAIN_TOKEN", token);
        }
        Shell::Other => command.arg("-l"),
    }
    let terminfo = resources.join("terminfo");
    if has_terminfo(&terminfo) {
        command.env("TERM", TERMINFO_NAME);
        command.env("TERMINFO", terminfo);
    } else {
        command.env("TERM", "xterm-256color");
    }
    command.env("COLORTERM", "truecolor");
    command.env("TERM_PROGRAM", "rain");
    command.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
    command.env("SHELL", shell);
    // A GUI app starts without a locale, which breaks non-ASCII in most tools.
    if ["LC_ALL", "LC_CTYPE", "LANG"].iter().all(|name| std::env::var_os(name).is_none()) {
        command.env("LANG", "en_US.UTF-8");
    }
    for name in ["TERM_SESSION_ID", "GHOSTTY_RESOURCES_DIR", "GHOSTTY_BIN_DIR"] {
        command.env_remove(name);
    }
    for (name, value) in environment {
        command.env(name, value);
    }
    Ok(command)
}

/// The user's login shell.
pub fn default_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| OsString::from("/bin/zsh"))
        .into()
}

/// A random token for one session.
pub fn new_token() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Names the shell itself defines, for completion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    pub aliases: Vec<(String, String)>,
    pub functions: Vec<String>,
    pub builtins: Vec<String>,
}

/// The command being typed at the shell's own prompt.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub text: String,
    /// Where the cursor is, in bytes.
    pub cursor: usize,
    /// The shell shows a suggestion of its own after it.
    pub suggested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    /// The shell is about to draw a prompt.
    Prompt {
        exit: i32,
        cwd: PathBuf,
    },
    /// The line editor accepts input. `continuation` means the last line
    /// submitted was incomplete.
    Ready {
        continuation: bool,
    },
    /// The line editor accepted a line.
    LineFinished,
    /// A command starts running.
    Execute {
        command: String,
    },
    /// Raw key presses that were waiting when the prompt came up.
    Buffer(String),
    Environment(Vec<(String, String)>),
    Names(Names),
    /// What is being typed, if it is a single line. `asked` answers a
    /// question; otherwise it says that the line is about to be drawn.
    Line {
        line: Option<Line>,
        asked: bool,
    },
}

fn decode(text: &[u8]) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let hex = (text[i] == b'%')
            .then(|| text.get(i + 1..i + 3))
            .flatten()
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(text[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

impl Mark {
    /// Parses a mark body. Returns `None` unless it carries the right token.
    pub fn parse(body: &[u8], token: &str) -> Option<Self> {
        let rest = body.strip_prefix(token.as_bytes())?.strip_prefix(b";")?;
        let mut parts = rest.split(|&b| b == b';');
        Some(match parts.next()? {
            b"P" => Self::Prompt {
                exit: std::str::from_utf8(parts.next()?).ok()?.parse().ok()?,
                cwd: PathBuf::from(decode(parts.next()?)),
            },
            b"R" => match parts.next()? {
                b"start" => Self::Ready { continuation: false },
                b"cont" => Self::Ready { continuation: true },
                // `select` and `vared` prompts belong to a running command.
                _ => return None,
            },
            b"F" => Self::LineFinished,
            b"X" => Self::Execute { command: decode(parts.next()?) },
            b"B" => Self::Buffer(decode(parts.next()?)),
            b"E" => Self::Environment(
                parts
                    .filter_map(|pair| {
                        let at = pair.iter().position(|&b| b == b'=')?;
                        Some((decode(&pair[..at]), decode(&pair[at + 1..])))
                    })
                    .collect(),
            ),
            b"N" => {
                let mut names = Names::default();
                for line in decode(parts.next()?).lines() {
                    let mut words = line.splitn(3, ' ');
                    match (words.next(), words.next(), words.next()) {
                        (Some("a"), Some(name), value) => {
                            names.aliases.push((name.into(), value.unwrap_or_default().into()));
                        }
                        (Some("f"), Some(name), _) => names.functions.push(name.into()),
                        (Some("b"), Some(name), _) => names.builtins.push(name.into()),
                        _ => {}
                    }
                }
                Self::Names(names)
            }
            kind @ (b"L" | b"A") => {
                let mut line = || {
                    let cursor = std::str::from_utf8(parts.next()?).ok()?.parse().ok()?;
                    let suggested = !parts.next()?.is_empty();
                    let text = decode(parts.next()?);
                    // The shell counts characters.
                    let cursor = text.char_indices().nth(cursor).map_or(text.len(), |(at, _)| at);
                    Some(Line { text, cursor, suggested })
                };
                Self::Line { line: line(), asked: kind == b"A" }
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_need_the_session_token() {
        assert!(Mark::parse(b"wrong;F", "right").is_none());
        assert!(Mark::parse(b"rightF", "right").is_none());
        assert_eq!(Mark::parse(b"right;F", "right"), Some(Mark::LineFinished));
    }

    #[test]
    fn marks_decode_their_payload() {
        assert_eq!(
            Mark::parse(b"t;P;127;/tmp/a%3Bb %25", "t"),
            Some(Mark::Prompt { exit: 127, cwd: "/tmp/a;b %".into() })
        );
        assert_eq!(
            Mark::parse(b"t;X;echo a%0Aecho \xc3\xa9", "t"),
            Some(Mark::Execute { command: "echo a\necho é".into() })
        );
        let line = Line { text: "é;x".into(), cursor: 2, suggested: false };
        assert_eq!(
            Mark::parse(b"t;L;1;;\xc3\xa9%3Bx", "t"),
            Some(Mark::Line { line: Some(line), asked: false })
        );
        assert_eq!(Mark::parse(b"t;A", "t"), Some(Mark::Line { line: None, asked: true }));
        assert_eq!(
            Mark::parse(b"t;E;PATH=/a:/b;X=1=2", "t"),
            Some(Mark::Environment(vec![("PATH".into(), "/a:/b".into()), ("X".into(), "1=2".into())]))
        );
        assert_eq!(
            Mark::parse(b"t;N;a ll ls -l%0Af mkcd%0Ab cd%0A", "t"),
            Some(Mark::Names(Names {
                aliases: vec![("ll".into(), "ls -l".into())],
                functions: vec!["mkcd".into()],
                builtins: vec!["cd".into()],
            }))
        );
    }
}
