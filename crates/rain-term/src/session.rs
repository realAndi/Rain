//! A running shell, split into one block per command.
//!
//! Between commands, output belongs to the shell's own prompt and line editor.
//! Rain has its own editor, so that part goes to a screen nobody sees. Each
//! command then gets a Ghostty terminal to itself.
//!
//! A standard session does neither: everything goes to one terminal, as in any
//! other terminal app. The shell's marks still say what runs and where.

use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use anyhow::Result;
use flume::Sender;
use libghostty_vt::{color::Rgb, mode::Mode};
use portable_pty::{ChildKiller, MasterPty, PtySize, native_pty_system};

use crate::{
    inline_image::{ITermImages, Metrics, to_kitty},
    keys::{KeyInput, Keyboard, MouseInput},
    output::{self, Output},
    scan::{Event, Scanner},
    screen::{Colors, IMAGE_BYTES, Position, Request, Screen, Size},
    shell::{self, Line, Mark, Names, Shell},
    sixel,
};

/// Bound to widgets by the shell integration. No keyboard sends these.
const CLEAR_LINE: &[u8] = b"\x1b[6973~";
const REDRAW_PROMPT: &[u8] = b"\x1b[6974~";
const ABANDON_LINE: &[u8] = b"\x1b[6975~";
/// Followed by the cursor, the old line and the new one. See `_rain_edit`.
const EDIT_LINE: &str = "\x1b[6976~";
const ASK_LINE: &[u8] = b"\x1b[6977~";

/// A change to the line being typed that Mac apps have a shortcut for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEdit {
    GoToStart,
    GoToEnd,
    WordLeft,
    WordRight,
    DeleteLine,
    DeleteToEnd,
    DeleteWordRight,
    Undo,
}

impl LineEdit {
    /// What the shell integration binds to the widget that does this. Works
    /// whatever keys the person has set up, also in vi mode.
    fn widget(self) -> &'static [u8] {
        match self {
            Self::GoToStart => b"\x1b[6978~",
            Self::GoToEnd => b"\x1b[6979~",
            Self::WordLeft => b"\x1b[6980~",
            Self::WordRight => b"\x1b[6981~",
            Self::DeleteLine => b"\x1b[6982~",
            Self::DeleteToEnd => b"\x1b[6983~",
            Self::DeleteWordRight => b"\x1b[6984~",
            Self::Undo => b"\x1b[6985~",
        }
    }

    /// The keys that do this in most programs with a line to type in.
    fn keys(self) -> &'static [u8] {
        match self {
            Self::GoToStart => b"\x01",
            Self::GoToEnd => b"\x05",
            Self::WordLeft => b"\x1bb",
            Self::WordRight => b"\x1bf",
            Self::DeleteLine => b"\x15",
            Self::DeleteToEnd => b"\x0b",
            Self::DeleteWordRight => b"\x1bd",
            Self::Undo => b"\x1f",
        }
    }
}
/// After Enter, what the shell says about the line for this long is about
/// keys pressed before.
const ENTER_PAUSE: Duration = Duration::from_millis(100);
/// A startup file that stops in the middle of a line for this long is asking
/// something.
const QUESTION_PAUSE: Duration = Duration::from_millis(700);
/// A program that prints now and then shouldn't have its output packed each
/// time.
const PACK_PAUSE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub exit: i32,
    pub duration: Duration,
}

pub struct Block {
    pub id: BlockId,
    /// Empty for output the shell printed before its first prompt.
    pub command: String,
    pub cwd: PathBuf,
    pub started: Instant,
    pub started_at: SystemTime,
    /// `None` while the command runs.
    pub outcome: Option<Outcome>,
    pub screen: Screen,
}

impl Block {
    pub fn is_startup(&self) -> bool {
        self.command.is_empty()
    }

    pub fn is_running(&self) -> bool {
        self.outcome.is_none()
    }
}

/// A command that ran in a standard session.
#[derive(Debug, Clone, PartialEq)]
pub struct Ran {
    pub command: String,
    pub cwd: PathBuf,
    pub outcome: Outcome,
}

/// What changed while handling output.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// The shell waits for a command.
    Ready,
    Started(BlockId),
    Finished(BlockId),
    /// A command ended in a standard session, where it has no block.
    Ran(Ran),
    Cleared,
    /// The shell wants more lines, as after `for x in 1 2; do`. The text goes
    /// back into the editor.
    Incomplete(String),
    /// Text typed before the shell was ready for it.
    Typed(String),
    Environment(Vec<(String, String)>),
    Names(Names),
    /// The line at the shell's own prompt changed or was drawn again.
    Line,
    /// The answer to [`Session::ask_line`] is in.
    LineAsked,
    Request(Request),
}

#[derive(Debug, Clone)]
pub struct Options {
    pub shell: PathBuf,
    pub cwd: PathBuf,
    pub size: Size,
    pub colors: Colors,
    /// Lines to keep in all.
    pub scrollback_lines: usize,
    pub max_blocks: usize,
    pub environment: HashMap<String, String>,
    /// One ordinary terminal, without blocks or Rain's editor.
    pub standard: bool,
}

/// Where output goes at the moment.
enum Target {
    /// The shell's own line editor.
    Prompt,
    /// The last block.
    Block,
    /// The shell accepted a line but hasn't started it. It may still turn out
    /// to be a syntax error.
    Accepted(Box<Screen>),
}

struct Pty {
    /// The shell's process.
    shell: Option<u32>,
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

impl Pty {
    /// How the terminal treats what is typed: the flags in `c_lflag`.
    fn modes(&self) -> Option<libc::tcflag_t> {
        let terminal = self.master.as_raw_fd()?;
        let mut modes = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: the file stays open as long as `master`, and a result of 0
        // means that all of `modes` was written.
        unsafe { (libc::tcgetattr(terminal, modes.as_mut_ptr()) == 0).then(|| modes.assume_init().c_lflag) }
    }
}

pub struct Session {
    shell: Shell,
    token: String,
    size: Size,
    colors: Colors,
    scrollback_lines: usize,
    max_blocks: usize,
    cwd: PathBuf,
    scanner: Scanner,
    iterm: ITermImages,
    keyboard: Keyboard,
    prompt: Screen,
    target: Target,
    blocks: Vec<Block>,
    next_id: u64,
    /// The shell's line editor accepts input.
    ready: bool,
    /// A command Rain sent that hasn't started yet.
    submitted: Option<String>,
    /// A command waiting for the shell to be ready.
    queued: Option<String>,
    /// Keys typed before the prompt was ready. May hold whole lines.
    typeahead: String,
    last_output: Instant,
    writer: Sender<Vec<u8>>,
    updates: Vec<Update>,
    /// Everything goes to the last block, which stays open.
    standard: bool,
    /// What `standard` becomes at the next prompt.
    wants_standard: bool,
    /// The command running in a standard session, and since when.
    command: Option<(String, Instant)>,
    /// What is being typed at the shell's own prompt, if that is known.
    line: Option<Line>,
    /// Where the line starts, for a shell that can't tell what is on it.
    /// With the number of rows the screen had dropped by then.
    line_start: Option<(Position, usize)>,
    /// When Enter was sent, until the shell reacts to it.
    entered: Option<Instant>,
    pty: Option<Pty>,
}

impl Session {
    /// Starts a shell. Feed what the output yields to [`Session::feed`]; it
    /// ends when the shell exits.
    pub fn spawn(options: Options) -> Result<(Self, Output)> {
        let token = shell::new_token()?;
        let command = shell::command(&options.shell, &options.cwd, &token, &options.environment)?;
        let pair = native_pty_system().openpty(pty_size(options.size))?;
        let mut child = pair.slave.spawn_command(command)?;
        drop(pair.slave);
        let killer = child.clone_killer();
        let shell = child.process_id();
        let reader = pair.master.try_clone_reader()?;
        let mut output = pair.master.take_writer()?;
        let received = output::read(reader, move || {
            let _ = child.wait();
        })?;
        // Writing blocks when a program doesn't read its input.
        let (writer, writes) = flume::unbounded::<Vec<u8>>();
        std::thread::Builder::new().name("pty-write".into()).spawn(move || {
            for bytes in writes {
                if output.write_all(&bytes).and_then(|()| output.flush()).is_err() {
                    break;
                }
            }
        })?;

        let pty = Pty { shell, master: pair.master, killer };
        Ok((Self::new(options, token, writer, Some(pty))?, received))
    }

    fn new(options: Options, token: String, writer: Sender<Vec<u8>>, pty: Option<Pty>) -> Result<Self> {
        let shell = Shell::of(&options.shell);
        // Without integration there is nothing to tell commands apart by.
        let standard = options.standard || shell == Shell::Other;
        let mut session = Self {
            shell,
            standard,
            wants_standard: standard,
            command: None,
            line: None,
            line_start: None,
            entered: None,
            token,
            prompt: Screen::new(options.size, &options.colors, 0)?,
            size: options.size,
            colors: options.colors,
            scrollback_lines: options.scrollback_lines,
            max_blocks: options.max_blocks.max(1),
            cwd: options.cwd,
            scanner: Scanner::default(),
            iterm: ITermImages::default(),
            keyboard: Keyboard::new()?,
            target: Target::Block,
            blocks: Vec::new(),
            next_id: 0,
            ready: false,
            submitted: None,
            queued: None,
            typeahead: String::new(),
            last_output: Instant::now(),
            writer,
            updates: Vec::new(),
            pty,
        };
        // Startup files may print something or ask a question, so what they
        // write is shown like a running command until the first prompt.
        session.open_block(String::new())?;
        Ok(session)
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// A block brought up to the current size and colours.
    pub fn block_mut(&mut self, index: usize) -> Option<&mut Block> {
        let block = self.blocks.get_mut(index)?;
        if let Err(error) =
            block.screen.resize(self.size).and_then(|()| block.screen.set_colors(&self.colors))
        {
            log::error!("could not resize a block: {error}");
        }
        Some(block)
    }

    /// Rows a block takes up. Until `current` is asked for, a block that was
    /// laid out for another width may answer with its old height.
    pub fn block_rows(&mut self, index: usize, current: bool) -> usize {
        let editing = self.at_prompt();
        let block = if current { self.block_mut(index) } else { self.blocks.get_mut(index) };
        block.map_or(0, |block| {
            let with_cursor = block.is_running() && !editing;
            block.screen.content_rows(with_cursor)
        })
    }

    pub fn is_current(&self, index: usize) -> bool {
        self.blocks.get(index).is_none_or(|block| block.screen.size() == self.size)
    }

    pub fn find_mut(&mut self, id: BlockId) -> Option<&mut Block> {
        self.blocks.iter_mut().find(|block| block.id == id)
    }

    /// Packs away finished blocks that aren't in view, a few at a time.
    pub fn rest(&mut self, in_view: &[BlockId]) {
        let idle = |block: &&mut Block| {
            !block.is_running() && !block.screen.is_asleep() && !in_view.contains(&block.id)
        };
        for block in self.blocks.iter_mut().filter(idle).take(4) {
            block.screen.sleep();
        }
    }

    /// Packs what has scrolled off the top of screens that are awake, once
    /// there has been no output for a while. Stops after about `limit`, and
    /// goes on from there the next time.
    pub fn pack(&mut self, limit: Duration) {
        if self.last_output.elapsed() < PACK_PAUSE {
            return;
        }
        let started = Instant::now();
        for block in &mut self.blocks {
            while block.screen.pack() {
                if started.elapsed() >= limit {
                    return;
                }
            }
        }
    }

    /// The blocks to show. A standard session only shows its one terminal.
    pub fn shown(&self) -> &[Block] {
        let hidden = if self.standard { self.blocks.len().saturating_sub(1) } else { 0 };
        &self.blocks[hidden..]
    }

    pub fn is_standard(&self) -> bool {
        self.standard
    }

    /// Switches between blocks and one ordinary terminal. While a command
    /// runs, that waits for the next prompt.
    pub fn set_standard(&mut self, standard: bool) -> Result<()> {
        self.wants_standard = standard || self.shell == Shell::Other;
        if self.wants_standard == self.standard {
            return Ok(());
        }
        if self.is_starting() && !self.standard {
            // The first prompt goes below what the startup files print.
            self.standard = true;
        } else if self.ready {
            self.switch()?;
            if self.standard {
                // The prompt on screen went to the hidden one.
                self.send(REDRAW_PROMPT);
            }
        }
        Ok(())
    }

    /// Does what `set_standard` asked for. Only right at a prompt.
    fn switch(&mut self) -> Result<()> {
        self.standard = self.wants_standard;
        if self.standard {
            self.open_block(String::new())?;
        } else {
            if let Some(mut block) = self.blocks.pop()
                && block.screen.content_rows(false) > 0
            {
                block.outcome = Some(Outcome { exit: 0, duration: block.started.elapsed() });
                self.blocks.push(block);
            }
            self.prompt = Screen::new(self.size, &self.colors, 0)?;
            self.target = Target::Prompt;
        }
        Ok(())
    }

    /// The command that is running, however it is shown.
    pub fn current_command(&self) -> Option<&str> {
        if self.standard {
            return self.command.as_ref().map(|(command, _)| command.as_str());
        }
        self.running().filter(|block| !block.is_startup()).map(|block| block.command.as_str())
    }

    /// Whether closing the session would stop something that is running.
    pub fn is_busy(&self) -> bool {
        // Startup files can start a program too, and then never get further.
        if self.shell == Shell::Other || self.is_starting() {
            return self.shell_is_in_front() == Some(false);
        }
        self.current_command().is_some()
    }

    /// Whether a program reads a line without showing it, as for a password.
    pub fn wants_password(&self) -> bool {
        // The shell's own line editor hides keys too, but takes them one by one.
        let modes = self.pty.as_ref().and_then(Pty::modes);
        modes.is_some_and(|modes| modes & (libc::ECHO | libc::ICANON) == libc::ICANON)
    }

    /// Whether the shell itself reads the keyboard, rather than a program.
    fn shell_listens(&self) -> bool {
        if self.shell != Shell::Other {
            return self.ready;
        }
        self.shell_is_in_front() == Some(true)
    }

    /// Whether the terminal belongs to the shell at the moment, and not to a
    /// program it started. `None` once the shell is gone.
    fn shell_is_in_front(&self) -> Option<bool> {
        let pty = self.pty.as_ref()?;
        let front = u32::try_from(pty.master.process_group_leader()?).ok()?;
        Some(front == pty.shell?)
    }

    /// The running command, if any.
    pub fn running(&self) -> Option<&Block> {
        self.blocks.last().filter(|block| block.is_running())
    }

    pub fn running_mut(&mut self) -> Option<&mut Block> {
        self.blocks.last_mut().filter(|block| block.is_running())
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn shell(&self) -> Shell {
        self.shell
    }

    /// Whether Rain's editor should be shown rather than the program's input.
    ///
    /// That includes the time the shell takes to start: commands wait until
    /// it is ready. The exception is a startup file that asks a question.
    pub fn at_prompt(&self) -> bool {
        if self.standard {
            return false;
        }
        self.running().is_none_or(|block| {
            block.is_startup()
                && !(block.screen.cursor_col() > 0 && self.last_output.elapsed() > QUESTION_PAUSE)
        })
    }

    pub fn is_starting(&self) -> bool {
        if self.standard {
            return !self.ready && self.command.is_none();
        }
        self.running().is_some_and(Block::is_startup)
    }

    pub fn take_updates(&mut self) -> Vec<Update> {
        std::mem::take(&mut self.updates)
    }

    pub fn clear_blocks(&mut self) {
        self.blocks.retain(Block::is_running);
        self.updates.push(Update::Cleared);
        if self.standard
            && let Some(block) = self.blocks.last_mut().filter(|block| !block.screen.is_alternate())
        {
            // The screen first: erasing it can move it to the scrollback.
            block.screen.write(b"\x1b[H\x1b[2J\x1b[3J");
            if self.shell_listens() {
                self.send(if self.shell == Shell::Other { &b"\x0c"[..] } else { REDRAW_PROMPT });
            }
        }
    }

    pub fn set_option_as_alt(&mut self, value: bool) {
        self.keyboard.option_as_alt = value;
    }

    pub fn set_colors(&mut self, colors: Colors) -> Result<()> {
        self.prompt.set_colors(&colors)?;
        self.colors = colors;
        // Finished blocks follow when they are next shown.
        if let Some(index) = self.blocks.len().checked_sub(1) {
            self.block_mut(index);
        }
        Ok(())
    }

    pub fn resize(&mut self, size: Size) -> Result<()> {
        if size == self.size || size.cols == 0 || size.rows == 0 {
            return Ok(());
        }
        self.size = size;
        // Rows move. bash draws its prompt again, which gives a new start.
        self.line_start = None;
        self.prompt.resize(size)?;
        if let Target::Accepted(screen) = &mut self.target {
            screen.resize(size)?;
        }
        if let Some(index) = self.blocks.len().checked_sub(1) {
            self.block_mut(index);
        }
        if let Some(pty) = &self.pty {
            pty.master.resize(pty_size(size))?;
        }
        self.flush_replies();
        Ok(())
    }

    fn send(&self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            // Fails only when the shell is gone, which the reader reports.
            let _ = self.writer.send(bytes);
        }
    }

    /// Runs a command, as if typed at the shell's prompt.
    pub fn submit(&mut self, command: &str) {
        if !self.ready {
            self.queued = Some(command.to_owned());
            return;
        }
        // Control characters could end the paste early or trigger widgets.
        let command: String = command
            .replace("\r\n", "\n")
            .chars()
            .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
            .collect();
        let mut bytes = CLEAR_LINE.to_vec();
        if self.shell == Shell::Zsh || self.prompt.mode(Mode::BRACKETED_PASTE) {
            bytes.extend_from_slice(b"\x1b[200~");
            bytes.extend_from_slice(command.as_bytes());
            bytes.extend_from_slice(b"\x1b[201~");
        } else if command.contains(['\n', '\t']) {
            // Old bash has no paste mode: newlines would submit each line and
            // tabs would complete.
            bytes.extend_from_slice(ansi_c_quote(&command).as_bytes());
        } else {
            bytes.extend_from_slice(command.as_bytes());
        }
        bytes.push(b'\r');
        // Holds the echo and any syntax error for `rejected_output`.
        if let Ok(screen) = Screen::new(self.size, &self.colors, 0) {
            self.prompt = screen;
        }
        self.submitted = Some(command);
        self.ready = false;
        self.send(bytes);
    }

    /// Sends a key to the running program.
    pub fn key(&mut self, input: &KeyInput) -> Result<bool> {
        let screen = match self.blocks.last() {
            Some(block) if block.is_running() => &block.screen,
            _ => &self.prompt,
        };
        let bytes = self.keyboard.encode(screen, input)?;
        let sent = !bytes.is_empty();
        self.typed(&bytes);
        self.send(bytes);
        Ok(sent)
    }

    /// Notes keys after which the line isn't what it was.
    fn typed(&mut self, bytes: &[u8]) {
        // Ctrl-R and Ctrl-S put a search in place of bash's line.
        let search = self.shell == Shell::Bash && matches!(bytes, [0x12 | 0x13]);
        if search || bytes.iter().any(|byte| matches!(byte, b'\r' | b'\n')) {
            self.line = None;
            self.line_start = None;
            self.entered = Some(Instant::now());
        }
    }

    /// What is being typed at the shell's own prompt in a standard session.
    pub fn line(&self) -> Option<&Line> {
        self.line.as_ref().filter(|_| self.standard && self.ready && self.command.is_none())
    }

    /// Asks the shell for its line, which then includes every key sent so
    /// far. Returns false if it can't answer, and `line` is all there is.
    pub fn ask_line(&mut self) -> bool {
        let answers = self.shell == Shell::Zsh && self.line().is_some();
        if answers {
            self.send(ASK_LINE);
        }
        answers
    }

    /// Whether [`Session::edit_line`] can put this text on the line.
    pub fn can_type(&self, text: &str) -> bool {
        self.shell == Shell::Zsh || !text.contains(char::is_control)
    }

    /// Changes the line at the shell's own prompt. `cursor` is in bytes.
    pub fn edit_line(&mut self, text: &str, cursor: usize) {
        let Some(old) = self.line().cloned() else { return };
        if !self.can_type(text) {
            return;
        }
        let after = text[cursor..].chars().count();
        let bytes = if self.shell == Shell::Zsh {
            let encode = |text: &str| {
                text.replace('%', "%25").replace(';', "%3B").replace('\n', "%0A").replace('\t', "%09")
            };
            let (from, to) = (encode(&old.text), encode(text));
            format!("{EDIT_LINE}{};{from};{to}\x07", text[..cursor].chars().count()).into_bytes()
        } else if let Some(rest) =
            text.strip_prefix(&old.text).filter(|_| old.cursor == old.text.len() && after == 0)
        {
            rest.as_bytes().to_vec()
        } else {
            let mut bytes = CLEAR_LINE.to_vec();
            bytes.extend_from_slice(text.as_bytes());
            bytes.extend(b"\x1b[D".repeat(after));
            bytes
        };
        self.line = Some(Line { text: text.to_owned(), cursor, suggested: false });
        self.send(bytes);
    }

    /// Edits the line at the shell's own prompt, or in the program that runs.
    pub fn line_edit(&mut self, edit: LineEdit) {
        let at_prompt = self.line().is_some();
        self.send(if at_prompt { edit.widget() } else { edit.keys() });
    }

    /// Reads bash's line from the screen, since bash can't tell.
    fn read_line(&mut self) {
        let Some((start, dropped)) = self.line_start.filter(|_| self.standard && self.ready) else { return };
        let Some(block) = self.blocks.last_mut() else { return };
        let row = start.row.checked_sub(block.screen.dropped() - dropped);
        let line = row.and_then(|row| block.screen.typed_from(Position { row, ..start }));
        let line = line.filter(|(text, _)| !text.contains('\n'));
        let line = line.map(|(text, cursor)| Line { text, cursor, suggested: false });
        if line != self.line {
            self.line = line;
            self.updates.push(Update::Line);
        }
    }

    /// Sends typed text to the running program.
    pub fn text(&mut self, text: &str) {
        self.typed(text.as_bytes());
        self.send(text.as_bytes());
    }

    pub fn interrupt(&mut self) {
        self.send(*b"\x03");
    }

    pub fn paste(&mut self, text: &str) {
        let Some(block) = self.running() else { return };
        let mut bytes = text.as_bytes().to_vec();
        let mut encoded = vec![0u8; bytes.len() + 16];
        let bracketed = block.screen.mode(Mode::BRACKETED_PASTE);
        match libghostty_vt::paste::encode(&mut bytes, bracketed, &mut encoded) {
            Ok(len) => {
                encoded.truncate(len);
                if !bracketed {
                    self.typed(&encoded);
                }
                self.send(encoded);
            }
            Err(error) => log::error!("could not paste: {error}"),
        }
    }

    /// Reports a mouse event to the running program if it asked for them.
    pub fn mouse(&mut self, input: &MouseInput) -> Result<bool> {
        let Some(block) = self.blocks.last().filter(|block| block.is_running()) else {
            return Ok(false);
        };
        let bytes = self.keyboard.encode_mouse(&block.screen, input)?;
        let sent = !bytes.is_empty();
        self.send(bytes);
        Ok(sent)
    }

    /// Scrolls a full-screen program that has no mouse support.
    pub fn scroll_program(&mut self, lines: i32) -> Result<bool> {
        let Some(block) = self.blocks.last().filter(|block| block.is_running()) else {
            return Ok(false);
        };
        let bytes = self.keyboard.encode_scroll(&block.screen, lines)?;
        let sent = !bytes.is_empty();
        self.send(bytes);
        Ok(sent)
    }

    /// Tells the running program whether the window has focus.
    pub fn focus(&mut self, focused: bool) {
        if self.running().is_some_and(|block| block.screen.mode(Mode::FOCUS_EVENT)) {
            self.send(if focused { *b"\x1b[I" } else { *b"\x1b[O" });
        }
    }

    fn target_screen(&mut self) -> &mut Screen {
        match &mut self.target {
            Target::Prompt => &mut self.prompt,
            Target::Accepted(screen) => screen,
            Target::Block => match self.blocks.last_mut() {
                Some(block) => &mut block.screen,
                None => &mut self.prompt,
            },
        }
    }

    /// Handles output read from the pty.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<()> {
        self.last_output = Instant::now();
        let mut events = Vec::new();
        self.scanner.feed(bytes, &mut events);
        for event in events {
            match event {
                Event::Bytes(bytes) => {
                    self.target_screen().write(&bytes);
                    self.flush_replies();
                }
                Event::Mark(body) => match Mark::parse(&body, &self.token) {
                    Some(mark) => self.mark(mark)?,
                    None => log::warn!("ignored a shell mark without this session's token"),
                },
                Event::ITerm(body) => {
                    let metrics = self.metrics();
                    if let Some(image) = self.iterm.command(&body, metrics) {
                        self.target_screen().write(&image);
                    }
                }
                Event::Sixel { params, data } => {
                    let Rgb { r, g, b } = self.colors.background;
                    if let Some(image) = sixel::decode(&params, &data, [r, g, b]) {
                        let metrics = self.metrics();
                        let screen = self.target_screen();
                        // Sixel leaves the cursor in the column it started in.
                        let col = screen.cursor_col() + 1;
                        screen.write(&to_kitty(image, None, metrics));
                        screen.write(format!("\x1b[{col}G").as_bytes());
                    }
                }
            }
        }
        self.read_line();
        self.trim();
        Ok(())
    }

    /// Changes how much is kept, also of what is there already.
    pub fn set_limits(&mut self, lines: usize, max_blocks: usize) -> Result<()> {
        if (self.scrollback_lines, self.max_blocks) == (lines, max_blocks) {
            return Ok(());
        }
        (self.scrollback_lines, self.max_blocks) = (lines, max_blocks.max(1));
        if let Some(block) = self.running_mut() {
            block.screen.set_scrollback_lines(lines)?;
        }
        self.trim();
        Ok(())
    }

    /// Removes the oldest blocks once the ones after them have enough lines.
    /// Blocks go as a whole, so none is left without its beginning.
    fn trim(&mut self) {
        let (mut lines, mut keep) = (0, 0);
        for block in self.blocks.iter_mut().rev() {
            if lines >= self.scrollback_lines || keep == self.max_blocks {
                break;
            }
            // Measuring what is still being written takes too long.
            let rows = if block.is_running() {
                block.screen.scrollback_rows()
            } else {
                block.screen.content_rows(false)
            };
            // The command is a line too.
            lines += rows + 1;
            keep += 1;
        }
        self.blocks.drain(..self.blocks.len() - keep);
        self.trim_images(IMAGE_BYTES);
    }

    /// Drops the pictures of older blocks once the newer ones take up all the
    /// memory there is for them. The engine does the same within a block.
    fn trim_images(&mut self, limit: u64) {
        let mut bytes = 0;
        for block in self.blocks.iter_mut().rev() {
            let own = block.screen.image_bytes();
            bytes += own;
            if own > 0 && bytes > limit && !block.is_running() {
                block.screen.drop_images();
            }
        }
    }

    fn metrics(&self) -> Metrics {
        Metrics {
            cols: self.size.cols,
            rows: self.size.rows,
            cell_width: self.size.cell_width,
            cell_height: self.size.cell_height,
        }
    }

    fn flush_replies(&mut self) {
        let hidden = matches!(self.target, Target::Prompt);
        let screen = self.target_screen();
        let replies = screen.take_replies();
        let requests = screen.take_requests();
        self.send(replies);
        // Titles and bells from the shell's own prompt would only be noise.
        if !hidden {
            self.updates.extend(requests.into_iter().map(Update::Request));
        }
    }

    fn start_block(&mut self, command: String) -> Result<()> {
        let id = self.open_block(command)?;
        self.updates.push(Update::Started(id));
        Ok(())
    }

    fn open_block(&mut self, command: String) -> Result<BlockId> {
        let id = BlockId(self.next_id);
        self.next_id += 1;
        self.blocks.push(Block {
            id,
            command,
            cwd: self.cwd.clone(),
            started: Instant::now(),
            started_at: SystemTime::now(),
            outcome: None,
            screen: Screen::new(self.size, &self.colors, self.scrollback_lines)?,
        });
        self.target = Target::Block;
        Ok(id)
    }

    fn finish_block(&mut self, exit: i32) {
        let Some(block) = self.blocks.last_mut().filter(|block| block.is_running()) else {
            return;
        };
        block.outcome = Some(Outcome { exit, duration: block.started.elapsed() });
        let id = block.id;
        if block.is_startup() && block.screen.content_rows(false) == 0 {
            self.blocks.pop();
        } else if matches!(block.command.trim(), "clear" | "reset") && exit == 0 {
            self.blocks.clear();
            self.updates.push(Update::Cleared);
        }
        self.updates.push(Update::Finished(id));
    }

    fn mark(&mut self, mark: Mark) -> Result<()> {
        if self.standard {
            return self.standard_mark(mark);
        }
        match mark {
            Mark::Execute { command } => {
                // bash reports each subshell of one command line.
                if self.submitted.is_none() && self.running().is_some() {
                    return Ok(());
                }
                // Prefer what the user wrote: history expansion and aliases
                // can change what the shell reports.
                let command = self.submitted.take().unwrap_or(command);
                self.start_block(command)?;
            }
            Mark::LineFinished => {
                if self.submitted.is_some() && matches!(self.target, Target::Prompt) {
                    let screen = Screen::new(self.size, &self.colors, 0)?;
                    self.target = Target::Accepted(Box::new(screen));
                }
            }
            Mark::Prompt { exit, cwd } => {
                if let Some(command) = self.submitted.take() {
                    self.reject(command, exit)?;
                } else {
                    self.finish_block(exit);
                }
                self.cwd = cwd;
                self.target = Target::Prompt;
                if self.wants_standard {
                    self.switch()?;
                }
            }
            Mark::Ready { continuation: false } => {
                self.ready = true;
                self.updates.push(Update::Ready);
                if let Some(command) = self.queued.take() {
                    self.submit(&command);
                } else if let Some((line, rest)) = self.typeahead.split_once('\n') {
                    // Enter was pressed too, so run it as a terminal would.
                    let (line, rest) = (line.to_owned(), rest.to_owned());
                    self.typeahead = rest;
                    self.submit(&line);
                } else if !self.typeahead.is_empty() {
                    let text = std::mem::take(&mut self.typeahead);
                    self.updates.push(Update::Typed(text));
                }
            }
            Mark::Ready { continuation: true } => {
                if let Some(command) = self.submitted.take() {
                    self.target = Target::Prompt;
                    // A signal would be lost if zsh is still running the hook
                    // that sent this mark. A key waits its turn.
                    if self.shell == Shell::Zsh {
                        self.send(ABANDON_LINE);
                    } else {
                        self.interrupt();
                    }
                    self.updates.push(Update::Incomplete(command));
                }
            }
            Mark::Buffer(keys) => self.typeahead.push_str(&typed_text(&keys)),
            Mark::Environment(values) => self.updates.push(Update::Environment(values)),
            Mark::Names(names) => self.updates.push(Update::Names(names)),
            // Only of use once the session is a standard one.
            Mark::Line { line, .. } => self.line = line,
        }
        Ok(())
    }

    /// Handles a mark in a standard session. The shell does what it always
    /// does there, so this only takes notes.
    fn standard_mark(&mut self, mark: Mark) -> Result<()> {
        match mark {
            Mark::Execute { command } => {
                self.leave_line();
                // bash reports each subshell of one command line.
                if self.command.is_none() {
                    self.command = Some((command, Instant::now()));
                    self.updates.extend(self.blocks.last().map(|block| Update::Started(block.id)));
                }
            }
            Mark::LineFinished => self.leave_line(),
            Mark::Prompt { exit, cwd } => {
                if let Some((command, started)) = self.command.take() {
                    let outcome = Outcome { exit, duration: started.elapsed() };
                    self.updates.push(Update::Ran(Ran { command, cwd: self.cwd.clone(), outcome }));
                }
                self.cwd = cwd;
                if self.shell == Shell::Zsh && self.target_screen().cursor_col() > 0 {
                    // zsh does this itself, but the integration turns it off
                    // for the sake of blocks. The prompt would otherwise
                    // cover output that doesn't end with a newline.
                    self.target_screen().write(b"\x1b[0;7m%\x1b[0m\r\n");
                }
                if !self.wants_standard {
                    self.switch()?;
                }
            }
            Mark::Ready { continuation: false } => {
                self.ready = true;
                self.entered = None;
                if self.shell == Shell::Bash {
                    // bash says this at the end of its prompt.
                    let screen = self.target_screen();
                    self.line_start = Some((screen.cursor(), screen.dropped()));
                }
                self.updates.push(Update::Ready);
                if let Some(command) = self.queued.take() {
                    self.send(format!("{command}\r"));
                }
            }
            Mark::Ready { continuation: true } => {}
            Mark::Line { line, asked } => {
                if self.entered.is_none_or(|entered| entered.elapsed() > ENTER_PAUSE) {
                    self.entered = None;
                    self.line = line;
                }
                self.updates.push(if asked { Update::LineAsked } else { Update::Line });
            }
            // The integration took these from the shell. It gets them back.
            Mark::Buffer(keys) => self.send(keys.into_bytes()),
            Mark::Environment(values) => self.updates.push(Update::Environment(values)),
            Mark::Names(names) => self.updates.push(Update::Names(names)),
        }
        Ok(())
    }

    /// The shell took the line.
    fn leave_line(&mut self) {
        self.ready = false;
        self.line = None;
        self.line_start = None;
        self.entered = None;
    }

    /// Shows a line the shell refused to run, with the error it printed.
    fn reject(&mut self, command: String, exit: i32) -> Result<()> {
        let output = match std::mem::replace(&mut self.target, Target::Prompt) {
            Target::Accepted(screen) => screen.all_text()?,
            // bash doesn't say when it accepted the line, so skip the echo.
            _ => {
                let text = self.prompt.all_text()?;
                text.split_once('\n').map(|(_, rest)| rest.to_owned()).unwrap_or_default()
            }
        };
        let output = output.trim();
        if command.trim().is_empty() || output.is_empty() {
            return Ok(());
        }
        self.start_block(command)?;
        self.target_screen().write(output.replace('\n', "\r\n").as_bytes());
        self.finish_block(if exit == 0 { 1 } else { exit });
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(pty) = &mut self.pty {
            let _ = pty.killer.kill();
        }
    }
}

fn pty_size(size: Size) -> PtySize {
    let pixels = |cells: u16, cell: u32| (u32::from(cells) * cell).min(u32::from(u16::MAX)) as u16;
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: pixels(size.cols, size.cell_width),
        pixel_height: pixels(size.rows, size.cell_height),
    }
}

/// Works out what raw key presses would have typed.
fn typed_text(keys: &str) -> String {
    let mut out = String::new();
    let mut chars = keys.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' | '\n' => out.push('\n'),
            '\x7f' | '\x08' => {
                out.pop();
            }
            // Arrows and other escape sequences have nothing to act on.
            '\x1b' => {
                if chars.next_if(|next| matches!(next, '[' | 'O')).is_some() {
                    while chars.next().is_some_and(|next| !matches!(next, '@'..='~')) {}
                }
            }
            '\x03' | '\x15' => out.clear(),
            _ if ch.is_control() => {}
            _ => out.push(ch),
        }
    }
    out
}

/// Writes a command as one line that `eval`s to the original.
fn ansi_c_quote(command: &str) -> String {
    let mut out = String::from("eval $'");
    for ch in command.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            _ => out.push(ch),
        }
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::tests::colors;

    const SIZE: Size = Size { cols: 80, rows: 24, cell_width: 10, cell_height: 20 };

    /// Runs a real shell with a home directory of its own.
    struct Harness {
        session: Session,
        output: Output,
        updates: Vec<Update>,
        home: tempfile::TempDir,
    }

    impl Harness {
        fn start(shell: &str, rc: &str) -> Self {
            let mut harness = Self::launch(tempfile::tempdir().unwrap(), shell, rc);
            harness.wait("the first prompt", |h| h.session.ready);
            harness
        }

        fn launch(home: tempfile::TempDir, shell: &str, rc: &str) -> Self {
            Self::open(home, shell, rc, false)
        }

        /// A session without blocks, at its first prompt.
        fn standard(shell: &str, rc: &str) -> Self {
            let rc = format!("PS1='$ '\n{rc}");
            let mut harness = Self::open(tempfile::tempdir().unwrap(), shell, &rc, true);
            harness.wait("the first prompt", |h| h.session.ready);
            harness
        }

        /// What is on the last block's screen.
        fn text(&mut self) -> String {
            self.session.blocks.last_mut().unwrap().screen.all_text().unwrap()
        }

        /// Types a command in a standard session.
        fn enter(&mut self, command: &str) -> Ran {
            self.updates.clear();
            self.session.text(&format!("{command}\r"));
            self.wait(command, |h| h.session.ready && h.updates.iter().any(|u| matches!(u, Update::Ran(_))));
            let ran = self.updates.iter().find_map(|update| match update {
                Update::Ran(ran) => Some(ran.clone()),
                _ => None,
            });
            ran.unwrap()
        }

        fn start_in(cwd: &Path, shell: &str) -> Self {
            Self::open_in(cwd, tempfile::tempdir().unwrap(), shell, "", false)
        }

        fn open(home: tempfile::TempDir, shell: &str, rc: &str, standard: bool) -> Self {
            let cwd = home.path().to_owned();
            Self::open_in(&cwd, home, shell, rc, standard)
        }

        fn open_in(cwd: &Path, home: tempfile::TempDir, shell: &str, rc: &str, standard: bool) -> Self {
            std::fs::write(home.path().join(".zshrc"), rc).unwrap();
            std::fs::write(home.path().join(".bash_profile"), rc).unwrap();
            let options = Options {
                shell: shell.into(),
                cwd: cwd.into(),
                size: SIZE,
                colors: colors(),
                scrollback_lines: 10_000,
                max_blocks: 100,
                environment: HashMap::from([
                    ("HOME".to_owned(), home.path().to_string_lossy().into_owned()),
                    // Keeps macOS from writing session files into the home.
                    ("SHELL_SESSIONS_DISABLE".to_owned(), "1".to_owned()),
                    // macOS bash advertises zsh at every start.
                    ("BASH_SILENCE_DEPRECATION_WARNING".to_owned(), "1".to_owned()),
                ]),
                standard,
            };
            let (session, output) = Session::spawn(options).unwrap();
            Self { session, output, updates: Vec::new(), home }
        }

        fn wait(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !done(self) {
                let left = deadline.saturating_duration_since(Instant::now());
                match self.output.next_timeout(left) {
                    Ok(bytes) => self.session.feed(&bytes).unwrap(),
                    Err(error) => panic!(
                        "gave up waiting for {what}: {error}; prompt screen: {:?}",
                        self.session.prompt.all_text()
                    ),
                }
                self.updates.extend(self.session.take_updates());
            }
        }

        fn run(&mut self, command: &str) -> (String, i32) {
            self.updates.clear();
            self.session.submit(command);
            self.wait(command, |h| {
                h.session.ready && h.updates.iter().any(|u| matches!(u, Update::Finished(_)))
            });
            let Some(block) = self.session.blocks.last_mut() else { return (String::new(), 0) };
            assert_eq!(block.command, command);
            (block.screen.all_text().unwrap(), block.outcome.unwrap().exit)
        }
    }

    fn runs_commands(shell: &str) {
        let mut h = Harness::start(shell, "alias hi='echo from alias'\n");
        assert!(h.session.blocks.is_empty(), "a silent startup leaves no block");
        assert_eq!(h.run("echo one; echo two"), ("one\ntwo".into(), 0));
        assert_eq!(h.run("(exit 7)"), (String::new(), 7));
        assert_eq!(h.run("(echo a) && (echo b)"), ("a\nb".into(), 0));
        assert_eq!(h.run("f() { echo in; }; f | cat"), ("in".into(), 0));
        assert_eq!(h.run("hi"), ("from alias".into(), 0));
        assert_eq!(h.run("printf 'no newline'"), ("no newline".into(), 0));
        assert_eq!(h.run("echo a\necho b"), ("a\nb".into(), 0));
        assert_eq!(h.run("echo \"it's\n\ttab\"").0, "it's\n        tab");
        assert_eq!(h.run("mkdir 'a;b %'; cd 'a;b %'").1, 0);
        assert!(h.session.cwd().ends_with("a;b %"), "{:?}", h.session.cwd());
        let (text, exit) = h.run("nosuchcommand_rain");
        assert!(text.contains("not found") && exit == 127, "{text} {exit}");
        // Marks authenticate with a token that programs must not see.
        assert_eq!(h.run("env | grep -c RAIN").0, "0");
        assert_eq!(h.run("echo $TERM").0, "xterm-ghostty");
    }

    fn reports_syntax_errors(shell: &str) {
        let mut h = Harness::start(shell, "");
        let (text, exit) = h.run("echo )");
        assert!(text.contains("error near"), "{text}");
        assert_ne!(exit, 0);
        assert_eq!(h.run("echo fine"), ("fine".into(), 0));
    }

    fn hands_back_incomplete_input(shell: &str) {
        let mut h = Harness::start(shell, "");
        h.session.submit("echo 'open");
        h.wait("the incomplete line", |h| h.updates.contains(&Update::Incomplete("echo 'open".into())));
        h.wait("a new prompt", |h| h.session.ready);
        assert_eq!(h.run("echo ok"), ("ok".into(), 0));
        assert_eq!(h.session.blocks.len(), 1);
    }

    #[test]
    fn zsh_runs_commands() {
        runs_commands("/bin/zsh");
    }

    #[test]
    fn bash_runs_commands() {
        runs_commands("/bin/bash");
    }

    #[test]
    fn zsh_reports_syntax_errors() {
        reports_syntax_errors("/bin/zsh");
    }

    #[test]
    fn bash_reports_syntax_errors() {
        reports_syntax_errors("/bin/bash");
    }

    #[test]
    fn zsh_hands_back_incomplete_input() {
        hands_back_incomplete_input("/bin/zsh");
    }

    #[test]
    fn bash_hands_back_incomplete_input() {
        hands_back_incomplete_input("/bin/bash");
    }

    fn works_as_a_standard_terminal(shell: &str) {
        let mut h = Harness::standard(shell, "");
        assert!(!h.session.at_prompt(), "the shell's own prompt is used");
        let ran = h.enter("echo one");
        assert_eq!((ran.command.as_str(), ran.outcome.exit), ("echo one", 0));
        assert_eq!(h.text().trim_end(), "$ echo one\none\n$");
        assert_eq!(h.enter("(exit 3)").outcome.exit, 3);
        h.enter("mkdir sub; cd sub");
        assert!(h.session.cwd().ends_with("sub"));
        assert_eq!(h.session.blocks.len(), 1);
        assert_eq!(h.session.current_command(), None);

        h.enter("echo two");
        h.session.clear_blocks();
        h.session.text("echo three\r");
        h.wait("the cleared screen", |h| {
            h.updates.iter().any(|u| matches!(u, Update::Ran(r) if r.command == "echo three"))
        });
        let text = h.text();
        assert!(!text.contains("two") && text.contains("three"), "{text}");
    }

    #[test]
    fn zsh_works_as_a_standard_terminal() {
        works_as_a_standard_terminal("/bin/zsh");
    }

    #[test]
    fn bash_works_as_a_standard_terminal() {
        works_as_a_standard_terminal("/bin/bash");
    }

    #[test]
    fn a_standard_prompt_does_not_cover_output() {
        let mut h = Harness::standard("/bin/zsh", "");
        h.enter("printf partial");
        assert_eq!(h.text().trim_end(), "$ printf partial\npartial%\n$");
    }

    #[test]
    fn a_standard_shell_gets_what_was_typed_ahead() {
        let mut h = Harness::standard("/bin/zsh", "");
        h.session.text("sleep 0.4\r");
        h.wait("the command to start", |h| h.session.current_command() == Some("sleep 0.4"));
        h.session.text("echo ahead\r");
        h.wait("what was typed", |h| {
            h.updates.iter().any(|u| matches!(u, Update::Ran(ran) if ran.command == "echo ahead"))
        });
        assert!(h.text().contains("$ echo ahead\nahead"), "{}", h.text());
    }

    /// Waits until the shell's line is `text`, with the cursor at `cursor`.
    fn expect_line(h: &mut Harness, text: &str, cursor: usize) {
        h.wait(&format!("the line {text:?} {cursor}"), |h| {
            h.session.line().is_some_and(|line| (line.text.as_str(), line.cursor) == (text, cursor))
        });
    }

    fn knows_and_changes_the_line(shell: &str) {
        let mut h = Harness::standard(shell, "");
        expect_line(&mut h, "", 0);
        h.session.text("echo é ");
        expect_line(&mut h, "echo é ", 8);
        h.session.edit_line("echo é one; two%", "echo é one; two%".len());
        h.session.text("!");
        expect_line(&mut h, "echo é one; two%!", "echo é one; two%!".len());
        h.session.text("\x1b[D\x1b[D");
        expect_line(&mut h, "echo é one; two%!", "echo é one; two".len());
        h.session.edit_line("echo 'a b' tail", 10);
        h.session.text("c");
        expect_line(&mut h, "echo 'a b'c tail", 11);
        // Longer than the terminal is wide.
        let long = format!("echo {}", "word ".repeat(30));
        h.session.edit_line(&long, long.len());
        h.session.text("x");
        expect_line(&mut h, &format!("{long}x"), long.len() + 1);

        h.updates.clear();
        h.session.text("\r");
        assert_eq!(h.session.line(), None, "the shell has it now");
        h.wait("the command", |h| h.session.ready && h.updates.iter().any(|u| matches!(u, Update::Ran(_))));
        expect_line(&mut h, "", 0);
    }

    #[test]
    fn zsh_knows_and_changes_the_line() {
        knows_and_changes_the_line("/bin/zsh");
    }

    #[test]
    fn bash_knows_and_changes_the_line() {
        knows_and_changes_the_line("/bin/bash");
    }

    #[test]
    fn zsh_lines_are_exact() {
        let mut h = Harness::standard("/bin/zsh", "bindkey -v\n");
        // A question is answered after every key before it.
        h.session.text("abc");
        expect_line(&mut h, "abc", 3);
        h.session.text("def");
        assert!(h.session.ask_line());
        h.wait("the answer", |h| h.updates.contains(&Update::LineAsked));
        assert_eq!(h.session.line().unwrap().text, "abcdef");

        // An edit made for another line does nothing.
        h.session.line = Some(Line { text: "abc".into(), cursor: 3, suggested: false });
        h.session.edit_line("abc wrong", 9);
        h.session.text("!");
        expect_line(&mut h, "abcdef!", 7);

        let lines = "for x in 1\ndo\techo $x; done";
        h.session.edit_line(lines, lines.len());
        h.updates.clear();
        assert!(h.session.ask_line());
        h.wait("the answer", |h| h.updates.contains(&Update::LineAsked));
        assert_eq!(h.session.line().unwrap().text, lines);
        let ran = h.enter("");
        assert_eq!(ran.command, lines);
        assert!(h.text().contains("\n1\n"), "{}", h.text());
    }

    /// The shortcuts Mac apps have, wherever the cursor is in the line.
    fn edits_the_line_like_a_mac_app(shell: &str, rc: &str) {
        use LineEdit::*;
        let mut h = Harness::standard(shell, rc);
        let mut check = |edits: &[LineEdit], text: &str, cursor: usize| {
            h.session.text("one two three");
            expect_line(&mut h, "one two three", 13);
            for edit in edits {
                h.session.line_edit(*edit);
            }
            expect_line(&mut h, text, cursor);
            h.session.line_edit(DeleteLine);
            expect_line(&mut h, "", 0);
        };
        check(&[GoToStart], "one two three", 0);
        check(&[GoToStart, GoToEnd], "one two three", 13);
        check(&[WordLeft], "one two three", 8);
        check(&[WordLeft, WordLeft], "one two three", 4);
        check(&[WordLeft, DeleteToEnd], "one two ", 8);
        check(&[GoToStart, DeleteWordRight, DeleteWordRight], " three", 0);
        // Shells differ in where the cursor is after this.
        h.session.text("one two three");
        expect_line(&mut h, "one two three", 13);
        h.session.line_edit(DeleteLine);
        expect_line(&mut h, "", 0);
        h.session.line_edit(Undo);
        h.wait("the line again", |h| h.session.line().is_some_and(|line| line.text == "one two three"));
        h.session.line_edit(GoToStart);
        h.session.line_edit(WordRight);
        h.wait("the next word", |h| h.session.line().is_some_and(|line| (3..=4).contains(&line.cursor)));
    }

    #[test]
    fn zsh_edits_the_line_like_a_mac_app() {
        edits_the_line_like_a_mac_app("/bin/zsh", "");
    }

    #[test]
    fn zsh_does_so_in_vi_mode_too() {
        edits_the_line_like_a_mac_app("/bin/zsh", "bindkey -v\n");
    }

    #[test]
    fn bash_edits_the_line_like_a_mac_app() {
        edits_the_line_like_a_mac_app("/bin/bash", "");
    }

    #[test]
    fn other_plugins_can_suggest_instead() {
        let rc = "ghost() { POSTDISPLAY=more }\nzle -N zle-line-init ghost\n";
        let mut h = Harness::standard("/bin/zsh", rc);
        h.session.text("x");
        h.wait("the line", |h| h.session.line().is_some_and(|line| line.text == "x" && line.suggested));
    }

    fn switches_both_ways(shell: &str) {
        let mut h = Harness::start(shell, "PS1='$ '\n");
        assert_eq!(h.run("echo block"), ("block".into(), 0));

        h.session.set_standard(true).unwrap();
        assert!(h.session.is_standard());
        assert_eq!(h.session.shown().len(), 1);
        h.enter("echo plain");
        assert_eq!(h.text().trim_end(), "$ echo plain\nplain\n$");

        h.session.set_standard(false).unwrap();
        assert!(h.session.at_prompt());
        assert_eq!(h.session.shown().len(), 2, "both stay readable");
        assert_eq!(h.run("echo again"), ("again".into(), 0));
        assert_eq!(h.session.blocks.len(), 3);
    }

    #[test]
    fn zsh_switches_both_ways() {
        switches_both_ways("/bin/zsh");
    }

    #[test]
    fn bash_switches_both_ways() {
        switches_both_ways("/bin/bash");
    }

    #[test]
    fn switching_waits_for_a_running_command() {
        let mut h = Harness::start("/bin/zsh", "PS1='$ '\n");
        h.session.submit("sleep 0.3; echo done");
        h.wait("the command to start", |h| h.session.running().is_some());
        h.session.set_standard(true).unwrap();
        assert!(!h.session.is_standard());
        h.wait("the next prompt", |h| h.session.ready);
        assert!(h.session.is_standard());
        assert_eq!(h.session.blocks[0].screen.all_text().unwrap(), "done");
        assert_eq!(h.text().trim_end(), "$");

        // And back, while the shell is busy.
        h.session.text("sleep 0.3\r");
        h.wait("the command to start", |h| h.session.current_command().is_some());
        h.session.set_standard(false).unwrap();
        assert!(h.session.is_standard());
        h.wait("the next prompt", |h| h.session.ready);
        assert!(h.session.at_prompt());
    }

    #[test]
    fn switching_while_the_shell_starts() {
        let home = tempfile::tempdir().unwrap();
        let mut h = Harness::launch(home, "/bin/zsh", "PS1='$ '\nsleep 0.3\n");
        h.session.set_standard(true).unwrap();
        h.wait("the prompt", |h| h.session.ready);
        assert_eq!((h.text().trim_end(), h.session.blocks.len()), ("$", 1));
    }

    #[test]
    fn zsh_works_with_vi_mode_and_hooks_of_its_own() {
        let mut h = Harness::start(
            "/bin/zsh",
            "bindkey -v\nprecmd() { true }\npreexec() { true }\nPROMPT='%F{red}x%f '\n",
        );
        assert_eq!(h.run("echo one"), ("one".into(), 0));
        assert_eq!(h.run("false"), (String::new(), 1));
    }

    #[test]
    fn zsh_works_with_awkward_startup_files() {
        let rc = "precmd_functions=() preexec_functions=()\n\
            alias builtin=false typeset=false export=false print=false local=false\n\
            setopt ksh_arrays sh_word_split no_unset prompt_sp warn_create_global\nreturn 1\n";
        let mut h = Harness::start("/bin/zsh", rc);
        assert_eq!(h.run("printf 'no newline'"), ("no newline".into(), 0));
        assert_eq!(h.run("(exit 4)"), (String::new(), 4));
        assert_eq!(h.run("[[ -o ksh_arrays && -o sh_word_split ]] && echo kept").0, "kept");
        assert_eq!(h.run("env | grep -c RAIN").0, "0");
        assert_eq!(h.run("functions | grep -c _rain_start").0, "0");
        h.session.set_standard(true).unwrap();
        h.session.text("echo typed");
        h.wait("the line", |h| h.session.line().is_some_and(|line| line.text == "echo typed"));
    }

    #[test]
    fn a_zdotdir_of_the_users_own_is_followed() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("zsh")).unwrap();
        std::fs::write(home.path().join(".zshenv"), "ZDOTDIR=$HOME/zsh\n").unwrap();
        std::fs::write(home.path().join("zsh/.zshrc"), "alias where='echo mine'\n").unwrap();
        let mut h = Harness::launch(home, "/bin/zsh", "alias where='echo wrong'\n");
        h.wait("the first prompt", |h| h.session.ready);
        assert_eq!(h.run("where").0, "mine");
        assert_eq!(h.run("echo ${ZDOTDIR#$HOME}").0, "/zsh");
    }

    #[test]
    fn startup_output_is_kept() {
        let h = Harness::start("/bin/zsh", "echo welcome\n");
        assert_eq!(h.session.blocks.len(), 1);
        assert!(h.session.blocks[0].is_startup());
        assert_eq!(h.session.blocks[0].screen.all_text().unwrap(), "welcome");
    }

    #[test]
    fn names_and_environment_reach_completion() {
        let h = Harness::start("/bin/zsh", "alias gs='git status'\nmkcd() { mkdir $1 }\n");
        let names = h.updates.iter().find_map(|update| match update {
            Update::Names(names) => Some(names),
            _ => None,
        });
        let names = names.expect("names are sent before the first prompt");
        assert!(names.aliases.contains(&("gs".into(), "git status".into())));
        assert!(names.functions.contains(&"mkcd".into()));
        assert!(!names.functions.iter().any(|name| name.starts_with('_')));
        assert!(names.builtins.contains(&"cd".into()));
        let has_path = h.updates.iter().any(|update| match update {
            Update::Environment(values) => values.iter().any(|(k, v)| k == "PATH" && v.contains("/bin")),
            _ => false,
        });
        assert!(has_path);
        drop(h.home);
    }

    #[test]
    fn typing_ahead_comes_back_to_the_editor() {
        let mut h = Harness::start("/bin/zsh", "");
        h.session.submit("sleep 0.5");
        h.wait("the command to start", |h| h.session.running().is_some());
        h.session.text("git st");
        h.wait("the typed text", |h| h.updates.contains(&Update::Typed("git st".into())));
        assert_eq!(h.run("echo clean").0, "clean");

        // With Enter, lines run one after the other.
        h.session.submit("sleep 0.3");
        h.wait("the command to start", |h| h.session.running().is_some());
        h.session.text("echo first\recho second\rrest");
        h.wait("the rest", |h| h.updates.contains(&Update::Typed("rest".into())));
        let ran: Vec<_> = h.session.blocks.iter().rev().take(2).collect();
        assert_eq!(ran[1].command, "echo first");
        assert_eq!(ran[0].command, "echo second");
        assert_eq!(ran[0].screen.all_text().unwrap(), "second");
    }

    #[test]
    fn raw_keys_become_text() {
        assert_eq!(typed_text("lx\x7fs\x1b[A\x1bOB -l\r"), "ls -l\n");
        assert_eq!(typed_text("junk\x15ok\t"), "ok");
    }

    #[test]
    fn commands_can_be_entered_while_the_shell_starts() {
        let home = tempfile::tempdir().unwrap();
        let mut h = Harness::launch(home, "/bin/zsh", "sleep 0.4\n");
        assert!(h.session.is_starting() && h.session.at_prompt());
        h.session.submit("echo early");
        h.wait("the command", |h| h.updates.iter().any(|u| matches!(u, Update::Finished(BlockId(1)))));
        assert_eq!(h.session.blocks.len(), 1);
        assert_eq!(h.session.blocks[0].screen.all_text().unwrap(), "early");
    }

    #[test]
    fn startup_files_can_ask_questions() {
        let home = tempfile::tempdir().unwrap();
        let mut h =
            Harness::launch(home, "/bin/zsh", "printf 'Update? '; read -r answer; echo \"$answer!\"\n");
        h.wait("the question", |h| h.session.blocks[0].screen.cursor_col() > 0);
        assert!(h.session.at_prompt(), "output may still be arriving");
        std::thread::sleep(QUESTION_PAUSE + Duration::from_millis(50));
        assert!(!h.session.at_prompt());
        h.session.text("yes\r");
        h.wait("the prompt", |h| h.session.ready);
        assert_eq!(h.session.blocks[0].screen.all_text().unwrap(), "Update? yes\nyes!");
    }

    /// Waits for something no output tells about.
    fn poll(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(5), "gave up waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn knows_when_closing_would_stop_something() {
        for standard in [false, true] {
            for shell in ["/bin/zsh", "/bin/bash"] {
                let home = tempfile::tempdir().unwrap();
                let mut h = Harness::open(home, shell, "", standard);
                h.wait("the first prompt", |h| h.session.ready);
                assert!(!h.session.is_busy(), "{shell} waits at its prompt");
                if standard {
                    h.session.text("cat\r")
                } else {
                    h.session.submit("cat")
                }
                h.wait("cat to start", |h| h.session.current_command().is_some());
                assert!(h.session.is_busy());
                std::thread::sleep(Duration::from_millis(100));
                h.session.text("\x04");
                h.wait("cat to end", |h| h.session.ready);
                assert!(!h.session.is_busy());
            }
        }
    }

    #[test]
    fn linked_directories_keep_their_name() {
        for shell in ["/bin/zsh", "/bin/bash"] {
            let dir = tempfile::tempdir().unwrap();
            let link = dir.path().join("link");
            std::os::unix::fs::symlink("/usr/bin", &link).unwrap();
            let mut h = Harness::start_in(&link, shell);
            h.wait("the first prompt", |h| h.session.ready);
            assert_eq!(h.session.cwd(), link, "{shell}");
        }
    }

    #[test]
    fn knows_what_runs_in_shells_without_integration() {
        let mut h = Harness::launch(tempfile::tempdir().unwrap(), "/bin/ksh", "");
        assert_eq!(h.session.shell(), Shell::Other);
        h.wait("the first prompt", |h| h.session.blocks[0].screen.cursor_col() > 0);
        poll("the shell to listen", || !h.session.is_busy());
        // With its path, because ksh has a `sleep` of its own.
        h.session.text("/bin/sleep 30\r");
        poll("sleep to start", || h.session.is_busy());
        h.session.text("\x03");
        poll("sleep to stop", || !h.session.is_busy());
    }

    #[test]
    fn programs_in_startup_files_count_as_running() {
        let mut h = Harness::launch(tempfile::tempdir().unwrap(), "/bin/zsh", "sleep 30\necho done\n");
        poll("sleep to start", || h.session.is_busy());
        h.session.text("\x03");
        h.wait("the first prompt", |h| h.session.ready);
        assert!(!h.session.is_busy());
    }

    #[test]
    fn notices_when_a_password_is_asked_for() {
        for standard in [false, true] {
            for shell in ["/bin/zsh", "/bin/bash"] {
                let home = tempfile::tempdir().unwrap();
                let mut h = Harness::open(home, shell, "", standard);
                h.wait("the first prompt", |h| h.session.ready);
                std::thread::sleep(Duration::from_millis(100));
                assert!(!h.session.wants_password(), "{shell} edits its own line");
                let command = "read -rs answer; cat";
                if standard {
                    h.session.text(&format!("{command}\r"))
                } else {
                    h.session.submit(command)
                }
                poll("the question", || h.session.wants_password());
                h.session.text("secret\r");
                poll("cat, which shows what is typed", || !h.session.wants_password());
                h.session.text("\x04");
            }
        }
    }

    #[test]
    fn programs_read_input_and_can_be_interrupted() {
        let mut h = Harness::start("/bin/zsh", "");
        h.session.submit("read -r line; echo \"got $line\"");
        h.wait("the command to start", |h| h.session.running().is_some());
        h.session.text("abc");
        let enter = KeyInput { key: "enter".into(), ..Default::default() };
        h.session.key(&enter).unwrap();
        h.wait("it to finish", |h| h.session.at_prompt());
        assert!(h.session.blocks[0].screen.all_text().unwrap().ends_with("got abc"));

        h.session.submit("sleep 30");
        h.wait("sleep to start", |h| h.session.running().is_some());
        // The mark arrives just before the shell forks.
        std::thread::sleep(Duration::from_millis(200));
        let interrupt = KeyInput { key: "c".into(), control: true, ..Default::default() };
        h.session.key(&interrupt).unwrap();
        h.wait("sleep to stop", |h| h.session.at_prompt());
        assert_eq!(h.session.blocks[1].outcome.unwrap().exit, 130);
    }

    #[test]
    fn clear_removes_every_block() {
        let mut h = Harness::start("/bin/zsh", "");
        h.run("echo x");
        h.run("clear");
        assert!(h.session.blocks.is_empty());
        assert!(h.updates.contains(&Update::Cleared));
    }

    #[test]
    fn output_cannot_forge_marks() {
        let mut h = Harness::start("/bin/zsh", "");
        let (text, _) = h.run("printf 'a\\e]6973;guess;P;0;/tmp\\ab'");
        assert_eq!(text, "ab");
        assert_eq!(h.session.blocks.len(), 1);
    }

    #[test]
    fn images_from_every_protocol_are_drawn() {
        let mut h = Harness::start("/bin/zsh", "");
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(30, 40, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(h.home.path().join("x.png"), png.into_inner()).unwrap();
        let data = "$(base64 < x.png | tr -d '\\n')";
        for command in [
            format!("printf '\\e_Ga=T,f=100,q=2;%s\\e\\\\\\n' \"{data}\""),
            format!("printf '\\e]1337;File=inline=1:%s\\a\\n' \"{data}\""),
            "printf '\\ePq\"1;1;30;40#1;2;100;0;0!30~-!30~-!30~-!30~-!30~-!30~-!30N\\e\\\\\\n'".into(),
        ] {
            h.run(&command);
            let block = h.session.blocks.last_mut().unwrap();
            let view = block.screen.view(0, 24).unwrap();
            assert_eq!(view.images.len(), 1, "{command}");
            assert_eq!((view.images[0].width, view.images[0].height), (30, 40), "{command}");
            let pixels = block.screen.pixels(&view.images[0]).unwrap();
            assert_eq!(pixels.bgra[..4], [0, 0, 255, 255], "{command}");
        }
    }

    #[test]
    fn old_pictures_make_room_for_new_ones() {
        let mut h = Harness::start("/bin/zsh", "");
        // 80 bytes of pixels each.
        let show = "printf '\\ePq\"1;1;5;4#1;2;100;0;0!5N\\e\\\\\\n'";
        for command in [show, "echo text", show, show] {
            h.run(command);
        }
        let pictures = |h: &mut Harness| -> Vec<u64> {
            h.session.blocks.iter_mut().map(|block| block.screen.image_bytes()).collect()
        };
        let one = pictures(&mut h)[0];
        assert!(one > 0);
        assert_eq!(pictures(&mut h), [one, 0, one, one]);
        h.session.trim_images(one * 2);
        assert_eq!(pictures(&mut h), [0, 0, one, one]);
        h.session.trim_images(one - 1);
        assert_eq!(pictures(&mut h), [0, 0, 0, 0]);
        assert_eq!(h.session.blocks.len(), 4, "the blocks themselves stay");
    }

    #[test]
    fn old_lines_are_cut_off() {
        let mut h = Harness::start("/bin/zsh", "");
        h.session.set_limits(1000, 100).unwrap();
        let commands = |h: &Harness| -> Vec<String> {
            h.session.blocks.iter().map(|block| block.command.clone()).collect()
        };
        for command in ["seq 1 400", "seq 1 500", "seq 1 300"] {
            h.run(command);
        }
        // The last two don't have a thousand lines yet.
        assert_eq!(commands(&h), ["seq 1 400", "seq 1 500", "seq 1 300"]);
        h.run("seq 1 450");
        assert_eq!(commands(&h), ["seq 1 500", "seq 1 300", "seq 1 450"]);

        // One long output loses its beginning, and takes the place of the rest.
        let (text, _) = h.run("seq 1 20000");
        assert_eq!(commands(&h), ["seq 1 20000"]);
        let lines = text.lines().count();
        assert!((1000..2500).contains(&lines) && text.ends_with("\n20000"), "{lines}");
        assert_eq!(h.session.blocks[0].screen.dropped() + lines, 20000);

        h.run("echo x");
        h.session.set_limits(1000, 1).unwrap();
        assert_eq!(commands(&h), ["echo x"]);
    }

    #[test]
    fn a_line_is_known_after_old_ones_are_cut_off() {
        for shell in ["/bin/zsh", "/bin/bash"] {
            let mut h = Harness::standard(shell, "");
            h.enter("seq 1 5000");
            h.session.text("echo a");
            expect_line(&mut h, "echo a", 6);
            assert_eq!(h.session.blocks[0].screen.dropped(), 0);
            h.session.set_limits(100, 100).unwrap();
            assert!(h.session.blocks[0].screen.dropped() > 3000);
            h.session.text("b");
            expect_line(&mut h, "echo ab", 7);
        }
    }

    #[test]
    fn old_blocks_are_resized_when_shown() {
        let mut h = Harness::start("/bin/zsh", "");
        h.run("printf '%0.s-' {1..60}");
        h.run("echo x");
        h.session.resize(Size { cols: 30, ..SIZE }).unwrap();
        assert_eq!(h.session.block_mut(0).unwrap().screen.content_rows(false), 2);
        assert_eq!(h.run("tput cols").0, "30");
    }
}
