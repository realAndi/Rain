//! Tab completion: gathers candidates for the word being typed, then filters
//! and ranks them.

use std::{
    collections::{HashMap, HashSet},
    fs,
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use serde::Deserialize;

use crate::{
    history::{History, resolve},
    lex::{self, Context},
    native::Match,
};

const MAX_CANDIDATES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Command,
    Alias,
    Function,
    Subcommand,
    Option,
    File,
    Directory,
    Branch,
    Script,
    Variable,
    Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// What the menu shows.
    pub label: String,
    /// The whole word this stands for, unquoted.
    pub value: String,
    pub description: String,
    pub kind: Kind,
    /// Characters of `label` that match what was typed.
    pub matched: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completions {
    /// Bytes of the line to replace.
    pub range: Range<usize>,
    pub open_quote: Option<char>,
    pub candidates: Vec<Candidate>,
}

impl Completions {
    /// Text to put in place of `range` for one candidate.
    pub fn insertion(&self, candidate: &Candidate) -> String {
        let mut text = lex::quote(&candidate.value, self.open_quote);
        // More of the word follows a directory or `--option=`.
        let unfinished = candidate.kind == Kind::Directory || candidate.value.ends_with(['/', '=', ':']);
        if !unfinished {
            text.extend(self.open_quote);
            text.push(' ');
        }
        text
    }

    /// The longest text every candidate starts with, if it adds anything to
    /// what is typed.
    pub fn common_prefix(&self, typed: &str) -> Option<String> {
        let mut values = self.candidates.iter().map(|candidate| candidate.value.as_str());
        let mut prefix = values.next()?.to_owned();
        for value in values {
            let same = prefix.chars().zip(value.chars()).take_while(|(a, b)| a == b);
            let length = same.map(|(a, _)| a.len_utf8()).sum();
            prefix.truncate(length);
        }
        (prefix.len() > typed.len() && prefix.starts_with(typed))
            .then(|| lex::quote(&prefix, self.open_quote))
    }
}

/// What the user's shell knows that Rain can't see itself.
#[derive(Debug, Clone, Default)]
pub struct Names {
    pub aliases: HashMap<String, String>,
    pub functions: HashSet<String>,
    pub builtins: HashSet<String>,
    /// Programs on PATH.
    pub programs: HashSet<String>,
}

impl Names {
    /// Lists the programs on a PATH.
    pub fn scan_path(path: &str) -> HashSet<String> {
        use std::os::unix::fs::PermissionsExt;
        let mut out = HashSet::new();
        for dir in path.split(':').filter(|dir| !dir.is_empty()) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let runs = fs::metadata(entry.path())
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
                if runs && let Ok(name) = entry.file_name().into_string() {
                    out.insert(name);
                }
            }
        }
        out
    }

    /// Whether a word at the start of a command would run something.
    pub fn is_command(&self, word: &str, cwd: &Path) -> bool {
        const RESERVED: &[&str] =
            &["[[", "case", "for", "function", "select", "repeat", "fi", "done", "esac", "}", "in"];
        self.programs.contains(word)
            || self.aliases.contains_key(word)
            || self.functions.contains(word)
            || self.builtins.contains(word)
            || RESERVED.contains(&word)
            || word.starts_with('$')
            || ((word.contains('/') || word == "~") && resolve(word, cwd).exists())
            // With auto_cd a directory name alone is a command.
            || word == ".."
    }
}

#[derive(Debug, Default, Deserialize)]
struct Spec {
    #[serde(default)]
    sub: toml::Table,
    #[serde(default)]
    args: HashMap<String, String>,
}

fn specs() -> &'static HashMap<String, Spec> {
    static SPECS: OnceLock<HashMap<String, Spec>> = OnceLock::new();
    SPECS.get_or_init(|| toml::from_str(include_str!("specs.toml")).expect("specs.toml is valid"))
}

/// A completion in progress: what is typed, and what Rain found by itself.
#[derive(Debug, Clone)]
pub struct Query {
    pub context: Context,
    cwd: PathBuf,
    own: Vec<Candidate>,
    /// Paths, offered only if nothing more specific applies.
    fallback: Vec<Candidate>,
}

fn candidate(value: impl Into<String>, description: impl Into<String>, kind: Kind) -> Candidate {
    let value = value.into();
    Candidate { label: value.clone(), value, description: description.into(), kind, matched: Vec::new() }
}

/// Splits a word into the part that stays and the part being completed.
fn stem(word: &str) -> &str {
    if let Some(at) = word.rfind('/') {
        return &word[..=at];
    }
    if word.starts_with('-') {
        if let Some(at) = word.find('=') {
            return &word[..=at];
        }
        return if word.starts_with("--") { "--" } else { "-" };
    }
    ""
}

impl Query {
    /// Collects candidates for the end of `line`, which is the text before
    /// the cursor. This reads files and may run git, so call it off the main
    /// thread.
    pub fn new(line: &str, cwd: &Path, names: &Names) -> Option<Self> {
        let mut context = lex::context(line)?;
        // `gs ` completes like `git status `.
        if let Some(expansion) = context.words.first().and_then(|word| names.aliases.get(word)) {
            let expanded = lex::context(&format!("{expansion} "))
                .map(|context| context.words)
                .filter(|words| !words.is_empty());
            if let Some(mut words) = expanded {
                words.extend(context.words.drain(1..));
                context.words = words;
            }
        }
        let mut query = Self { context, cwd: cwd.to_owned(), own: Vec::new(), fallback: Vec::new() };
        query.gather(names);
        Some(query)
    }

    fn gather(&mut self, names: &Names) {
        let word = self.context.current.clone();
        if self.context.redirect {
            self.own = paths(&word, &self.cwd, false);
            return;
        }
        if let Some(name) = word.strip_prefix('$').filter(|_| self.context.open_quote != Some('\'')) {
            let brace = name.starts_with('{');
            self.own = std::env::vars_os()
                .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
                .map(|(key, value)| {
                    let text = if brace { format!("${{{key}}}") } else { format!("${key}") };
                    let short: String = value.chars().take(60).collect();
                    candidate(text, short, Kind::Variable)
                })
                .collect();
            self.own.sort_by(|a, b| a.value.cmp(&b.value));
            return;
        }
        let Some(program) = self.context.words.first().cloned() else {
            if word.contains('/') || word.starts_with('~') {
                self.own = paths(&word, &self.cwd, false);
                return;
            }
            // Listing thousands of programs before a letter is typed helps
            // nobody.
            if word.is_empty() {
                return;
            }
            let describe = |text: &str| format!("alias for {text}");
            self.own.extend(names.aliases.iter().map(|(n, v)| candidate(n, describe(v), Kind::Alias)));
            self.own.extend(names.functions.iter().map(|n| candidate(n, "shell function", Kind::Function)));
            self.own.extend(names.builtins.iter().map(|n| candidate(n, "shell builtin", Kind::Command)));
            self.own.extend(names.programs.iter().map(|n| candidate(n, "", Kind::Command)));
            self.own.sort_by(|a, b| a.value.len().cmp(&b.value.len()).then_with(|| a.value.cmp(&b.value)));
            let mut seen = HashSet::new();
            self.own.retain(|c| seen.insert(c.value.clone()));
            return;
        };

        let subcommand = self.context.words[1..].iter().find(|word| !word.starts_with('-'));
        let spec = specs().get(&program);
        let mut only_directories = false;
        if let Some(spec) = spec.filter(|_| !word.starts_with('-')) {
            let argument = match subcommand {
                None => {
                    self.own.extend(spec.sub.iter().map(|(name, about)| {
                        candidate(name, about.as_str().unwrap_or_default(), Kind::Subcommand)
                    }));
                    spec.args.get("")
                }
                Some(subcommand) => spec.args.get(subcommand).or_else(|| spec.args.get("")),
            };
            match argument.map(String::as_str) {
                Some("script") => self.own.extend(package_scripts(&self.cwd)),
                Some("branch") => self.own.extend(git_branches(&self.cwd)),
                Some("changed") => self.own.extend(git_changes(&self.cwd)),
                Some("target") => self.own.extend(make_targets(&self.cwd)),
                Some("recipe") => self.own.extend(just_recipes(&self.cwd)),
                Some("dir") => only_directories = true,
                _ => {}
            }
        }
        if !word.starts_with('-') {
            let found = paths(&word, &self.cwd, only_directories);
            if only_directories || word.contains('/') || word.starts_with(['.', '~']) {
                self.own.extend(found);
            } else {
                self.fallback = found;
            }
        }
    }

    /// The line to ask zsh about, or `None` if it has nothing to add.
    pub fn native_line(&self) -> Option<String> {
        let word = &self.context.current;
        if self.context.redirect
            || self.context.words.is_empty()
            || word.starts_with(['$', '~', '.', '/'])
            || self.context.words[0] == "cd"
        {
            return None;
        }
        let mut line = String::new();
        for word in &self.context.words {
            line.push_str(&lex::quote(word, None));
            line.push(' ');
        }
        line.push_str(&lex::quote(stem(word), None));
        Some(line)
    }

    /// Merges in zsh's matches, then filters and ranks everything.
    pub fn finish(&self, native: Option<&[Match]>, history: &History) -> Completions {
        let mut all = self.own.clone();
        let mut index: HashMap<String, usize> =
            all.iter().enumerate().map(|(at, c)| (c.value.trim_end_matches('/').to_owned(), at)).collect();
        // Checking thousands of values against the disk would be slow, and
        // lists that long aren't file names.
        let check = native.is_some_and(|matches| matches.len() <= 1000);
        for found in native.unwrap_or_default() {
            let bare = found.value.trim_end_matches('/');
            if let Some(&at) = index.get(bare) {
                if all[at].description.is_empty() {
                    all[at].description.clone_from(&found.description);
                }
                continue;
            }
            index.insert(bare.to_owned(), all.len());
            let mut new = candidate(&found.value, &found.description, Kind::Value);
            if found.value.starts_with('-') {
                new.kind = Kind::Option;
            } else if check && found.description.is_empty() {
                match fs::metadata(resolve(&found.value, &self.cwd)) {
                    Ok(meta) if meta.is_dir() => {
                        new = path_candidate(bare, "", true);
                    }
                    Ok(_) => new = path_candidate(bare, "", false),
                    Err(_) => {}
                }
            } else if self.context.words.len() == 1 && !found.description.is_empty() {
                new.kind = Kind::Subcommand;
            }
            all.push(new);
        }
        if all.is_empty() {
            all.clone_from(&self.fallback);
        }
        let usage = history.next_words(&self.context.words);
        Completions {
            range: self.context.range.clone(),
            open_quote: self.context.open_quote,
            candidates: rank(all, &self.context.current, &usage),
        }
    }
}

fn rank(all: Vec<Candidate>, typed: &str, usage: &HashMap<String, u32>) -> Vec<Candidate> {
    let used = |c: &Candidate| usage.get(c.value.trim_end_matches('/')).copied().unwrap_or(0);
    if typed.is_empty() {
        let mut all = all;
        // Stable, so equally used candidates keep their source's order.
        all.sort_by_key(|c| std::cmp::Reverse(used(c)));
        all.truncate(MAX_CANDIDATES);
        return all;
    }
    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = Pattern::parse(&escape_pattern(typed), CaseMatching::Smart, Normalization::Smart);
    let lower = typed.to_lowercase();
    let mut buffer = Vec::new();
    let mut scored: Vec<(bool, u32, u32, Candidate)> = Vec::new();
    for candidate in all {
        let Some(score) = pattern.score(Utf32Str::new(&candidate.value, &mut buffer), &mut matcher) else {
            continue;
        };
        let prefix = candidate.value.to_lowercase().starts_with(&lower);
        scored.push((prefix, used(&candidate), score, candidate));
    }
    scored.sort_by_key(|(prefix, used, score, _)| std::cmp::Reverse((*prefix, *used, *score)));
    scored.truncate(MAX_CANDIDATES);
    scored
        .into_iter()
        .map(|(.., mut candidate)| {
            let mut indices = Vec::new();
            pattern.indices(Utf32Str::new(&candidate.value, &mut buffer), &mut matcher, &mut indices);
            // The label may leave out the directory the value starts with.
            let hidden = candidate.value.chars().count() - candidate.label.chars().count();
            candidate.matched = indices.into_iter().filter_map(|i| i.checked_sub(hidden as u32)).collect();
            candidate.matched.sort_unstable();
            candidate.matched.dedup();
            candidate
        })
        .collect()
}

/// Filters labels by separate fuzzy words, best match first. Gives the index
/// of each label that matches and the characters that did.
pub fn fuzzy(typed: &str, labels: &[&str]) -> Vec<(usize, Vec<u32>)> {
    if typed.trim().is_empty() {
        return (0..labels.len()).map(|index| (index, Vec::new())).collect();
    }
    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = Pattern::parse(typed, CaseMatching::Smart, Normalization::Smart);
    let mut buffer = Vec::new();
    let mut scored: Vec<(u32, usize)> = labels
        .iter()
        .enumerate()
        .filter_map(|(at, label)| Some((pattern.score(Utf32Str::new(label, &mut buffer), &mut matcher)?, at)))
        .collect();
    // Equal scores keep their order, so newer history stays ahead.
    scored.sort_by_key(|(score, at)| (std::cmp::Reverse(*score), *at));
    scored.truncate(MAX_CANDIDATES);
    scored
        .into_iter()
        .map(|(_, at)| {
            let mut matched = Vec::new();
            pattern.indices(Utf32Str::new(labels[at], &mut buffer), &mut matcher, &mut matched);
            matched.sort_unstable();
            matched.dedup();
            (at, matched)
        })
        .collect()
}

/// The matcher gives `!`, `^`, `'` and `$` a meaning that doesn't fit here.
fn escape_pattern(typed: &str) -> String {
    let mut out = String::new();
    for (at, ch) in typed.char_indices() {
        let special = (at == 0 && matches!(ch, '!' | '^' | '\''))
            || (at + ch.len_utf8() == typed.len() && ch == '$')
            || ch == ' ';
        if special {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn path_candidate(value: &str, parent: &str, is_dir: bool) -> Candidate {
    let slash = if is_dir { "/" } else { "" };
    let mut out =
        candidate(format!("{parent}{value}{slash}"), "", if is_dir { Kind::Directory } else { Kind::File });
    out.label = format!("{value}{slash}");
    out
}

/// Files and directories that could complete `word`.
pub fn paths(word: &str, cwd: &Path, only_directories: bool) -> Vec<Candidate> {
    if word == "~" {
        return vec![path_candidate("~", "", true)];
    }
    let parent = &word[..word.rfind('/').map_or(0, |at| at + 1)];
    let hidden = word[parent.len()..].starts_with('.');
    let directory = if parent.is_empty() { cwd.to_owned() } else { resolve(parent, cwd) };
    let mut out: Vec<Candidate> = fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if name.starts_with('.') != hidden {
                return None;
            }
            // Follows symlinks, unlike the entry's own type.
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir())
                || fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir());
            (is_dir || !only_directories).then(|| path_candidate(&name, parent, is_dir))
        })
        .collect();
    if hidden && word[parent.len()..].chars().all(|c| c == '.') {
        out.push(path_candidate("..", parent, true));
    }
    out.sort_by_cached_key(|c| (c.kind != Kind::Directory, c.label.to_lowercase()));
    out
}

fn find_up(cwd: &Path, names: &[&str]) -> Option<PathBuf> {
    cwd.ancestors().flat_map(|dir| names.iter().map(move |name| dir.join(name))).find(|p| p.is_file())
}

fn package_scripts(cwd: &Path) -> Vec<Candidate> {
    #[derive(Deserialize)]
    struct Package {
        #[serde(default)]
        scripts: serde_json::Map<String, serde_json::Value>,
    }
    find_up(cwd, &["package.json"])
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Package>(&bytes).ok())
        .map(|package| {
            let scripts = package.scripts.into_iter();
            scripts
                .map(|(name, run)| candidate(name, run.as_str().unwrap_or_default(), Kind::Script))
                .collect()
        })
        .unwrap_or_default()
}

fn make_targets(cwd: &Path) -> Vec<Candidate> {
    let file =
        ["GNUmakefile", "makefile", "Makefile"].iter().map(|name| cwd.join(name)).find(|p| p.is_file());
    let text = file.and_then(|path| fs::read_to_string(path).ok()).unwrap_or_default();
    let mut seen = HashSet::new();
    text.lines()
        .filter(|line| !line.starts_with(['\t', '#', '.', ' ']))
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, rest)| !rest.starts_with('=') && !name.contains(['=', '$', '%', '"']))
        .flat_map(|(names, rest)| {
            // `target: deps ## description` is a common convention.
            let about = rest.split_once("##").map_or("", |(_, about)| about.trim());
            names.split_whitespace().map(move |name| candidate(name, about, Kind::Script))
        })
        .filter(|c| seen.insert(c.value.clone()))
        .collect()
}

fn just_recipes(cwd: &Path) -> Vec<Candidate> {
    let text = find_up(cwd, &["justfile", "Justfile", ".justfile"])
        .and_then(|path| fs::read_to_string(path).ok())
        .unwrap_or_default();
    let mut about = "";
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some(comment) = line.strip_prefix('#') {
            about = comment.trim();
            continue;
        }
        let head = line.split(':').next().unwrap_or_default();
        let name = head.split_whitespace().next().unwrap_or_default().trim_start_matches('@');
        let is_recipe = line.contains(':')
            && !line.contains(":=")
            && !line.starts_with([' ', '\t', '[', '_'])
            && !name.is_empty();
        if is_recipe {
            out.push(candidate(name, about, Kind::Script));
        }
        about = "";
    }
    out
}

fn git(cwd: &Path, arguments: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(cwd)
        // Never take the index lock from a command the user is running.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn git_branches(cwd: &Path) -> Vec<Candidate> {
    let format = "--format=%(refname:short)%09%(committerdate:relative)%09%(subject)";
    let listing = |refs: &str| {
        git(cwd, &["for-each-ref", "--sort=-committerdate", "--count=300", format, refs]).unwrap_or_default()
    };
    // Local branches first, each group newest first.
    ["refs/heads", "refs/remotes", "refs/tags"]
        .map(listing)
        .iter()
        .flat_map(|listing| listing.lines())
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let (name, when, subject) = (parts.next()?, parts.next()?, parts.next().unwrap_or_default());
            // `origin` alone is how git shortens origin/HEAD.
            let is_head = name == "origin" || name.ends_with("/HEAD");
            (!is_head).then(|| candidate(name, format!("{when}, {subject}"), Kind::Branch))
        })
        .collect()
}

fn git_changes(cwd: &Path) -> Vec<Candidate> {
    // Paths come back relative to the repository, not to this directory.
    let Some(prefix) = git(cwd, &["rev-parse", "--show-prefix"]) else { return Vec::new() };
    let prefix = prefix.trim_end();
    let listing = git(cwd, &["status", "--porcelain", "-z", "--", "."]).unwrap_or_default();
    let mut entries = listing.split('\0').filter(|entry| entry.len() > 3);
    let mut out = Vec::new();
    while let Some(entry) = entries.next() {
        let (status, path) = entry.split_at(3);
        if status.starts_with(['R', 'C']) {
            // The old name follows.
            entries.next();
        }
        let about = match status.trim() {
            "??" => "untracked",
            "D" => "deleted",
            "A" => "added",
            "UU" | "AA" | "DD" => "conflict",
            s if s.starts_with('R') => "renamed",
            _ => "modified",
        };
        let path = path.strip_prefix(prefix).unwrap_or(path);
        let kind = if path.ends_with('/') { Kind::Directory } else { Kind::File };
        out.push(candidate(path, about, kind));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
        names: Names,
        history: History,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            for name in ["src", "docs", ".git-ish"] {
                fs::create_dir(dir.path().join(name)).unwrap();
            }
            for name in ["Cargo.toml", "My File.txt", ".env", "src/main.rs"] {
                fs::write(dir.path().join(name), "").unwrap();
            }
            let set = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
            let names = Names {
                aliases: HashMap::from([("nr".to_owned(), "npm run".to_owned())]),
                functions: set(&["mkcd"]),
                builtins: set(&["cd"]),
                programs: set(&["cat", "cargo", "git", "npm", "grep"]),
            };
            Self { dir, names, history: History::default() }
        }

        fn complete(&self, line: &str) -> Completions {
            Query::new(line, self.dir.path(), &self.names).unwrap().finish(None, &self.history)
        }

        fn values(&self, line: &str) -> Vec<String> {
            self.complete(line).candidates.into_iter().map(|c| c.value).collect()
        }

        /// The line after accepting the first candidate.
        fn accept(&self, line: &str) -> String {
            let completions = self.complete(line);
            let mut out = line.to_owned();
            let text = completions.insertion(&completions.candidates[0]);
            out.replace_range(completions.range, &text);
            out
        }
    }

    #[test]
    fn completes_commands() {
        let f = Fixture::new();
        assert_eq!(f.values("ca"), ["cat", "cargo"]);
        assert_eq!(f.values("mk"), ["mkcd"]);
        assert!(f.values("").is_empty());
        assert_eq!(f.accept("car"), "cargo ");
        assert_eq!(f.accept("ls | gre"), "ls | grep ");
    }

    #[test]
    fn completes_paths() {
        let f = Fixture::new();
        assert_eq!(f.values("cat "), ["docs/", "src/", "Cargo.toml", "My File.txt"]);
        assert_eq!(f.values("cd "), ["docs/", "src/"]);
        assert_eq!(f.values("cat src/"), ["src/main.rs"]);
        assert_eq!(f.complete("cat src/m").candidates[0].label, "main.rs");
        assert_eq!(f.values("cat .e"), [".env"]);
        assert_eq!(f.accept("cat My"), "cat My\\ File.txt ");
        assert_eq!(f.accept("cat 'My"), "cat 'My File.txt' ");
        assert_eq!(f.accept("cd sr"), "cd src/");
        assert_eq!(f.accept("echo hi > Car"), "echo hi > Cargo.toml ");
        assert_eq!(f.accept("cd .."), "cd ../");
    }

    #[test]
    fn matching_is_fuzzy_but_prefers_prefixes() {
        let f = Fixture::new();
        assert_eq!(f.values("git chp"), ["cherry-pick"]);
        let values = f.values("git re");
        assert!(values[0].starts_with("re"), "{values:?}");
        assert_eq!(f.complete("git chp").candidates[0].matched, [0, 1, 7]);
    }

    #[test]
    fn your_habits_rank_first() {
        let mut f = Fixture::new();
        for command in ["git rebase main", "git rebase dev", "git reset"] {
            f.history.record(command, f.dir.path(), 0);
        }
        assert_eq!(f.values("git ")[..2], ["rebase", "reset"]);
        assert_eq!(f.values("git re")[..2], ["rebase", "reset"]);
    }

    #[test]
    fn reads_project_files() {
        let f = Fixture::new();
        let write = |name: &str, text: &str| fs::write(f.dir.path().join(name), text).unwrap();
        write("package.json", r#"{"scripts": {"dev": "vite", "build": "vite build"}}"#);
        write("Makefile", "CC := gcc\nall: a ## Build all\n\techo\nclean:\n.PHONY: all\nx=1\n");
        write("justfile", "v := '1'\n# Run tests\ntest *args:\n  cargo test\n_hidden:\n");
        assert_eq!(f.values("npm run "), ["dev", "build"], "in the order they are written");
        assert_eq!(f.values("nr d")[0], "dev", "aliases are expanded");
        assert_eq!(f.values("make "), ["all", "clean"]);
        assert_eq!(f.complete("make a").candidates[0].description, "Build all");
        assert_eq!(f.values("just "), ["test"]);
    }

    #[test]
    fn reads_git_state() {
        let f = Fixture::new();
        let git = |arguments: &[&str]| {
            let done = Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(arguments)
                .current_dir(f.dir.path())
                .output()
                .unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["add", "Cargo.toml", "src"]);
        git(&["commit", "-q", "-m", "first"]);
        git(&["branch", "feature/login"]);
        fs::write(f.dir.path().join("src/main.rs"), "changed").unwrap();
        let mut branches = f.values("git switch ");
        branches.sort();
        assert_eq!(branches, ["feature/login", "main"]);
        assert_eq!(f.values("git switch log"), ["feature/login"]);
        let changed = f.complete("git add ").candidates;
        let main = changed.iter().find(|c| c.value == "src/main.rs").unwrap();
        assert_eq!(main.description, "modified");
        assert!(changed.iter().any(|c| c.value == "My File.txt" && c.description == "untracked"));
        assert!(!changed.iter().any(|c| c.value == "Cargo.toml"), "unchanged files are left out");
        // Names are relative to where the command runs.
        let inside = f.dir.path().join("src");
        let query = Query::new("git add ", &inside, &f.names).unwrap();
        assert_eq!(query.finish(None, &f.history).candidates[0].value, "main.rs");
    }

    #[test]
    fn merges_what_zsh_offers() {
        let f = Fixture::new();
        let query = Query::new("git ", f.dir.path(), &f.names).unwrap();
        assert_eq!(query.native_line().as_deref(), Some("git "));
        let found = |value: &str, about: &str| Match { value: value.into(), description: about.into() };
        let merged =
            query.finish(Some(&[found("add", "zsh text"), found("maintenance", "run tasks")]), &f.history);
        let get = |value: &str| merged.candidates.iter().find(|c| c.value == value).unwrap();
        assert_eq!(get("add").description, "Stage changes for the next commit");
        assert_eq!(get("maintenance").kind, Kind::Subcommand);

        // Files are only offered when nothing better is known.
        let query = Query::new("ssh ", f.dir.path(), &f.names).unwrap();
        let hosts = query.finish(Some(&[found("server", "")]), &f.history);
        assert_eq!(hosts.candidates.len(), 1);
        // Names zsh returns are recognised as files.
        let query = Query::new("vim ", f.dir.path(), &f.names).unwrap();
        let files = query.finish(Some(&[found("src", ""), found("Cargo.toml", "")]), &f.history);
        assert_eq!(files.candidates[0].value, "src/");
        assert_eq!(files.candidates[1].kind, Kind::File);
    }

    #[test]
    fn asks_zsh_about_the_start_of_the_word_only() {
        let f = Fixture::new();
        let line = |line: &str| Query::new(line, f.dir.path(), &f.names).unwrap().native_line();
        assert_eq!(line("git commit --am").as_deref(), Some("git commit --"));
        assert_eq!(line("git checkout feature/lo").as_deref(), Some("git checkout feature/"));
        assert_eq!(line("FOO=1 nr de").as_deref(), Some("npm run "));
        assert_eq!(line("ls --color=al").as_deref(), Some("ls --color="));
        assert_eq!(line("cd s"), None);
        assert_eq!(line("cat ~/x"), None);
        assert_eq!(line("gi"), None);
    }

    #[test]
    fn common_prefix_extends_the_word() {
        let f = Fixture::new();
        fs::write(f.dir.path().join("Cargo.lock"), "").unwrap();
        let completions = f.complete("cat Ca");
        assert_eq!(completions.common_prefix("Ca").as_deref(), Some("Cargo."));
        assert_eq!(f.complete("cat ").common_prefix(""), None);
    }

    #[test]
    fn special_characters_match_literally() {
        let f = Fixture::new();
        fs::write(f.dir.path().join("a!b$"), "").unwrap();
        assert_eq!(f.values("cat 'a!b$"), ["a!b$"]);
        assert_eq!(f.values("cat 'My F"), ["My File.txt"]);
        assert!(f.values("cat '^x").is_empty());
    }
}
