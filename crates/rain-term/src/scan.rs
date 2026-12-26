//! Splits pty output into the bytes Ghostty should parse and the few sequences
//! Rain handles itself: its own shell marks, iTerm2 inline images and Sixel.
//!
//! The scanner keeps state between calls, so a sequence may be cut anywhere by
//! a read boundary. Everything it doesn't recognise passes through untouched
//! and in order.

/// OSC number Rain's shell integration uses. The marks also carry a random
/// per-session token, so program output can't forge one.
pub const RAIN_OSC: &str = "6973";

/// Upper bound for one captured sequence. Larger ones are dropped.
const MAX_CAPTURE: usize = 96 * 1024 * 1024;
/// A sequence is identified within this many bytes or not at all.
const MAX_PREFIX: usize = 64;

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// Bytes for the terminal.
    Bytes(Vec<u8>),
    /// Body of a Rain mark, after `6973;`.
    Mark(Vec<u8>),
    /// Body of an iTerm2 `OSC 1337` file command, after `1337;`.
    ITerm(Vec<u8>),
    /// A Sixel image: the DCS parameters and the data after `q`.
    Sixel { params: Vec<u8>, data: Vec<u8> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Capture {
    Mark,
    ITerm,
    Sixel,
}

#[derive(Debug)]
enum State {
    Ground,
    /// Holding a possible start of a sequence, beginning with ESC.
    Prefix,
    Capture {
        kind: Capture,
        /// The previous byte was ESC, which may begin the terminator.
        esc: bool,
        overflow: bool,
    },
}

#[derive(Debug)]
pub struct Scanner {
    state: State,
    held: Vec<u8>,
    body: Vec<u8>,
    params: Vec<u8>,
}

enum Verdict {
    NeedMore,
    PassThrough,
    Start(Capture),
}

const ITERM_COMMANDS: [&[u8]; 4] =
    [b"\x1b]1337;File=", b"\x1b]1337;MultipartFile=", b"\x1b]1337;FilePart=", b"\x1b]1337;FileEnd"];

fn classify(held: &[u8]) -> Verdict {
    match held {
        [] | [0x1b] => return Verdict::NeedMore,
        [0x1b, b']' | b'P', ..] => {}
        _ => return Verdict::PassThrough,
    }
    if held.len() > MAX_PREFIX {
        return Verdict::PassThrough;
    }
    if held[1] == b'P' {
        // Sixel is `ESC P <digits and semicolons> q`. Anything else, such as
        // DECRQSS or XTGETTCAP, has an intermediate byte before its final.
        return match held[2..].iter().find(|b| !matches!(b, b'0'..=b'9' | b';')) {
            None => Verdict::NeedMore,
            Some(b'q') => Verdict::Start(Capture::Sixel),
            Some(_) => Verdict::PassThrough,
        };
    }
    let mark = format!("\x1b]{RAIN_OSC};");
    if held == mark.as_bytes() {
        return Verdict::Start(Capture::Mark);
    }
    if ITERM_COMMANDS.contains(&held) {
        return Verdict::Start(Capture::ITerm);
    }
    let could_match =
        mark.as_bytes().starts_with(held) || ITERM_COMMANDS.iter().any(|command| command.starts_with(held));
    if could_match { Verdict::NeedMore } else { Verdict::PassThrough }
}

impl Default for Scanner {
    fn default() -> Self {
        Self { state: State::Ground, held: Vec::new(), body: Vec::new(), params: Vec::new() }
    }
}

impl Scanner {
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<Event>) {
        let mut pass: Vec<u8> = Vec::new();
        let mut i = 0;
        while i < input.len() {
            match &mut self.state {
                State::Ground => {
                    let rest = &input[i..];
                    match rest.iter().position(|&b| b == 0x1b) {
                        Some(at) => {
                            pass.extend_from_slice(&rest[..at]);
                            self.held.clear();
                            self.held.push(0x1b);
                            self.state = State::Prefix;
                            i += at + 1;
                        }
                        None => {
                            pass.extend_from_slice(rest);
                            i = input.len();
                        }
                    }
                }
                State::Prefix => {
                    let byte = input[i];
                    // A new ESC always restarts recognition.
                    if byte == 0x1b {
                        pass.append(&mut self.held);
                        self.held.push(0x1b);
                        i += 1;
                        continue;
                    }
                    self.held.push(byte);
                    i += 1;
                    match classify(&self.held) {
                        Verdict::NeedMore => {}
                        Verdict::PassThrough => {
                            pass.append(&mut self.held);
                            self.state = State::Ground;
                        }
                        Verdict::Start(kind) => {
                            if !pass.is_empty() {
                                out.push(Event::Bytes(std::mem::take(&mut pass)));
                            }
                            self.body.clear();
                            self.params.clear();
                            match kind {
                                // Keep the command name with its arguments.
                                Capture::ITerm => {
                                    self.body.extend_from_slice(&self.held[b"\x1b]1337;".len()..]);
                                }
                                Capture::Sixel => {
                                    self.params.extend_from_slice(&self.held[2..self.held.len() - 1]);
                                }
                                Capture::Mark => {}
                            }
                            self.held.clear();
                            self.state = State::Capture { kind, esc: false, overflow: false };
                        }
                    }
                }
                State::Capture { kind, esc, overflow } => {
                    let kind = *kind;
                    if *esc {
                        if input[i] == b'\\' {
                            i += 1;
                            let dropped = *overflow;
                            self.finish(kind, dropped, out);
                        } else {
                            // ESC ends a string even without `\`. The sequence
                            // is broken, so drop it and reread from this ESC.
                            self.body.clear();
                            self.held.clear();
                            self.held.push(0x1b);
                            self.state = State::Prefix;
                        }
                        continue;
                    }
                    let rest = &input[i..];
                    let end = rest.iter().position(|&b| {
                        matches!(b, 0x1b | 0x18 | 0x1a) || (b == 0x07 && kind != Capture::Sixel)
                    });
                    let body = &rest[..end.unwrap_or(rest.len())];
                    if self.body.len() + body.len() > MAX_CAPTURE {
                        *overflow = true;
                        self.body = Vec::new();
                    }
                    if !*overflow {
                        self.body.extend_from_slice(body);
                    }
                    let Some(end) = end else { break };
                    i += end + 1;
                    match rest[end] {
                        0x1b => *esc = true,
                        0x07 => {
                            let dropped = *overflow;
                            self.finish(kind, dropped, out);
                        }
                        // CAN and SUB cancel the sequence.
                        _ => {
                            self.body.clear();
                            self.state = State::Ground;
                        }
                    }
                }
            }
        }
        if !pass.is_empty() {
            out.push(Event::Bytes(pass));
        }
    }

    fn finish(&mut self, kind: Capture, dropped: bool, out: &mut Vec<Event>) {
        let body = std::mem::take(&mut self.body);
        self.state = State::Ground;
        if dropped {
            log::warn!("dropped a {kind:?} sequence larger than {MAX_CAPTURE} bytes");
            return;
        }
        out.push(match kind {
            Capture::Mark => Event::Mark(body),
            Capture::ITerm => Event::ITerm(body),
            Capture::Sixel => Event::Sixel { params: std::mem::take(&mut self.params), data: body },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Joins neighbouring byte events so results don't depend on chunking.
    fn normalise(events: Vec<Event>) -> Vec<Event> {
        let mut out: Vec<Event> = Vec::new();
        for event in events {
            if let (Some(Event::Bytes(last)), Event::Bytes(next)) = (out.last_mut(), &event) {
                last.extend_from_slice(next);
                continue;
            }
            out.push(event);
        }
        out
    }

    fn scan(input: &[u8], chunk: usize) -> Vec<Event> {
        let mut scanner = Scanner::default();
        let mut out = Vec::new();
        for part in input.chunks(chunk) {
            scanner.feed(part, &mut out);
        }
        normalise(out)
    }

    const MIXED: &[u8] = b"a\x1b[1mb\x1b]0;title\x07\x1b]6973;tok;P;0\x07mid\
        \x1b]1337;File=inline=1:AAAA\x07\x1b]1337;SetMark\x07\x1bP0;1q#0~-\x1b\\\
        \x1bP$qm\x1b\\\x1bP+q544e\x1b\\\x1b_Ga=T;AAAA\x1b\\end";

    #[test]
    fn splits_marks_and_images_from_ordinary_output() {
        let events = scan(MIXED, MIXED.len());
        assert_eq!(
            events,
            vec![
                Event::Bytes(b"a\x1b[1mb\x1b]0;title\x07".to_vec()),
                Event::Mark(b"tok;P;0".to_vec()),
                Event::Bytes(b"mid".to_vec()),
                Event::ITerm(b"File=inline=1:AAAA".to_vec()),
                Event::Bytes(b"\x1b]1337;SetMark\x07".to_vec()),
                Event::Sixel { params: b"0;1".to_vec(), data: b"#0~-".to_vec() },
                Event::Bytes(b"\x1bP$qm\x1b\\\x1bP+q544e\x1b\\\x1b_Ga=T;AAAA\x1b\\end".to_vec()),
            ]
        );
    }

    #[test]
    fn result_does_not_depend_on_read_boundaries() {
        let whole = scan(MIXED, MIXED.len());
        for chunk in 1..MIXED.len() {
            assert_eq!(scan(MIXED, chunk), whole, "chunk size {chunk}");
        }
    }

    #[test]
    fn cancelled_and_broken_captures_are_dropped() {
        assert_eq!(scan(b"\x1b]6973;x\x18ok", 3), vec![Event::Bytes(b"ok".to_vec())]);
        assert_eq!(scan(b"\x1b]6973;x\x1b[0mok", 2), vec![Event::Bytes(b"\x1b[0mok".to_vec())]);
    }

    #[test]
    fn st_terminates_marks() {
        assert_eq!(
            scan(b"\x1b]6973;x\x1b\\y", 1),
            vec![Event::Mark(b"x".to_vec()), Event::Bytes(b"y".to_vec())]
        );
    }
}
