//! A forgiving shell lexer. It understands enough to know which word the
//! cursor is in, which command that word belongs to, and how to colour a line
//! that may still be half typed.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    Word {
        /// The word with quotes and escapes removed.
        value: String,
        /// The quote the word leaves open, if any.
        open: Option<char>,
    },
    /// `|`, `&&`, `;`, a newline: a new command follows.
    Separator,
    /// `>`, `<`, `2>&1`: a file name follows.
    Redirect,
    Comment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

pub fn lex(line: &str) -> Vec<Token> {
    let bytes = line.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            b' ' | b'\t' => i += 1,
            b'#' => {
                i = line[i..].find('\n').map_or(line.len(), |n| i + n);
                tokens.push(Token { range: start..i, kind: TokenKind::Comment });
            }
            b'\n' | b';' | b'(' | b')' | b'|' | b'&' => {
                i += 1;
                if bytes[start] == b'&' && bytes.get(i) == Some(&b'>') {
                    i += 1;
                    tokens.push(Token { range: start..i, kind: TokenKind::Redirect });
                    continue;
                }
                while i < bytes.len() && matches!(bytes[i], b'|' | b'&' | b';') {
                    i += 1;
                }
                tokens.push(Token { range: start..i, kind: TokenKind::Separator });
            }
            b'>' | b'<' => {
                while i < bytes.len() && matches!(bytes[i], b'>' | b'<' | b'&' | b'|') {
                    i += 1;
                }
                // `2>&1` names a descriptor, not a file.
                while bytes[i - 1] == b'&' && i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                tokens.push(Token { range: start..i, kind: TokenKind::Redirect });
            }
            _ => {
                let (end, value, open) = word(line, i);
                i = end;
                let descriptor =
                    value.bytes().all(|b| b.is_ascii_digit()) && matches!(bytes.get(i), Some(b'>' | b'<'));
                if !descriptor {
                    tokens.push(Token { range: start..i, kind: TokenKind::Word { value, open } });
                }
            }
        }
    }
    tokens
}

fn word(line: &str, start: usize) -> (usize, String, Option<char>) {
    let mut value = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0usize;
    let mut chars = line[start..].char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        match (quote, ch) {
            (Some('\''), '\'') => quote = None,
            (Some('"'), '"') => quote = None,
            (Some('\''), _) => value.push(ch),
            (_, '\\') => match chars.next() {
                // Inside double quotes a backslash only escapes a few.
                Some((_, next)) => {
                    if quote == Some('"') && !matches!(next, '"' | '\\' | '$' | '`' | '\n') {
                        value.push('\\');
                    }
                    value.push(next);
                }
                None => value.push('\\'),
            },
            (None, '\'' | '"') => quote = Some(ch),
            (_, '$') if chars.peek().is_some_and(|(_, next)| *next == '(') => {
                chars.next();
                depth += 1;
                value.push_str("$(");
            }
            (_, ')') if depth > 0 => {
                depth -= 1;
                value.push(')');
            }
            (Some(_), _) => value.push(ch),
            (None, ' ' | '\t' | '\n' | ';' | '|' | '&' | '(' | ')' | '<' | '>') if depth == 0 => {
                return (start + at, value, None);
            }
            (None, _) => value.push(ch),
        }
    }
    (line.len(), value, quote)
}

/// The command being typed at the end of a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    /// Finished words of the current command, without assignments, wrappers
    /// such as `sudo`, or redirections.
    pub words: Vec<String>,
    /// The word under the cursor, without quotes. Empty after a space.
    pub current: String,
    /// Byte range of the word under the cursor.
    pub range: Range<usize>,
    pub open_quote: Option<char>,
    /// The word is a redirection target.
    pub redirect: bool,
}

/// Commands that run another command given as their arguments.
const WRAPPERS: &[&str] = &[
    "sudo",
    "doas",
    "time",
    "env",
    "command",
    "builtin",
    "exec",
    "nohup",
    "nice",
    "xargs",
    "caffeinate",
    "noglob",
    "then",
    "do",
    "else",
    "if",
    "while",
    "until",
    "!",
    "{",
];

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Describes the word at the end of `line`, which is the text before the
/// cursor. Returns `None` inside a comment.
pub fn context(line: &str) -> Option<Context> {
    let tokens = lex(line);
    let at_word = matches!(tokens.last(), Some(Token { range, kind: TokenKind::Word { .. } })
        if range.end == line.len());
    if let Some(Token { kind: TokenKind::Comment, range }) = tokens.last()
        && range.end == line.len()
    {
        return None;
    }
    let split = tokens.len() - usize::from(at_word);
    let (current, open_quote, range) = match tokens.get(split) {
        Some(Token { range, kind: TokenKind::Word { value, open } }) => (value.clone(), *open, range.clone()),
        _ => (String::new(), None, line.len()..line.len()),
    };
    let mut context = Context { words: Vec::new(), current, range, open_quote, redirect: false };
    let mut skip_target = false;
    // After a wrapper, its own flags come before the command.
    let mut wrapped = false;
    for token in &tokens[..split] {
        match &token.kind {
            TokenKind::Separator => {
                context.words.clear();
                skip_target = false;
                wrapped = false;
            }
            TokenKind::Redirect => {
                skip_target = !line[token.range.clone()].ends_with(|c: char| c.is_ascii_digit())
            }
            TokenKind::Comment => {}
            TokenKind::Word { value, .. } => {
                if std::mem::take(&mut skip_target) {
                    continue;
                }
                if context.words.is_empty() {
                    if WRAPPERS.contains(&value.as_str()) {
                        wrapped = true;
                        continue;
                    }
                    if is_assignment(value) || (wrapped && value.starts_with('-')) {
                        continue;
                    }
                }
                context.words.push(value.clone());
            }
        }
    }
    context.redirect = skip_target;
    Some(context)
}

/// Characters that need quoting outside quotes.
fn needs_escape(ch: char) -> bool {
    " \t\n\\'\"`$&|;<>()[]{}*?!#~=%^".contains(ch)
}

/// Writes `text` so the shell reads it back as one word. A leading `~/` is
/// kept, since it was typed as a home directory.
pub fn quote(text: &str, open: Option<char>) -> String {
    match open {
        Some('\'') => format!("'{}", text.replace('\'', "'\\''")),
        Some(_) => {
            let mut out = String::from("\"");
            for ch in text.chars() {
                if matches!(ch, '"' | '\\' | '$' | '`') {
                    out.push('\\');
                }
                out.push(ch);
            }
            out
        }
        None => {
            let (mut out, rest) = match text.strip_prefix("~/") {
                Some(rest) => ("~/".to_owned(), rest),
                None => (String::new(), text),
            };
            for (at, ch) in rest.chars().enumerate() {
                // These are only special at the start of a word.
                let plain = matches!(ch, '=' | '%' | '^' | '#' | '~' | '!') && (at > 0 || !out.is_empty());
                if needs_escape(ch) && !plain {
                    out.push('\\');
                }
                out.push(ch);
            }
            out
        }
    }
}

/// Writes a path so that a shell reads it back as one word. Control characters
/// in it are spelled out: a line break in a file's name must not press Enter.
pub fn quote_path(path: &str) -> String {
    if !path.contains(char::is_control) {
        return quote(path, None);
    }
    let mut out = String::from("$'");
    for ch in path.chars() {
        match ch {
            '\\' | '\'' => out.extend(['\\', ch]),
            _ if ch.is_control() => {
                let bytes = ch.to_string().into_bytes();
                out.extend(bytes.iter().map(|byte| format!("\\{byte:03o}")));
            }
            _ => out.push(ch),
        }
    }
    out.push('\'');
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Highlight {
    Command,
    UnknownCommand,
    Option,
    Text,
    Quoted,
    Variable,
    Operator,
    Comment,
}

/// Colours a line. `known` tells whether a word is a command that exists.
pub fn highlight(line: &str, known: impl Fn(&str) -> bool) -> Vec<(Range<usize>, Highlight)> {
    let mut out = Vec::new();
    let mut expects_command = true;
    let mut wrapped = false;
    let mut target = false;
    for token in lex(line) {
        let raw = &line[token.range.clone()];
        let kind = match &token.kind {
            TokenKind::Separator => {
                expects_command = !raw.starts_with(')');
                wrapped = false;
                target = false;
                Highlight::Operator
            }
            TokenKind::Redirect => {
                target = !raw.ends_with(|c: char| c.is_ascii_digit());
                Highlight::Operator
            }
            TokenKind::Comment => Highlight::Comment,
            TokenKind::Word { value, .. } => {
                if std::mem::take(&mut target) {
                    Highlight::Text
                } else if expects_command {
                    if WRAPPERS.contains(&value.as_str()) {
                        wrapped = true;
                        Highlight::Command
                    } else if is_assignment(value) {
                        Highlight::Variable
                    } else if wrapped && value.starts_with('-') {
                        Highlight::Option
                    } else {
                        expects_command = false;
                        if known(value) { Highlight::Command } else { Highlight::UnknownCommand }
                    }
                } else if raw.starts_with('-') {
                    Highlight::Option
                } else if raw.starts_with(['\'', '"']) {
                    Highlight::Quoted
                } else if raw.starts_with('$') {
                    Highlight::Variable
                } else {
                    Highlight::Text
                }
            }
        };
        out.push((token.range, kind));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> (Vec<String>, String) {
        let context = context(line).unwrap();
        (context.words, context.current)
    }

    fn case(line: &str, before: &[&str], current: &str) {
        let expected = (before.iter().map(|s| (*s).to_owned()).collect(), current.to_owned());
        assert_eq!(words(line), expected, "{line}");
    }

    #[test]
    fn finds_the_command_being_typed() {
        case("", &[], "");
        case("gi", &[], "gi");
        case("git ", &["git"], "");
        case("git ch", &["git"], "ch");
        case("cd /tmp && git ch", &["git"], "ch");
        case("cat x | gre", &[], "gre");
        case("echo $(git br", &["echo"], "$(git br");
        case("FOO=1 BAR=2 car", &[], "car");
        case("sudo -E apt ins", &["apt"], "ins");
        case("for f in *; do ec", &[], "ec");
    }

    #[test]
    fn redirections_are_not_arguments() {
        case("ls > out -l", &["ls"], "-l");
        case("ls 2>&1 -l", &["ls"], "-l");
        assert!(context("ls > ou").unwrap().redirect);
        assert!(!context("ls 2>&1 a").unwrap().redirect);
    }

    #[test]
    fn quotes_and_escapes() {
        case("cat My\\ Fi", &["cat"], "My Fi");
        case("cat 'My Fi", &["cat"], "My Fi");
        assert_eq!(context("cat \"My Fi").unwrap().open_quote, Some('"'));
        assert_eq!(context("cat 'a b'").unwrap().open_quote, None);
        assert_eq!(context("cat My\\ Fi").unwrap().range, 4..10);
    }

    #[test]
    fn comments_have_no_context() {
        assert!(context("ls # some wor").is_none());
        case("echo a#b", &["echo"], "a#b");
    }

    #[test]
    fn quoting_round_trips() {
        for text in ["plain", "My File.txt", "it's", "a$b", "#x", "a=b", "x\"y", "é (1)"] {
            for open in [None, Some('\''), Some('"')] {
                let line = format!("cat {}", quote(text, open));
                assert_eq!(context(&line).unwrap().current, text, "{line}");
            }
        }
        assert_eq!(quote("~/My Dir/", None), "~/My\\ Dir/");
    }

    #[test]
    fn shells_read_quoted_paths_back() {
        let paths = [
            "/plain/file.txt",
            "/My Files/it's \"here\".png",
            "/a$HOME/`id`/$(id)/!x/*?[a]{b,c}",
            "/a&b;c|d<e>f(g)#h~i=j%k^l\\m",
            "/Screenshot 2026-12-26 at 10.17.04\u{202f}AM.png",
            "/é 世 🌧",
            "/two\nlines '1' \\ \t7\u{1b}[31m\u{85}8",
        ];
        for shell in ["/bin/zsh", "/bin/bash"] {
            let quoted: Vec<String> = paths.iter().map(|path| quote_path(path)).collect();
            assert!(!quoted.concat().contains(char::is_control));
            let script = format!("printf '%s\\0' {}", quoted.join(" "));
            let output = std::process::Command::new(shell).arg("-c").arg(script).output().unwrap();
            let read = String::from_utf8(output.stdout).unwrap();
            assert_eq!(read.split_terminator('\0').collect::<Vec<_>>(), paths, "{shell}");
        }
    }

    #[test]
    fn highlights_parts_of_a_line() {
        use Highlight::*;
        let kinds = |line: &str| -> Vec<Highlight> {
            highlight(line, |word| word == "git" || word == "grep").into_iter().map(|h| h.1).collect()
        };
        assert_eq!(
            kinds("git log -p 'x' | grep $HOME"),
            [Command, Text, Option, Quoted, Operator, Command, Variable]
        );
        assert_eq!(kinds("gti status"), [UnknownCommand, Text]);
        assert_eq!(kinds("sudo -E git"), [Command, Option, Command]);
        assert_eq!(kinds("A=1 git > f # hi"), [Variable, Command, Operator, Text, Comment]);
    }

    #[test]
    fn never_panics_on_partial_input() {
        let line = "a 'b\" \\ $(c \"d\\\" é)` && 2>&1 | <<< #x\n;;(";
        for (at, _) in line.char_indices() {
            lex(&line[..at]);
            context(&line[..at]);
            highlight(&line[at..], |_| true);
        }
    }
}
