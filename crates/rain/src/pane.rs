//! One terminal: a shell session, its blocks and the command editor.

use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use gpui::{
    Action, AnyElement, App, Bounds, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable,
    KeyContext, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role,
    ScrollEvent, ScrollStrategy, SharedString, Subscription, Task, UniformListScrollHandle, Window, canvas,
    div, point, prelude::*, px, uniform_list,
};
use rain_suggest::{
    complete::{Candidate, Completions, Kind, Names, Query},
    lex,
    native::{self, Environment},
};
use rain_term::{
    keys::{KeyInput, MouseAction, MouseButton as Button, MouseInput},
    output::Output,
    screen::{Link, PlacedImage, Position, Request, SelectBy, Size},
    session::{BlockId, LineEdit, Options, Ran, Session, Update},
    shell,
};
use rain_theme::config::{InputMode, InputStyle, Tab};
use unicode_width::UnicodeWidthStr;

use crate::{
    actions::*,
    activity::Activity,
    blocks::{self, BlockAction, BlocksElement, BlocksLayout, Wrapped},
    context_menu::{Choice, ContextMenu, Entry, MenuEvent},
    editor::{Editor, Flow, Motion, next_word},
    find::Find,
    glass::{self, Glass},
    input::{InputElement, InputLayout},
    outside, secure,
    settings::{Settings, dim_color, faint_color, hover_color, hsla, selected_color},
    text_input, watermark,
    workspace::shortcut,
};

/// How long the menu waits for zsh before showing what Rain knows itself.
const NATIVE_WAIT: Duration = Duration::from_millis(160);
const BLINK: Duration = Duration::from_millis(530);
/// How long output is handled before keys and drawing get their turn, and how
/// much of it at once. That much takes a fraction of a millisecond.
const TURN: Duration = Duration::from_millis(2);
const PIECE: usize = 64 * 1024;
/// Commands slower than this say when they finish, if Rain isn't in front.
const WORTH_NOTIFYING: Duration = Duration::from_secs(10);
const MENU_ROW: f32 = 26.0;
const MENU_ROWS: usize = 9;
/// Around the menu, and between it and the line it belongs to.
const MENU_MARGIN: f32 = 18.0;
const INPUT_MARGIN: f32 = 8.0;
const INPUT_RADIUS: f32 = 13.0;
/// How long a pane says that something was copied.
const COPIED: Duration = Duration::from_millis(1200);

/// Stands for something running that Rain doesn't know the name of.
pub const UNNAMED: &str = "A program";

pub enum PaneEvent {
    Exited,
    TitleChanged,
    /// The mouse was pressed somewhere in the pane.
    Clicked,
    /// Files were dropped on it, so it should have the focus.
    Dropped,
    /// A program rang the bell.
    Bell,
}

/// What is selected in the output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Selection {
    Text(TextSelection),
    /// Every block with its command, or everything in an ordinary terminal.
    All,
}

/// Part of the text of a block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextSelection {
    pub block: BlockId,
    anchor: (Position, Position),
    head: (Position, Position),
}

impl TextSelection {
    pub fn range(&self) -> (Position, Position) {
        (self.anchor.0.min(self.head.0), self.anchor.1.max(self.head.1))
    }

    /// The same text after `rows` above it were dropped, if it wasn't among
    /// them.
    fn moved_up(self, rows: usize) -> Option<Self> {
        let (anchor, head) = (moved_up(self.anchor, rows)?, moved_up(self.head, rows)?);
        Some(Self { anchor, head, ..self })
    }
}

fn moved_up((from, to): (Position, Position), rows: usize) -> Option<(Position, Position)> {
    let up = |at: Position| Some(Position { row: at.row.checked_sub(rows)?, ..at });
    Some((up(from)?, up(to)?))
}

struct Menu {
    completions: Completions,
    selected: usize,
    list: UniformListScrollHandle,
}

#[derive(Clone, Copy, PartialEq)]
enum Asked {
    Tab,
    Menu,
}

struct HistoryWalk {
    /// What was typed before going into history.
    typed: String,
    entries: Vec<String>,
    index: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct GitStatus {
    branch: String,
    changes: usize,
    ahead: usize,
    behind: usize,
}

pub struct Pane {
    pub focus: FocusHandle,
    pub session: Session,
    pub editor: Editor,
    pub blocks: BlocksLayout,
    pub input_layout: InputLayout,
    pub selection: Option<Selection>,
    pub selected_block: Option<BlockId>,
    pub hovered_block: Option<BlockId>,
    /// The link under the pointer that a click would open.
    pub hovered_link: Option<(BlockId, Link)>,
    /// The one the mouse went down on.
    pressed_link: Option<(BlockId, Link)>,
    /// The link that was found at a cell, for that version of its screen.
    looked_up: Option<((BlockId, Position, u64), Option<Link>)>,
    /// Distance from the newest output, in pixels.
    pub scroll: Pixels,
    pub last_total: Pixels,
    /// How far up the wheel has moved since the view was at the end, and when
    /// it last did.
    pub strayed: Pixels,
    pub strayed_at: Instant,
    /// Something was typed since the pane was last empty.
    typed_here: bool,
    /// There is output that came after the view left the end.
    pub unseen: bool,
    /// Where the scroll bar is held, while it is being dragged.
    pub scroll_grip: Option<Pixels>,
    pub near_scrollbar: bool,
    /// Rows dropped from the top of each block, as of the last look.
    dropped: HashMap<BlockId, usize>,
    /// Where the lines of each command break.
    pub wrapped: HashMap<BlockId, Rc<Wrapped>>,
    /// Rows dropped since the last layout.
    pub dropped_rows: usize,
    pub reflowing: bool,
    pub blink: bool,
    /// The line at the shell's own prompt, in a standard session. The shell
    /// has the real one.
    line: Editor,
    /// What to do once the shell has said what is on its line.
    asked: Option<Asked>,
    /// Escape hid the suggestion for the line as it is.
    dismissed: bool,
    /// The rest of the command Rain suggests.
    ghost: String,
    menu: Option<Menu>,
    walk: Option<HistoryWalk>,
    selecting: Option<SelectBy>,
    dragging: bool,
    /// Where a drag began: the block, the text under it and the point.
    drag_from: Option<(BlockId, (Position, Position), Point<Pixels>)>,
    /// All of the pane, in the window.
    pub bounds: Bounds<Pixels>,
    /// Another pane next to this one has the focus.
    pub dimmed: bool,
    /// There are other panes in the tab.
    pub split: bool,
    pub find: Option<Find>,
    pub find_glass: Option<Glass>,
    menu_glass: Option<Glass>,
    /// What a right-click opened.
    context_menu: Option<(Entity<ContextMenu>, Subscription)>,
    /// Set while the pane says that something was copied.
    copied: Option<Task<()>>,
    input_glass: Option<Glass>,
    mouse_down_in_program: bool,
    scroll_remainder: f32,
    names: Arc<Names>,
    environment: HashMap<String, String>,
    git: Option<GitStatus>,
    /// The last command that ran here, for predicting the next.
    previous: Option<String>,
    program_title: Option<String>,
    /// A program asks for a password.
    pub password: bool,
    textures: HashMap<(BlockId, (u32, u64)), Arc<gpui::RenderImage>>,
    complete_task: Option<Task<()>>,
    ghost_task: Option<Task<()>>,
    git_task: Option<Task<()>>,
    blink_reset: Instant,
    pub opened: Instant,
    animation: Option<Task<()>>,
    /// Held while a command runs.
    activity: Option<Activity>,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<PaneEvent> for Pane {}

impl Focusable for Pane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

text_input!(Pane);

impl Pane {
    /// Starts the user's shell. Separate from `new` because it can fail.
    pub fn start_shell(cwd: PathBuf, cx: &App) -> Result<(Session, Output)> {
        let settings = cx.global::<Settings>();
        let config = &settings.config;
        let options = Options {
            shell: config.terminal.shell.clone().unwrap_or_else(shell::default_shell),
            cwd,
            // The first frame replaces this with the real size.
            size: Size {
                cols: config.window.columns,
                rows: config.window.rows,
                cell_width: 8,
                cell_height: 16,
            },
            colors: settings.terminal_colors(),
            scrollback_lines: config.terminal.scrollback_lines,
            max_blocks: config.terminal.max_blocks,
            environment: config.env.clone().into_iter().collect(),
            standard: config.input.mode == InputMode::Standard,
        };
        Session::spawn(options)
    }

    pub fn new(session: Session, output: Output, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let read = cx.spawn(async move |this, cx| {
            while let Some(mut bytes) = output.next().await {
                let mut done = 0;
                while done < bytes.len() {
                    let updated = this.update(cx, |pane, cx| {
                        let started = Instant::now();
                        // Leave time for keys and drawing while output pours in.
                        while started.elapsed() < TURN {
                            if done == bytes.len() {
                                let Some(more) = output.ready() else { break };
                                (bytes, done) = (more, 0);
                            }
                            let piece = &bytes[done..bytes.len().min(done + PIECE)];
                            done += piece.len();
                            if let Err(error) = pane.session.feed(piece) {
                                log::error!("could not handle output: {error:#}");
                            }
                        }
                        pane.after_output(cx);
                    });
                    if updated.is_err() {
                        return;
                    }
                    let_others_run().await;
                }
            }
            let _ = this.update(cx, |_, cx| cx.emit(PaneEvent::Exited));
        });
        let blink = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK).await;
                let alive = this.update(cx, |pane, cx| {
                    pane.blink = !pane.blink;
                    // Reading old output unpacks it again.
                    if pane.scroll <= px(0.0) {
                        pane.session.pack(TURN);
                    }
                    // In the background, only a running command has something new
                    // to show: how long it has taken.
                    if cx.active_window().is_some() || pane.is_running() {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
        });

        cx.observe_window_activation(window, |pane, window, cx| {
            pane.session.focus(window.is_window_active());
            if window.is_window_active() {
                pane.refresh_git(cx);
            }
            cx.notify();
        })
        .detach();
        cx.observe_global::<Settings>(|pane, cx| {
            let settings = cx.global::<Settings>();
            let (colors, alt) = (settings.terminal_colors(), settings.config.terminal.option_as_alt);
            let standard = settings.config.input.mode == InputMode::Standard;
            if let Err(error) = pane.session.set_standard(standard) {
                log::error!("could not switch how commands are typed: {error:#}");
            }
            let terminal = &cx.global::<Settings>().config.terminal;
            if let Err(error) = pane.session.set_limits(terminal.scrollback_lines, terminal.max_blocks) {
                log::error!("could not change how much is kept: {error:#}");
            }
            pane.follow_dropped_rows();
            pane.mode_changed(cx);
            pane.session.set_option_as_alt(alt);
            if let Err(error) = pane.session.set_colors(colors) {
                log::error!("could not change colours: {error:#}");
            }
            cx.notify();
        })
        .detach();

        let mut pane = Self {
            focus: cx.focus_handle(),
            session,
            editor: Editor::default(),
            blocks: BlocksLayout::default(),
            input_layout: InputLayout::default(),
            selection: None,
            selected_block: None,
            hovered_block: None,
            hovered_link: None,
            pressed_link: None,
            looked_up: None,
            scroll: px(0.0),
            last_total: px(0.0),
            strayed: px(0.0),
            strayed_at: Instant::now(),
            typed_here: false,
            unseen: false,
            scroll_grip: None,
            near_scrollbar: false,
            dropped: HashMap::new(),
            wrapped: HashMap::new(),
            dropped_rows: 0,
            reflowing: false,
            blink: true,
            line: Editor::default(),
            asked: None,
            dismissed: false,
            ghost: String::new(),
            menu: None,
            walk: None,
            selecting: None,
            dragging: false,
            drag_from: None,
            bounds: Bounds::default(),
            dimmed: false,
            split: false,
            find: None,
            find_glass: None,
            menu_glass: None,
            context_menu: None,
            copied: None,
            input_glass: None,
            mouse_down_in_program: false,
            scroll_remainder: 0.0,
            names: Arc::default(),
            environment: HashMap::new(),
            git: None,
            previous: None,
            program_title: None,
            password: false,
            textures: HashMap::new(),
            complete_task: None,
            ghost_task: None,
            git_task: None,
            blink_reset: Instant::now(),
            opened: Instant::now(),
            animation: None,
            activity: None,
            _tasks: vec![read, blink],
        };
        pane.session.set_option_as_alt(cx.global::<Settings>().config.terminal.option_as_alt);
        pane
    }

    // ---- State the elements read ----

    pub fn is_fullscreen(&self) -> bool {
        self.session.running().is_some_and(|block| block.screen.is_alternate())
    }

    pub fn shows_editor(&self) -> bool {
        self.session.at_prompt()
    }

    /// What is typed, followed by the suggestion.
    pub fn shown_text(&self) -> String {
        if self.ghost.is_empty() || !self.editor.at_end() {
            return self.editor.text().to_owned();
        }
        format!("{}{}", self.editor.text(), self.ghost)
    }

    pub fn cursor_visible(&self, cx: &App) -> bool {
        // Solid while typing.
        !cx.global::<Settings>().config.terminal.cursor_blink
            || self.blink
            || self.blink_reset.elapsed() < BLINK
    }

    pub fn last_failed(&self) -> bool {
        self.session.blocks().last().and_then(|block| block.outcome).is_some_and(|outcome| outcome.exit != 0)
    }

    pub fn is_command(&self, word: &str) -> bool {
        // Until the first PATH scan is done, nothing can be called unknown.
        self.names.programs.is_empty() || self.names.is_command(word, self.session.cwd())
    }

    pub fn short_path(&self, path: &Path) -> String {
        match std::env::var_os("HOME").and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
            Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
            Some(rest) => format!("~/{}", rest.display()),
            None => path.display().to_string(),
        }
    }

    /// What is going on here: the command that runs, or else the directory.
    pub fn title(&self) -> String {
        self.running_title().unwrap_or_else(|| {
            let path = self.short_path(self.session.cwd());
            path.rsplit('/').find(|part| !part.is_empty()).unwrap_or("/").to_owned()
        })
    }

    /// The same with the whole path, for where there is room.
    pub fn long_title(&self) -> String {
        self.running_title().unwrap_or_else(|| self.short_path(self.session.cwd()))
    }

    fn running_title(&self) -> Option<String> {
        let command = self.session.current_command()?;
        let title = self.program_title.as_ref().filter(|title| !title.trim().is_empty());
        Some(title.cloned().unwrap_or_else(|| command.lines().next().unwrap_or_default().to_owned()))
    }

    pub fn is_running(&self) -> bool {
        self.session.current_command().is_some()
    }

    /// Call for every frame. Programs often turn the echo off without a word.
    pub fn look_for_password(&mut self, cx: &mut Context<Self>) {
        let password = self.session.wants_password();
        if std::mem::replace(&mut self.password, password) != password {
            cx.defer(secure::check);
        }
    }

    /// What would stop if the pane closed.
    pub fn busy_with(&self) -> Option<String> {
        if !self.session.is_busy() {
            return None;
        }
        // Without integration there is only the title, if the shell sets one.
        let command = self.session.current_command().or(self.program_title.as_deref());
        let line = command.and_then(|command| command.trim().lines().next());
        Some(line.unwrap_or(UNNAMED).to_owned())
    }

    /// What the GPU gets to draw an image. Nothing while it is still being sent.
    pub fn texture(&mut self, block: BlockId, image: &PlacedImage) -> Option<Arc<gpui::RenderImage>> {
        let key = (block, image.key);
        if let Some(texture) = self.textures.get(&key) {
            return Some(texture.clone());
        }
        let texture = blocks::render_image(self.session.find_mut(block)?.screen.pixels(image)?)?;
        self.textures.insert(key, texture.clone());
        Some(texture)
    }

    /// Redraws when the next frame of an animated image is due.
    pub fn schedule_animation(&mut self, cx: &mut Context<Self>) {
        self.animation = self.blocks.next_frame.map(|due| {
            let wait = Duration::from_millis(due).saturating_sub(self.opened.elapsed());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait.max(Duration::from_millis(10))).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
    }

    /// Frees images that are no longer on screen. Call after a layout.
    pub fn drop_textures(&mut self, window: &mut Window) {
        let shown: Vec<_> = self
            .blocks
            .placed
            .iter()
            .flat_map(|placed| placed.view.images.iter().map(|image| (placed.id, image.key)))
            .collect();
        self.textures.retain(|key, texture| {
            let keep = shown.contains(key);
            if !keep {
                let _ = window.drop_image(texture.clone());
            }
            keep
        });
    }

    // ---- Output ----

    fn after_output(&mut self, cx: &mut Context<Self>) {
        for update in self.session.take_updates() {
            match update {
                Update::Ready => {
                    self.refresh_git(cx);
                    self.refresh_ghost(cx);
                    cx.emit(PaneEvent::TitleChanged);
                }
                Update::Started(_) => {
                    self.activity = Some(Activity::begin());
                    self.program_title = None;
                    self.forget_line();
                    cx.emit(PaneEvent::TitleChanged);
                }
                Update::Finished(id) => self.finished(id, cx),
                Update::Ran(ran) => self.ran(ran, cx),
                Update::Line => self.line_changed(cx),
                Update::LineAsked => {
                    self.line_changed(cx);
                    match self.asked.take() {
                        Some(asked) if self.can_suggest() => self.answer(asked, cx),
                        Some(Asked::Tab) => self.leave_tab_to_shell(),
                        _ => {}
                    }
                }
                Update::Cleared => {
                    self.scroll = px(0.0);
                    self.selection = None;
                    self.selected_block = None;
                }
                Update::Incomplete(text) => {
                    self.editor.set_text(&format!("{text}\n"));
                    self.ghost.clear();
                }
                Update::Typed(text) => {
                    self.editor.go(Motion::End, false);
                    self.editor.insert(&text);
                    self.refresh_ghost(cx);
                }
                Update::Environment(values) => self.set_environment(values, cx),
                Update::Names(names) => {
                    let current = Arc::make_mut(&mut self.names);
                    current.aliases = names.aliases.into_iter().collect();
                    current.functions = names.functions.into_iter().collect();
                    current.builtins = names.builtins.into_iter().collect();
                }
                Update::Request(request) => self.handle_request(request, cx),
            }
        }
        self.follow_dropped_rows();
        self.unseen |= self.away() > px(0.0);
        self.mode_changed(cx);
        self.output_changed(cx);
        let held = self.session.running_mut().is_some_and(|block| block.screen.is_held());
        if !held {
            cx.notify();
        }
    }

    /// Rows move up when old ones are dropped. Moves what points at them along.
    fn follow_dropped_rows(&mut self) {
        for block in self.session.blocks() {
            let (id, now) = (block.id, block.screen.dropped());
            let rows = now - self.dropped.get(&id).copied().unwrap_or(0);
            if rows == 0 {
                continue;
            }
            self.dropped.insert(id, now);
            self.dropped_rows += rows;
            if let Some(Selection::Text(text)) = self.selection
                && text.block == id
            {
                self.selection = text.moved_up(rows).map(Selection::Text);
            }
            if let Some((_, ends, at)) = self.drag_from.filter(|(block, ..)| *block == id) {
                self.drag_from = moved_up(ends, rows).map(|ends| (id, ends, at));
            }
        }
        let blocks = self.session.blocks();
        self.dropped.retain(|id, _| blocks.iter().any(|block| block.id == *id));
    }

    fn finished(&mut self, id: BlockId, cx: &mut Context<Self>) {
        self.activity = None;
        // Text from an input method is meant for the program that just ended.
        self.editor.reset();
        cx.global::<Settings>().native.invalidate();
        let Some(block) = self.session.blocks().iter().rev().find(|block| block.id == id) else { return };
        let Some(outcome) = block.outcome.filter(|_| !block.is_startup()) else { return };
        self.ran(Ran { command: block.command.clone(), cwd: block.cwd.clone(), outcome }, cx);
    }

    /// Remembers a command, and tells about one that took long.
    fn ran(&mut self, ran: Ran, cx: &mut Context<Self>) {
        self.activity = None;
        let Ran { command, cwd, outcome } = ran;
        cx.global::<Settings>().history.borrow_mut().record(&command, &cwd, outcome.exit);
        self.previous = Some(command.trim_end().to_owned());
        if outcome.duration > WORTH_NOTIFYING && cx.active_window().is_none() && is_bundled() {
            let how = if outcome.exit == 0 { "finished" } else { "failed" };
            cx.show_system_notification(gpui::SystemNotification {
                tag: "command".into(),
                title: command.lines().next().unwrap_or_default().to_owned().into(),
                body: format!("{how} after {}", blocks::format_duration(outcome.duration)).into(),
                actions: Vec::new(),
            });
        }
    }

    fn handle_request(&mut self, request: Request, cx: &mut Context<Self>) {
        match request {
            Request::Bell => cx.emit(PaneEvent::Bell),
            Request::Title(title) => {
                self.program_title = Some(title);
                cx.emit(PaneEvent::TitleChanged);
            }
            Request::CopyToClipboard(text) => outside::copy(text, cx),
            Request::Notify { title, body } => {
                if is_bundled() {
                    let title = if title.is_empty() { self.title() } else { title };
                    cx.show_system_notification(gpui::SystemNotification {
                        tag: "program".into(),
                        title: title.into(),
                        body: body.into(),
                        actions: Vec::new(),
                    });
                }
            }
        }
    }

    fn set_environment(&mut self, values: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.environment.extend(values);
        let get = |name: &str| self.environment.get(name).filter(|value| !value.is_empty()).cloned();
        let environment = Environment { path: get("PATH"), function_path: get("FPATH") };
        cx.global::<Settings>().native.set_environment(environment);
        if let Some(path) = get("PATH") {
            let scan = cx.background_executor().spawn(async move { Names::scan_path(&path) });
            cx.spawn(async move |this, cx| {
                let programs = scan.await;
                let _ = this.update(cx, |pane, cx| {
                    Arc::make_mut(&mut pane.names).programs = programs;
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Starts afresh if the pane has gone from blocks to one terminal or back.
    /// That can happen some time after the setting changed.
    fn mode_changed(&mut self, cx: &mut Context<Self>) {
        if self.blocks.standard == self.session.is_standard() {
            return;
        }
        self.blocks.standard = self.session.is_standard();
        self.scroll = px(0.0);
        self.selection = None;
        self.selected_block = None;
        self.hovered_block = None;
        self.forget_line();
        self.line_changed(cx);
        self.refresh_git(cx);
    }

    fn refresh_git(&mut self, cx: &mut Context<Self>) {
        // Only the input bar shows it.
        if self.session.is_standard() {
            return;
        }
        let cwd = self.session.cwd().to_owned();
        let status = cx.background_executor().spawn(async move { git_status(&cwd) });
        self.git_task = Some(cx.spawn(async move |this, cx| {
            let status = status.await;
            let _ = this.update(cx, |pane, cx| {
                if pane.git != status {
                    pane.git = status;
                    cx.notify();
                }
            });
        }));
    }

    // ---- Suggestions and completion ----

    /// The command being typed, in Rain's editor or at the shell's prompt.
    fn typing(&self) -> &Editor {
        if self.session.is_standard() { &self.line } else { &self.editor }
    }

    fn typing_mut(&mut self) -> &mut Editor {
        if self.session.is_standard() { &mut self.line } else { &mut self.editor }
    }

    fn can_suggest(&self) -> bool {
        self.session.at_prompt() || self.session.line().is_some()
    }

    /// What to show after the cursor at the shell's own prompt.
    pub fn line_ghost(&self) -> Option<&str> {
        let shows = self.session.line().is_some() && self.line.at_end() && self.editor.is_empty();
        Some(self.ghost.as_str()).filter(|ghost| shows && !ghost.is_empty())
    }

    /// Takes over what the shell says about its line.
    fn line_changed(&mut self, cx: &mut Context<Self>) {
        let Some(line) = self.session.line() else {
            if self.session.is_standard() {
                self.forget_line();
            }
            return;
        };
        let same_text = self.line.text() == line.text;
        if same_text && self.line.cursor() == line.cursor {
            // Drawn again, perhaps after a key that hid the suggestion.
            if self.ghost.is_empty() && self.ghost_task.is_none() {
                self.refresh_ghost(cx);
            }
            return;
        }
        self.line.reset();
        self.line.set_text(&line.text);
        self.line.move_to(line.cursor, false);
        self.dismissed = false;
        if same_text { self.moved(cx) } else { self.edited(cx) }
    }

    /// Forgets the shell's line, as when a command starts.
    fn forget_line(&mut self) {
        self.line.reset();
        self.asked = None;
        self.dismissed = false;
        self.close_menu();
        if self.session.is_standard() {
            self.ghost.clear();
            self.ghost_task = None;
        }
    }

    /// Replaces part of the command being typed.
    fn replace_typed(&mut self, range: Range<usize>, text: &str) {
        self.typing_mut().replace(range, text);
        self.send_line();
    }

    /// Puts what Rain changed on the shell's line.
    fn send_line(&mut self) {
        if self.session.is_standard() {
            self.session.edit_line(self.line.text(), self.line.cursor());
        }
    }

    /// Whether keys for suggestions and the menu mean something here.
    fn takes_suggestions(&self) -> bool {
        // While an input method is composing, every key is its business.
        self.session.at_prompt() || (self.session.line().is_some() && self.editor.marked().is_none())
    }

    /// Does something in Rain's own editor. Anywhere else, the key goes on to
    /// the shell or the program.
    fn in_editor(&mut self, cx: &mut Context<Self>, act: impl FnOnce(&mut Self, &mut Context<Self>)) {
        if self.session.at_prompt() { act(self, cx) } else { cx.propagate() }
    }

    /// Acts on the shell's line once it has every key typed so far.
    fn ask(&mut self, asked: Asked, cx: &mut Context<Self>) {
        if self.session.ask_line() {
            self.asked = Some(asked);
        } else {
            self.answer(asked, cx);
        }
    }

    fn answer(&mut self, asked: Asked, cx: &mut Context<Self>) {
        let accept = asked == Asked::Tab && cx.global::<Settings>().config.input.tab == Tab::Accept;
        if !(accept && self.accept_ghost(None, cx)) {
            self.complete(true, cx);
        }
    }

    /// Edits what is being typed: in Rain's editor, or with the keys that do
    /// the same at the shell's prompt and in programs.
    fn edit_anywhere(
        &mut self,
        edit: LineEdit,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        if self.session.at_prompt() {
            act(self, cx);
            return;
        }
        let words = matches!(edit, LineEdit::WordLeft | LineEdit::WordRight | LineEdit::DeleteWordRight);
        // A program with the whole screen, or one that knows modern keys, can
        // tell Option with an arrow from Escape and a letter.
        let native =
            self.session.running().is_some_and(|b| b.screen.is_alternate() || b.screen.knows_every_key());
        if words && native {
            cx.propagate();
            return;
        }
        self.session.line_edit(edit);
        self.key_sent("");
        self.follow_output(cx);
    }

    fn interrupt(&mut self, _: &Interrupt, _: &mut Window, cx: &mut Context<Self>) {
        self.session.interrupt();
        self.key_sent("");
        self.follow_output(cx);
    }

    /// Lets the shell complete what Rain has nothing for.
    fn leave_tab_to_shell(&mut self) {
        if self.session.is_standard() {
            self.session.text("\t");
        }
    }

    fn intercept_text(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        self.blink_reset = Instant::now();
        if self.session.at_prompt() {
            return false;
        }
        self.session.text(text);
        self.typed_here = true;
        self.scroll = px(0.0);
        self.selection = None;
        cx.notify();
        true
    }

    fn text_changed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.edited(cx);
    }

    fn caret_bounds(&self, offset: usize, _: Bounds<Pixels>) -> Bounds<Pixels> {
        let (origin, line) = if self.session.at_prompt() {
            let flow = Flow::new(self.editor.text(), self.input_layout.cols);
            (self.input_layout.point_of(&flow, offset), self.input_layout.line)
        } else {
            let cursor = self.blocks.placed.last().and_then(|p| Some((p.grid, p.view.cursor?)));
            let origin = cursor.map_or(self.blocks.bounds.origin, |(grid, cursor)| {
                grid + point(self.blocks.cell * f32::from(cursor.col), self.blocks.line * cursor.row as f32)
            });
            (origin, self.blocks.line)
        };
        Bounds::new(origin, gpui::size(px(1.0), line))
    }

    /// Runs after every change to the command being typed.
    fn edited(&mut self, cx: &mut Context<Self>) {
        self.blink_reset = Instant::now();
        self.walk = None;
        self.selected_block = None;
        self.selection = None;
        if !self.can_suggest() {
            cx.notify();
            return;
        }
        self.scroll = px(0.0);
        self.refresh_ghost(cx);
        let as_you_type = cx.global::<Settings>().config.input.menu_as_you_type;
        let before = &self.typing().text()[..self.typing().cursor()];
        let in_word = !before.is_empty() && !before.ends_with(char::is_whitespace);
        if self.menu.is_some() && !in_word && !as_you_type {
            self.close_menu();
        } else if self.menu.is_some() || (as_you_type && in_word) {
            self.complete(false, cx);
        }
        cx.notify();
    }

    fn close_menu(&mut self) {
        self.menu = None;
        self.complete_task = None;
    }

    fn refresh_ghost(&mut self, cx: &mut Context<Self>) {
        self.ghost.clear();
        self.ghost_task = None;
        let settings = cx.global::<Settings>();
        let input = &settings.config.input;
        let line = self.typing().text().to_owned();
        if !input.suggestions
            || !self.typing().at_end()
            || self.editor.marked().is_some()
            || !self.can_suggest()
            || self.dismissed
            || self.session.line().is_some_and(|line| line.suggested)
            || (line.is_empty() && !input.predict_next)
        {
            return;
        }
        let history = settings.history.borrow();
        if let Some(command) = history.suggest(&line, self.session.cwd(), self.previous.as_deref()) {
            let rest = &command[line.len()..];
            if !self.session.is_standard() || self.session.can_type(rest) {
                self.ghost = rest.to_owned();
                return;
            }
        }
        drop(history);
        if line.is_empty() || line.ends_with(char::is_whitespace) {
            return;
        }
        // Nothing like it in history, so suggest the best completion instead.
        let fetch = self.fetch_completions(line.clone(), Duration::from_millis(400), cx);
        self.ghost_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(50)).await;
            let Some((query, native, _)) = fetch.await else { return };
            let _ = this.update(cx, |pane, cx| {
                if pane.typing().text() != line || !pane.typing().at_end() || !pane.can_suggest() {
                    return;
                }
                let history = cx.global::<Settings>().history.clone();
                let completions = query.finish(native.as_deref().map(Vec::as_slice), &history.borrow());
                let typed = &query.context.current;
                let best = completions.candidates.first();
                if let Some(best) =
                    best.filter(|best| best.value.starts_with(typed.as_str()) && !typed.is_empty())
                {
                    let whole = completions.insertion(best);
                    let current = &line[completions.range.clone()];
                    if let Some(rest) = whole.trim_end().strip_prefix(current) {
                        pane.ghost = rest.to_owned();
                        cx.notify();
                    }
                }
            });
        }));
    }

    /// Gathers completions off the main thread. The last part of the result
    /// is where a late answer from zsh will arrive.
    #[allow(clippy::type_complexity)]
    fn fetch_completions(
        &self,
        line: String,
        wait: Duration,
        cx: &App,
    ) -> Task<
        Option<(
            Query,
            Option<Arc<Vec<native::Match>>>,
            Option<std::sync::mpsc::Receiver<Arc<Vec<native::Match>>>>,
        )>,
    > {
        let (cwd, names) = (self.session.cwd().to_owned(), self.names.clone());
        let native = cx.global::<Settings>().native.clone();
        cx.background_executor().spawn(async move {
            let query = Query::new(&line, &cwd, &names)?;
            let Some(line) = query.native_line() else { return Some((query, None, None)) };
            let answer = native.ask(&cwd, &line);
            match native::wait(&answer, wait) {
                Ok(matches) => Some((query, Some(matches), None)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Some((query, None, Some(answer))),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Some((query, None, None)),
            }
        })
    }

    /// Opens or refreshes the menu. `explicit` is true when Tab was pressed,
    /// which also completes a single match right away.
    fn complete(&mut self, explicit: bool, cx: &mut Context<Self>) {
        let line = self.typing().text()[..self.typing().cursor()].to_owned();
        let fetch = self.fetch_completions(line.clone(), NATIVE_WAIT, cx);
        self.complete_task = Some(cx.spawn(async move |this, cx| {
            let Some((query, native, late)) = fetch.await else {
                if explicit {
                    let _ = this.update(cx, |pane, _| pane.leave_tab_to_shell());
                }
                return;
            };
            let show = |native: Option<&[native::Match]>, explicit: bool, cx: &mut gpui::AsyncApp| {
                let _ = this.update(cx, |pane, cx| {
                    let same = pane.typing().text()[..pane.typing().cursor()] == line;
                    if same && pane.can_suggest() {
                        let history = cx.global::<Settings>().history.clone();
                        let completions = query.finish(native, &history.borrow());
                        pane.show_completions(completions, &query.context.current, explicit, cx);
                    }
                });
            };
            show(native.as_deref().map(Vec::as_slice), explicit && late.is_none(), cx);
            if let Some(late) = late {
                let answer = cx
                    .background_executor()
                    .spawn(async move { native::wait(&late, Duration::from_secs(10)).ok() })
                    .await;
                if let Some(matches) = answer {
                    show(Some(&matches), false, cx);
                }
            }
        }));
    }

    fn show_completions(
        &mut self,
        completions: Completions,
        typed: &str,
        explicit: bool,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        if completions.candidates.is_empty() {
            self.menu = None;
            if explicit {
                self.leave_tab_to_shell();
            }
            return;
        }
        if explicit && completions.candidates.len() == 1 {
            let text = completions.insertion(&completions.candidates[0]);
            self.replace_typed(completions.range, &text);
            self.menu = None;
            self.refresh_ghost(cx);
            return;
        }
        if explicit && let Some(prefix) = completions.common_prefix(typed) {
            self.replace_typed(completions.range.clone(), &prefix);
            self.refresh_ghost(cx);
            self.complete(false, cx);
        }
        // Keep pointing at the same entry when the list changes under it.
        let kept = self.menu.as_ref().and_then(|menu| {
            let value = &menu.completions.candidates.get(menu.selected).filter(|_| menu.selected > 0)?.value;
            completions.candidates.iter().position(|candidate| candidate.value == *value)
        });
        let list = self.menu.take().map_or_else(UniformListScrollHandle::new, |menu| menu.list);
        let selected = kept.unwrap_or(0);
        list.scroll_to_item(selected, ScrollStrategy::Nearest);
        self.menu = Some(Menu { completions, selected, list });
    }

    fn accept_completion(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else { return };
        self.complete_task = None;
        let Some(candidate) = menu.completions.candidates.get(index) else { return };
        let text = menu.completions.insertion(candidate);
        // Anything typed since the list was made is part of the word.
        let start = menu.completions.range.start;
        self.replace_typed(start..self.typing().cursor().max(start), &text);
        let into_directory = candidate.kind == Kind::Directory;
        self.edited(cx);
        if into_directory {
            self.complete(false, cx);
        }
    }

    fn move_in_menu(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let Some(menu) = &mut self.menu else { return false };
        let count = menu.completions.candidates.len() as isize;
        menu.selected = (menu.selected as isize + by).rem_euclid(count) as usize;
        menu.list.scroll_to_item(menu.selected, ScrollStrategy::Nearest);
        cx.notify();
        true
    }

    fn accept_ghost(&mut self, part: Option<usize>, cx: &mut Context<Self>) -> bool {
        if self.ghost.is_empty() || !self.typing().at_end() || !self.takes_suggestions() {
            return false;
        }
        let ghost = std::mem::take(&mut self.ghost);
        let taken = part.map_or(ghost.as_str(), |len| &ghost[..len]);
        self.typing_mut().insert(taken);
        self.send_line();
        self.close_menu();
        if taken.len() < ghost.len() {
            self.ghost = ghost[taken.len()..].to_owned();
            self.blink_reset = Instant::now();
            cx.notify();
        } else {
            self.edited(cx);
        }
        true
    }

    // ---- Editor actions ----

    fn tab(&mut self, _: &Complete, _: &mut Window, cx: &mut Context<Self>) {
        if !self.takes_suggestions() {
            cx.propagate();
        } else if !self.move_in_menu(1, cx) {
            self.ask(Asked::Tab, cx);
        }
    }

    fn tab_back(&mut self, _: &CompleteBack, _: &mut Window, cx: &mut Context<Self>) {
        if !self.move_in_menu(-1, cx) {
            cx.propagate();
        }
    }

    fn open_menu(&mut self, _: &OpenMenu, _: &mut Window, cx: &mut Context<Self>) {
        if self.takes_suggestions() { self.ask(Asked::Menu, cx) } else { cx.propagate() }
    }

    fn enter(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = &self.menu {
            let index = menu.selected;
            self.accept_completion(index, cx);
            return;
        }
        if !self.session.at_prompt() {
            cx.propagate();
            return;
        }
        // Enter confirms text an input method is composing.
        if self.editor.marked().is_some() {
            self.editor.unmark();
            cx.notify();
            return;
        }
        let command = self.editor.text().to_owned();
        self.run(&command, cx);
    }

    pub fn run(&mut self, command: &str, cx: &mut Context<Self>) {
        self.editor.reset();
        self.ghost.clear();
        self.ghost_task = None;
        self.walk = None;
        self.selection = None;
        self.selected_block = None;
        self.scroll = px(0.0);
        self.close_menu();
        if !command.trim().is_empty() {
            self.session.submit(command.trim_end());
        }
        cx.notify();
    }

    pub fn set_command(&mut self, command: &str, cx: &mut Context<Self>) {
        if self.session.line().is_some() {
            self.replace_typed(0..self.line.text().len(), command);
            self.edited(cx);
            return;
        }
        if self.session.is_standard() {
            self.session.paste(command);
            return;
        }
        self.editor.set_text(command);
        self.edited(cx);
    }

    pub fn typed(&self) -> &str {
        self.typing().text()
    }

    fn newline(&mut self, _: &InsertNewline, _: &mut Window, cx: &mut Context<Self>) {
        self.in_editor(cx, |pane, cx| {
            pane.close_menu();
            pane.editor.insert("\n");
            pane.edited(cx);
        });
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.close_menu();
        } else if !self.session.at_prompt() {
            cx.propagate();
            return;
        } else if self.find.is_some() {
            self.find = None;
        } else if self.selected_block.is_some() || self.selection.is_some() {
            self.selected_block = None;
            self.selection = None;
        } else {
            self.ghost.clear();
            self.ghost_task = None;
        }
        cx.notify();
    }

    fn clear_line(&mut self, _: &ClearLine, _: &mut Window, cx: &mut Context<Self>) {
        self.in_editor(cx, |pane, cx| {
            pane.editor.reset();
            pane.close_menu();
            pane.edited(cx);
        });
    }

    fn up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.move_in_menu(-1, cx) {
            return;
        }
        if !self.session.at_prompt() {
            cx.propagate();
            return;
        }
        if self.walk.is_none() && self.editor.go_vertical(false, false, self.input_layout.cols) {
            self.moved(cx);
            return;
        }
        self.walk_history(true, cx);
    }

    fn down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.move_in_menu(1, cx) {
            return;
        }
        if !self.session.at_prompt() {
            cx.propagate();
            return;
        }
        if self.walk.is_none() {
            self.editor.go_vertical(true, false, self.input_layout.cols);
            self.moved(cx);
            return;
        }
        self.walk_history(false, cx);
    }

    /// Steps through past commands that start with what was typed.
    fn walk_history(&mut self, back: bool, cx: &mut Context<Self>) {
        let mut walk = self.walk.take().unwrap_or_else(|| {
            let typed = self.editor.text().to_owned();
            let history = cx.global::<Settings>().history.borrow();
            let matches =
                history.recent().filter(|command| command.starts_with(&typed) && **command != typed);
            HistoryWalk { entries: matches.take(1000).map(str::to_owned).collect(), typed, index: 0 }
        });
        walk.index =
            if back { (walk.index + 1).min(walk.entries.len()) } else { walk.index.saturating_sub(1) };
        let text = walk.index.checked_sub(1).map_or(&walk.typed, |index| &walk.entries[index]);
        self.editor.set_text(text);
        self.ghost.clear();
        self.ghost_task = None;
        self.close_menu();
        self.walk = (walk.index > 0).then_some(walk);
        self.blink_reset = Instant::now();
        cx.notify();
    }

    fn moved(&mut self, cx: &mut Context<Self>) {
        self.blink_reset = Instant::now();
        self.walk = None;
        self.close_menu();
        if self.typing().at_end() {
            self.refresh_ghost(cx);
        }
        cx.notify();
    }

    fn go(&mut self, motion: Motion, extend: bool, cx: &mut Context<Self>) {
        self.editor.go(motion, extend);
        self.moved(cx);
    }

    fn right(&mut self, _: &MoveRight, _: &mut Window, cx: &mut Context<Self>) {
        if !self.accept_ghost(None, cx) {
            self.in_editor(cx, |pane, cx| pane.go(Motion::Right, false, cx));
        }
    }

    fn word_right(&mut self, _: &MoveWordRight, _: &mut Window, cx: &mut Context<Self>) {
        let word = next_word(&self.ghost).len();
        if !self.accept_ghost(Some(word), cx) {
            self.edit_anywhere(LineEdit::WordRight, cx, |pane, cx| pane.go(Motion::WordRight, false, cx));
        }
    }

    fn line_end(&mut self, _: &MoveLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        if !self.accept_ghost(None, cx) {
            self.edit_anywhere(LineEdit::GoToEnd, cx, |pane, cx| pane.go(Motion::LineEnd, false, cx));
        }
    }

    fn remove(&mut self, motion: Motion, cx: &mut Context<Self>) {
        self.editor.delete(motion);
        self.edited(cx);
    }

    fn end_input(&mut self, _: &DeleteOrExit, _: &mut Window, cx: &mut Context<Self>) {
        self.in_editor(cx, |pane, cx| {
            if pane.editor.is_empty() {
                pane.session.text("\x04");
            } else {
                pane.remove(Motion::Right, cx);
            }
        });
    }

    // ---- Clipboard and blocks ----

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.text_to_copy() {
            self.copy_text(text, cx);
        }
    }

    /// Puts text on the clipboard, and says so for a moment.
    fn copy_text(&mut self, text: String, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        outside::copy(text, cx);
        self.copied = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED).await;
            let _ = this.update(cx, |pane, cx| {
                pane.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The text selected with the mouse in a block.
    pub fn selected_text(&mut self) -> Option<String> {
        let Some(Selection::Text(selection)) = self.selection else { return None };
        let block = self.session.find_mut(selection.block)?;
        let (from, to) = selection.range();
        block.screen.text(from, to).ok()
    }

    /// Whether a block is selected as a whole.
    pub fn is_selected(&self, id: BlockId) -> bool {
        self.selected_block == Some(id) || self.selection == Some(Selection::All)
    }

    /// Every command with its output, or all that is in an ordinary terminal.
    fn everything(&self) -> String {
        if self.session.is_standard() || self.is_fullscreen() {
            let screen = self.session.blocks().last().map(|block| &block.screen);
            return screen.and_then(|screen| screen.all_text().ok()).unwrap_or_default();
        }
        let blocks = self.session.blocks().iter().map(|block| {
            let output = block.screen.all_text().unwrap_or_default();
            [block.command.trim_end(), output.trim_end()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        });
        blocks.filter(|block| !block.is_empty()).collect::<Vec<_>>().join("\n\n")
    }

    /// What copying would put on the clipboard.
    pub fn text_to_copy(&mut self) -> Option<String> {
        match self.selection {
            Some(Selection::Text(_)) => return self.selected_text(),
            Some(Selection::All) => return Some(self.everything()).filter(|text| !text.is_empty()),
            None => {}
        }
        if let Some(id) = self.selected_block {
            return self.session.find_mut(id)?.screen.all_text().ok();
        }
        self.editor.selected_text().map(str::to_owned)
    }

    /// Whether there is something for ⌘C.
    fn can_copy(&self) -> bool {
        self.selection.is_some() || self.selected_block.is_some() || self.editor.selected_text().is_some()
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.editor.selected_text().map(str::to_owned) {
            outside::copy(text, cx);
            self.remove(Motion::Right, cx);
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = outside::copied(cx) else { return };
        if self.session.at_prompt() {
            // Running what was pasted stays a separate decision.
            let text = text.replace("\r\n", "\n");
            self.editor.insert(text.trim_end_matches('\n'));
            self.edited(cx);
        } else {
            self.session.paste(&text);
            self.typed_here = true;
            self.scroll = px(0.0);
            cx.notify();
        }
    }

    /// Types the paths of dropped files, wherever text goes at the moment.
    fn dropped(&mut self, files: &ExternalPaths, _: &mut Window, cx: &mut Context<Self>) {
        let paths = files.paths().iter().map(|path| lex::quote_path(&path.to_string_lossy()));
        let mut text = paths.collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return;
        }
        cx.emit(PaneEvent::Dropped);
        // In a command, the next word can follow right away. A program gets
        // the paths and nothing else.
        if !self.session.is_busy() {
            text.push(' ');
        }
        if self.session.at_prompt() {
            self.editor.insert(&text);
            self.edited(cx);
        } else {
            self.session.paste(&text);
            self.typed_here = true;
            self.scroll = px(0.0);
            cx.notify();
        }
    }

    /// Selects what is typed in the input bar, or else all output.
    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.selected_block = None;
        self.selection = None;
        if self.session.at_prompt() && !self.editor.is_empty() {
            self.editor.select_all();
        } else {
            self.selection = Some(Selection::All);
        }
        cx.notify();
    }

    fn clear_blocks(&mut self, _: &ClearBlocks, _: &mut Window, cx: &mut Context<Self>) {
        self.session.clear_blocks();
        self.typed_here = false;
        self.after_output(cx);
    }

    fn select_block(&mut self, older: bool, cx: &mut Context<Self>) {
        // Without blocks, these keys do what they do in a document.
        if self.session.is_standard() {
            return if older { self.scroll_to(Pixels::MAX, cx) } else { self.follow_output(cx) };
        }
        let blocks = self.session.shown();
        let ids: Vec<BlockId> = blocks.iter().filter(|b| !b.is_startup()).map(|b| b.id).collect();
        let current = self.selected_block.and_then(|id| ids.iter().position(|other| *other == id));
        let next = match (current, older) {
            (None, true) => ids.len().checked_sub(1),
            (None, false) => None,
            (Some(index), true) => Some(index.saturating_sub(1)),
            (Some(index), false) => Some(index + 1).filter(|index| *index < ids.len()),
        };
        self.selection = None;
        self.selected_block = next.map(|index| ids[index]);
        match self.selected_block {
            Some(id) => self.reveal(id),
            None => self.scroll = px(0.0),
        }
        cx.notify();
    }

    /// Scrolls so the start of a block is in view.
    fn reveal(&mut self, id: BlockId) {
        let Some(extent) = self.blocks.extents.iter().find(|extent| extent.id == id).copied() else { return };
        let tall = extent.head + self.blocks.line * extent.rows as f32 + px(blocks::BOTTOM);
        self.show(extent.below + tall, extent.below + tall - extent.head);
    }

    /// Scrolls so a row of a block's output is in view.
    pub fn reveal_row(&mut self, id: BlockId, row: usize) {
        let Some(extent) = self.blocks.extents.iter().find(|extent| extent.id == id).copied() else { return };
        let below =
            extent.below + px(blocks::BOTTOM) + self.blocks.line * extent.rows.saturating_sub(row) as f32;
        self.show(below, below - self.blocks.line);
    }

    /// Scrolls to a place given by the distance of its top and bottom from the
    /// end of the list, unless it is well in view already.
    fn show(&mut self, top: Pixels, bottom: Pixels) {
        let height = self.blocks.bounds.size.height;
        // Room for the bar that keeps a long block's command in view.
        let ceiling = self.scroll + height - self.blocks.line * 3.0;
        if bottom < self.scroll || top > ceiling {
            self.scroll = ((top + bottom - height) / 2.0).max(px(0.0));
            self.strayed = Pixels::MAX;
        }
    }

    fn page(&mut self, up: bool, cx: &mut Context<Self>) {
        let step = self.blocks.bounds.size.height * 0.85;
        self.scroll_to(self.away() + if up { step } else { -step }, cx);
    }

    /// Goes to a distance from the end, and stays with what is there. The
    /// layout keeps it within what there is.
    pub fn scroll_to(&mut self, scroll: Pixels, cx: &mut Context<Self>) {
        self.scroll = scroll.max(px(0.0));
        self.strayed = Pixels::MAX;
        cx.notify();
    }

    /// Goes to the newest output, and stays with it as more comes.
    pub fn follow_output(&mut self, cx: &mut Context<Self>) {
        self.scroll = px(0.0);
        cx.notify();
    }

    /// How far the view is from the end. `scroll` can be more for a moment.
    fn away(&self) -> Pixels {
        let limit = self.blocks.total - self.blocks.bounds.size.height;
        self.scroll.min(limit).max(px(0.0))
    }

    fn block_action(&mut self, id: BlockId, action: BlockAction, cx: &mut Context<Self>) {
        let Some(block) = self.session.find_mut(id) else { return };
        match action {
            BlockAction::CopyOutput => {
                if let Ok(text) = block.screen.all_text() {
                    self.copy_text(text, cx);
                }
            }
            BlockAction::Rerun => {
                let command = block.command.clone();
                self.run(&command, cx);
            }
        }
    }

    // ---- Links and the menu ----

    /// The link in the output at a point in the window.
    fn link_at(&mut self, at: Point<Pixels>) -> Option<(BlockId, Link)> {
        let (id, position) = self.blocks.cell_at(at)?;
        let screen = &mut self.session.find_mut(id)?.screen;
        let cell = (id, position, screen.version());
        if self.looked_up.as_ref().is_none_or(|(looked, _)| *looked != cell) {
            self.looked_up = Some((cell, screen.link_at(position)));
        }
        let (_, link) = self.looked_up.as_ref()?;
        Some((id, link.clone()?))
    }

    /// The link that a click would open. Without ⌘ that is only one for the
    /// browser, because others can start an app, and none in a program that
    /// uses the mouse itself.
    pub fn link_to_open(&mut self, at: Point<Pixels>, window: &Window) -> Option<(BlockId, Link)> {
        let modifiers = window.modifiers();
        let selecting = self.dragging && self.selection.is_some();
        let for_program = !modifiers.shift && self.program_uses_mouse();
        if selecting || self.scroll_grip.is_some() || (for_program && !modifiers.platform) {
            return None;
        }
        self.link_at(at).filter(|(_, link)| modifiers.platform || is_for_browser(&link.address))
    }

    fn program_uses_mouse(&self) -> bool {
        self.session.running().is_some_and(|block| block.screen.wants_mouse())
    }

    /// Whether the menu of a right-click is at this point.
    pub fn menu_covers(&self, at: Point<Pixels>, cx: &App) -> bool {
        self.context_menu.as_ref().is_some_and(|(menu, _)| menu.read(cx).bounds.contains(&at))
    }

    fn right_click(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Or else GPUI gives the pane the focus, and the menu closes again.
        window.prevent_default();
        self.close_menu();
        let keys = |action: &dyn Action| {
            window.bindings_for_action_in(action, &self.focus).last().map(shortcut).unwrap_or_default()
        };
        let (copy, paste) = (keys(&Copy), keys(&Paste));
        let (cut, all) = (keys(&Cut), keys(&SelectAll));
        let item = |label, keys: &str, choice, enabled| Entry::Item {
            label,
            keys: keys.to_owned(),
            choice,
            enabled,
        };
        let mut entries = Vec::new();
        if self.blocks.bounds.contains(&event.position) {
            if let Some((_, Link { address, .. })) = self.link_at(event.position) {
                entries.push(item("Open Link", "", Choice::OpenLink(address.clone()), true));
                entries.push(item("Copy Link", "", Choice::CopyLink(address), true));
                entries.push(Entry::Line);
            }
            entries.push(item("Copy", &copy, Choice::Copy, self.can_copy()));
            if let Some(block) = self.blocks.block_at(event.position).filter(|block| block.header.is_some()) {
                entries.push(item("Copy Command", "", Choice::CopyCommand(block.id), true));
                entries.push(item("Copy Output", "", Choice::CopyOutput(block.id), block.rows > 0));
            }
            entries.push(item("Paste", &paste, Choice::Paste, true));
            entries.push(Entry::Line);
            entries.push(item("Select All", &all, Choice::SelectOutput, true));
        } else {
            // Here it is about what is typed, as after an ordinary click.
            self.selection = None;
            self.selected_block = None;
            let selected = self.editor.selected_text().is_some();
            entries.push(item("Cut", &cut, Choice::Cut, selected));
            entries.push(item("Copy", &copy, Choice::Copy, selected));
            entries.push(item("Paste", &paste, Choice::Paste, true));
            entries.push(Entry::Line);
            entries.push(item("Select All", &all, Choice::SelectTyped, !self.editor.is_empty()));
        }
        let menu = cx.new(|cx| ContextMenu::new(event.position, entries, window, cx));
        window.focus(&menu.focus_handle(cx), cx);
        let events = cx.subscribe_in(&menu, window, |pane, _, event, window, cx| {
            pane.close_context_menu(window, cx);
            if let MenuEvent::Chosen(choice) = event {
                pane.chosen(choice.clone(), window, cx);
            }
        });
        self.context_menu = Some((menu, events));
        cx.notify();
    }

    fn close_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((menu, _)) = self.context_menu.take() else { return };
        // A click elsewhere may have moved the focus already.
        if menu.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn chosen(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        match choice {
            Choice::OpenLink(address) => outside::open(&address, cx),
            Choice::CopyLink(address) => self.copy_text(address, cx),
            Choice::Copy => self.copy(&Copy, window, cx),
            Choice::CopyCommand(id) => {
                if let Some(command) = self.session.find_mut(id).map(|block| block.command.clone()) {
                    self.copy_text(command, cx);
                }
            }
            Choice::CopyOutput(id) => self.block_action(id, BlockAction::CopyOutput, cx),
            Choice::Cut => self.cut(&Cut, window, cx),
            Choice::Paste => self.paste(&Paste, window, cx),
            Choice::SelectOutput => {
                self.selected_block = None;
                self.selection = Some(Selection::All);
                cx.notify();
            }
            Choice::SelectTyped => {
                self.editor.select_all();
                cx.notify();
            }
        }
    }

    // ---- Keys and mouse ----

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Keys typed into the find bar pass by here as well.
        if !self.focus.is_focused(window) {
            return;
        }
        self.blink_reset = Instant::now();
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if self.session.at_prompt() || modifiers.platform {
            return;
        }
        let Some(block) = self.session.running() else { return };
        let alt_is_modifier = cx.global::<Settings>().config.terminal.option_as_alt;
        let types_text = !modifiers.control
            && !(modifiers.alt && alt_is_modifier)
            && keystroke.key_char.as_ref().is_some_and(|text| !text.chars().any(char::is_control));
        // Text goes through the input method, which also handles dead keys.
        // While one is composing, every key is its business.
        if self.editor.marked().is_some() || (types_text && !block.screen.wants_every_key()) {
            return;
        }
        let input = KeyInput {
            key: keystroke.key.clone(),
            text: keystroke.key_char.clone(),
            shift: modifiers.shift,
            control: modifiers.control,
            alt: modifiers.alt,
            command: false,
            repeat: event.is_held,
        };
        match self.session.key(&input) {
            Ok(true) => {
                self.key_sent(&keystroke.key);
                self.scroll = px(0.0);
                self.selection = None;
                cx.stop_propagation();
                cx.notify();
            }
            Ok(false) => {}
            Err(error) => log::error!("could not send a key: {error:#}"),
        }
    }

    /// Hides a suggestion that a key may have made wrong. The shell says what
    /// became of its line a moment later.
    fn key_sent(&mut self, key: &str) {
        if !self.session.is_standard() {
            return;
        }
        if self.session.line().is_none() {
            self.forget_line();
        } else if key != "backspace" {
            self.dismissed = key == "escape" && !self.ghost.is_empty();
            self.ghost.clear();
            self.ghost_task = None;
        }
    }

    /// Sends a mouse event to a program that wants it. Shift keeps the event
    /// for selecting text.
    fn mouse_to_program(
        &mut self,
        action: MouseAction,
        button: Option<Button>,
        at: Point<Pixels>,
        modifiers: gpui::Modifiers,
        window: &Window,
    ) -> bool {
        let wants = self.program_uses_mouse();
        let Some(placed) = self.blocks.placed.last().filter(|_| wants && !modifiers.shift) else {
            return false;
        };
        let size = self.session.running().map(|block| block.screen.size());
        let Some(size) = size else { return false };
        // The program's screen is the last rows of its block.
        let top = placed.rows.saturating_sub(usize::from(size.rows));
        let grid = placed.grid + point(px(0.0), self.blocks.line * top as f32);
        let input = MouseInput {
            action,
            button,
            x: (at.x - grid.x) / self.blocks.cell * size.cell_width as f32,
            y: (at.y - grid.y) / self.blocks.line * size.cell_height as f32,
            shift: modifiers.shift,
            control: modifiers.control,
            alt: modifiers.alt,
        };
        if window.is_window_active() { self.session.mouse(&input).unwrap_or(false) } else { false }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.close_menu();
        cx.notify();
        if let Some(bar) = self.blocks.scrollbar.filter(|bar| bar.contains(event.position)) {
            let grip = bar.grip(event.position);
            self.scroll_grip = Some(grip);
            self.scroll_to(bar.scroll_at(event.position.y, grip), cx);
            return;
        }
        // Looked up again, because the modifiers may be new.
        let link = self.link_to_open(event.position, window);
        // A click that only brings the window to the front isn't for a link.
        self.pressed_link = link.filter(|_| event.click_count == 1 && !event.first_mouse);
        let takes_command = event.modifiers.platform && self.pressed_link.is_some();
        if !takes_command
            && self.mouse_to_program(
                MouseAction::Press,
                Some(Button::Left),
                event.position,
                event.modifiers,
                window,
            )
        {
            self.mouse_down_in_program = true;
            return;
        }
        let action = self.blocks.actions.iter().find(|(bounds, ..)| bounds.contains(&event.position));
        if let Some((_, id, action)) = action.copied() {
            self.block_action(id, action, cx);
            return;
        }
        self.selection = None;
        let Some(placed) = self.blocks.block_at(event.position) else {
            self.selected_block = None;
            return;
        };
        let id = placed.id;
        let in_output =
            event.position.y >= placed.grid.y && event.position.x >= placed.grid.x && placed.rows > 0;
        let position = self.blocks.position_in(placed, event.position);
        if !in_output {
            if self.session.is_standard() {
                return;
            }
            self.selected_block = (self.selected_block != Some(id)).then_some(id);
            return;
        }
        self.selected_block = None;
        let block = self.session.find_mut(id);
        if event.modifiers.platform {
            return;
        }
        self.selecting = match event.click_count {
            2 => Some(SelectBy::Word),
            3.. => Some(SelectBy::Line),
            _ => None,
        };
        let ends = match (self.selecting, block) {
            (Some(by), Some(block)) => block.screen.expand(position, by).unwrap_or((position, position)),
            _ => (position, position),
        };
        if self.selecting.is_some() {
            self.selection = Some(Selection::Text(TextSelection { block: id, anchor: ends, head: ends }));
        }
        self.dragging = true;
        self.drag_from = Some((id, ends, event.position));
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Files on their way to a drop come by as a pressed mouse.
        if cx.has_active_drag() || self.scroll_grip.is_some() {
            return;
        }
        let pressed = event.pressed_button == Some(MouseButton::Left);
        let button = (pressed && self.mouse_down_in_program).then_some(Button::Left);
        if !self.dragging
            && self.mouse_to_program(MouseAction::Move, button, event.position, event.modifiers, window)
        {
            return;
        }
        let hovered = self.blocks.block_at(event.position).map(|placed| placed.id);
        let hovered = hovered.filter(|_| !self.blocks.fullscreen);
        if hovered != self.hovered_block || !self.blocks.actions.is_empty() {
            self.hovered_block = hovered;
            cx.notify();
        }
        let Some((id, anchor, start)) = self.drag_from.filter(|_| pressed && self.dragging) else { return };
        // A click that wobbles isn't a selection.
        let distance = (event.position - start).magnitude();
        if self.selection.is_none() && distance < 3.0 {
            return;
        }
        let Some(placed) = self.blocks.placed.iter().find(|placed| placed.id == id) else { return };
        let position = self.blocks.position_in(placed, event.position);
        let block = self.session.find_mut(id);
        let head = match (self.selecting, block) {
            (Some(by), Some(block)) => block.screen.expand(position, by).unwrap_or((position, position)),
            _ => (position, position),
        };
        self.selection = Some(Selection::Text(TextSelection { block: id, anchor, head }));
        cx.notify();
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.mouse_down_in_program) {
            self.mouse_to_program(
                MouseAction::Release,
                Some(Button::Left),
                event.position,
                event.modifiers,
                window,
            );
        }
        if std::mem::take(&mut self.dragging)
            && self.selection.is_some()
            && cx.global::<Settings>().config.terminal.copy_on_select
            && let Some(text) = self.text_to_copy()
        {
            self.copy_text(text, cx);
        }
        self.drag_from = None;
        // Dragging over a link selects its text instead.
        if let Some(pressed) = self.pressed_link.take()
            && self.selection.is_none()
            && self.link_at(event.position).as_ref() == Some(&pressed)
        {
            outside::open(&pressed.1.address, cx);
        }
    }

    fn wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(self.blocks.line.max(px(1.0))).y;
        let program = self.program_uses_mouse();
        if self.blocks.fullscreen || program {
            self.scroll_remainder += delta / self.blocks.line.max(px(1.0));
            let lines = self.scroll_remainder.trunc();
            self.scroll_remainder -= lines;
            let button = if lines > 0.0 { Button::WheelUp } else { Button::WheelDown };
            let mut taken = false;
            for _ in 0..lines.abs() as usize {
                taken |= self.mouse_to_program(
                    MouseAction::Press,
                    Some(button),
                    event.position,
                    event.modifiers,
                    window,
                );
            }
            if !taken && self.blocks.fullscreen {
                let _ = self.session.scroll_program(-(lines as i32));
            }
            if taken || self.blocks.fullscreen {
                return;
            }
        }
        self.scroll = (self.scroll + delta).max(px(0.0));
        self.strayed += delta.max(px(0.0));
        self.strayed_at = Instant::now();
        cx.notify();
    }

    fn input_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.selection = None;
        self.selected_block = None;
        let offset = self.input_offset(event.position);
        if event.click_count == 2 {
            self.editor.select_word_at(offset);
        } else if event.click_count >= 3 {
            self.editor.select_all();
        } else {
            self.editor.move_to(offset, event.modifiers.shift);
        }
        self.moved(cx);
    }

    fn input_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button == Some(MouseButton::Left) && !self.dragging && !cx.has_active_drag() {
            let offset = self.input_offset(event.position);
            self.editor.move_to(offset, true);
            cx.notify();
        }
    }

    fn input_offset(&self, at: Point<Pixels>) -> usize {
        let flow = Flow::new(self.editor.text(), self.input_layout.cols);
        self.input_layout.offset_at(&flow, at)
    }

    // ---- Rendering ----

    fn key_context(&self, window: &Window, cx: &App) -> KeyContext {
        let mut context = KeyContext::default();
        context.add("Pane");
        // The find bar has keys of its own while it is in use.
        if self.focus.is_focused(window) {
            context.add(if self.session.at_prompt() { "Editor" } else { "Program" });
            // The shell's own prompt, where Rain suggests and completes too.
            if self.session.line().is_some() {
                context.add("Line");
            }
        }
        if self.menu.is_some() {
            context.add("Menu");
        }
        if !cx.global::<Settings>().config.terminal.option_as_alt {
            context.add("OptionTypes");
        }
        context
    }

    /// The way back to the newest output, once the view is some way from it.
    fn render_way_back(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let line = self.blocks.line;
        if self.is_fullscreen() || !self.has_strayed(line) || self.away() <= line * 3.0 {
            return None;
        }
        let ui = cx.global::<Settings>().ui;
        let label = if self.unseen { "New output" } else { "Latest" };
        let button = div()
            .id("latest")
            .role(Role::Button)
            .aria_label("Go to the latest output")
            .h(px(28.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .gap(px(7.0))
            .rounded_full()
            .border_1()
            .border_color(hsla(ui.text).opacity(0.14))
            .bg(hsla(ui.raised))
            .shadow_md()
            .occlude()
            .cursor_pointer()
            .text_size(px(12.0))
            .text_color(if self.unseen { hsla(ui.text) } else { dim_color(ui) })
            .hover(|button| button.text_color(hsla(ui.text)).border_color(hsla(ui.accent)))
            .on_click(cx.listener(|pane, _, window, cx| {
                window.focus(&pane.focus, cx);
                pane.follow_output(cx);
            }))
            .child(label)
            .child(div().text_color(hsla(ui.accent)).child("↓"));
        Some(button)
    }

    fn render_copied(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        self.copied.as_ref()?;
        let settings = cx.global::<Settings>();
        let ui = settings.ui;
        let note = div()
            .id("copied")
            .role(Role::Status)
            .aria_label("Copied")
            .h(px(28.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .gap(px(7.0))
            .rounded_full()
            .border_1()
            .border_color(hsla(ui.text).opacity(0.14))
            .bg(hsla(ui.raised))
            .shadow_md()
            .text_size(px(12.0))
            .text_color(hsla(ui.text))
            .child(div().font(settings.font()).text_color(hsla(ui.accent)).child("\u{f0c5}"))
            .child("Copied");
        Some(note)
    }

    fn render_chip(&self, icon: &'static str, text: String, cx: &App) -> gpui::Div {
        let settings = cx.global::<Settings>();
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(div().font(settings.font()).text_color(faint_color(settings.ui)).child(icon))
            .child(SharedString::from(text))
    }

    fn render_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let bubble = cx.global::<Settings>().config.input.style == InputStyle::Bubble;
        if !bubble {
            self.input_glass = None;
        }
        let backing = bubble.then(|| {
            let backing = Glass::sync(&mut self.input_glass, INPUT_RADIUS, window, cx);
            glass::panel(backing, INPUT_RADIUS, cx.global::<Settings>())
        });
        let settings = cx.global::<Settings>();
        let (ui, padding) = (settings.ui, settings.config.window.padding);
        let small = px(settings.font_size() * 0.88);
        let virtual_env = ["VIRTUAL_ENV", "CONDA_DEFAULT_ENV"]
            .iter()
            .filter_map(|name| self.environment.get(*name))
            .find(|value| !value.is_empty())
            .and_then(|value| value.rsplit('/').next().map(str::to_owned));
        let git = self.git.as_ref().map(|git| {
            let mut text = git.branch.clone();
            if git.ahead > 0 {
                text.push_str(&format!(" ↑{}", git.ahead));
            }
            if git.behind > 0 {
                text.push_str(&format!(" ↓{}", git.behind));
            }
            let changes = (git.changes > 0).then(|| format!("{} changed", git.changes));
            self.render_chip("\u{e0a0}", text, cx)
                .children(changes.map(|text| div().text_color(hsla(ui.accent)).child(text)))
        });
        let accept = settings.config.input.tab == Tab::Accept;
        let hint = if self.session.is_starting() {
            "starting the shell…"
        } else if self.menu.is_some() {
            "↑↓ choose   ⏎ insert   esc close"
        } else if !self.ghost.is_empty() && self.editor.at_end() {
            if accept { "⇥ accept   ⌥→ one word" } else { "→ accept   ⌥→ one word" }
        } else if self.editor.is_empty() {
            "⌃R history   ⌘⇧P commands"
        } else {
            "⇥ complete   ⇧⏎ new line"
        };
        // Lines the typed text up with the output above it.
        let indent = self.input_layout.cell * crate::input::INDENT as f32;
        let margin = if bubble { INPUT_MARGIN } else { 0.0 };
        let inner = (px(padding + blocks::RAIL - margin) - indent).max(px(9.0));
        let content = div()
            .on_mouse_down(MouseButton::Right, cx.listener(Self::right_click))
            .relative()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .pl(inner)
            .pr(px(12.0))
            .pt(px(9.0))
            .pb(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .gap(px(16.0))
                    .text_size(small)
                    .text_color(dim_color(ui))
                    .child(self.render_chip("\u{f07b}", self.short_path(self.session.cwd()), cx))
                    .children(git)
                    .children(virtual_env.map(|name| self.render_chip("\u{e73c}", name, cx)))
                    .child(div().flex_1())
                    // The first thing to go when a pane is narrow.
                    .when(self.bounds.size.width > px(480.0), |row| {
                        row.child(div().flex_none().text_color(faint_color(ui)).child(hint))
                    }),
            )
            .child(
                div()
                    .w_full()
                    .cursor_text()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::input_mouse_down))
                    .on_mouse_move(cx.listener(Self::input_mouse_move))
                    .child(InputElement { pane: cx.entity() }),
            );
        match backing {
            Some(panel) => panel.mx(px(INPUT_MARGIN)).mb(px(INPUT_MARGIN)).mt(px(4.0)).child(content),
            None => {
                let content = content.pr(px(padding.max(8.0))).pb(px(padding.max(8.0)));
                div().border_t_1().border_color(hsla(ui.border)).child(content)
            }
        }
        .flex_none()
    }

    fn render_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.menu.is_some() {
            Glass::sync(&mut self.menu_glass, 11.0, window, cx);
        }
        let menu = self.menu.as_ref().filter(|_| self.can_suggest())?;
        let count = menu.completions.candidates.len();
        let bounds = self.blocks.bounds;
        let word = menu.completions.range.start;
        // The word being completed, and the space above and below its row.
        let (anchor, above, below) = if self.session.is_standard() {
            let placed = self.blocks.placed.last()?;
            let cursor = placed.view.cursor?;
            let typed = &self.line.text()[word.min(self.line.cursor())..self.line.cursor()];
            let col = usize::from(cursor.col).saturating_sub(UnicodeWidthStr::width(typed));
            let row = self.blocks.line * cursor.row as f32;
            let at = placed.grid + point(self.blocks.cell * col as f32, row);
            (at, at.y - bounds.top(), bounds.bottom() - at.y - self.blocks.line)
        } else {
            let flow = Flow::new(self.editor.text(), self.input_layout.cols);
            (self.input_layout.point_of(&flow, word), bounds.size.height, px(0.0))
        };
        // A pane can be too short for the whole menu.
        let wanted = px(MENU_ROW) * count.min(MENU_ROWS) as f32;
        let under = below >= wanted + px(MENU_MARGIN) || below > above;
        let room = ((above.max(below) - px(MENU_MARGIN)) / px(MENU_ROW)).max(3.0) as usize;
        let height = px(MENU_ROW) * count.min(MENU_ROWS).min(room) as f32;
        let width = px(520.0).min(bounds.size.width - px(24.0));
        let left = (anchor.x - bounds.left() - px(34.0)).clamp(px(8.0), bounds.size.width - width - px(8.0));
        let gap = px(4.0);
        // The input bar is where the blocks end.
        let row_top = if self.session.is_standard() { anchor.y } else { bounds.bottom() };

        let list = uniform_list(
            "completions",
            count,
            cx.processor(move |pane: &mut Self, range: Range<usize>, _, cx| {
                let Some(menu) = &pane.menu else { return Vec::new() };
                range
                    .filter_map(|index| {
                        let candidate = menu.completions.candidates.get(index)?;
                        Some(pane.render_candidate(index, candidate, index == menu.selected, cx))
                    })
                    .collect()
            }),
        )
        .track_scroll(&menu.list)
        .h(height);
        Some(
            glass::panel(self.menu_glass.as_ref(), 11.0, cx.global::<Settings>())
                .absolute()
                .left(left)
                .when(under, |menu| menu.top(anchor.y + self.blocks.line + gap - self.bounds.top()))
                .when(!under, |menu| menu.bottom(self.bounds.bottom() - row_top + gap))
                .w(width)
                .shadow_lg()
                .child(div().relative().p(px(5.0)).child(list))
                .into_any_element(),
        )
    }

    fn render_candidate(
        &self,
        index: usize,
        candidate: &Candidate,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let settings = cx.global::<Settings>();
        let ui = settings.ui;
        let (icon, color) = match candidate.kind {
            Kind::Command => ("\u{f120}", ui.command),
            Kind::Alias => ("\u{f0c1}", ui.option),
            Kind::Function => ("\u{f121}", ui.variable),
            Kind::Subcommand => ("\u{f054}", ui.command),
            Kind::Option => ("\u{f1de}", ui.option),
            Kind::File => ("\u{f15b}", ui.text),
            Kind::Directory => ("\u{f07b}", ui.accent),
            Kind::Branch => ("\u{e0a0}", ui.quoted),
            Kind::Script => ("\u{f04b}", ui.quoted),
            Kind::Variable => ("\u{f155}", ui.variable),
            Kind::Value => ("\u{f111}", ui.muted),
        };
        div()
            .id(index)
            .w_full()
            .h(px(MENU_ROW))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(9.0))
            .rounded(px(5.0))
            .font(settings.font())
            .text_size(px(settings.font_size()))
            .text_color(hsla(ui.text))
            .when(selected, |row| row.bg(selected_color(ui)))
            .when(!selected, |row| row.hover(|row| row.bg(hover_color(ui))))
            .on_click(cx.listener(move |pane, _, _, cx| pane.accept_completion(index, cx)))
            .child(div().w(px(16.0)).flex_none().text_color(hsla(color)).child(icon))
            .child(div().flex_none().max_w(px(300.0)).truncate().child(crate::palette::highlighted(
                &candidate.label,
                &candidate.matched,
                hsla(ui.accent),
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(".SystemUIFont")
                    .text_size(px(settings.font_size() * 0.9))
                    .text_color(dim_color(ui))
                    .child(SharedString::from(candidate.description.clone())),
            )
    }

    /// Whether nothing is in the pane but the place to type.
    pub fn is_empty(&mut self) -> bool {
        let ready = if self.session.is_standard() {
            self.session.current_command().is_none()
        } else {
            self.shows_editor()
        };
        ready && !self.has_output()
    }

    /// Whether there is something to read.
    fn has_output(&mut self) -> bool {
        if !self.session.is_standard() {
            // Startup output stays hidden unless there is something to read.
            return !self.blocks.placed.is_empty()
                || !self.session.blocks().iter().all(|block| block.is_startup());
        }
        // Prompts can take a few lines.
        const PROMPT: usize = 3;
        self.session.running_mut().is_none_or(|block| {
            let screen = &mut block.screen;
            screen.is_alternate() || screen.scrollback_rows() > 0 || screen.content_rows(true) > PROMPT
        })
    }

    /// Whether to draw the drop. It goes when typing starts and doesn't come back
    /// when the text is deleted, only once there was output and it was cleared.
    pub fn shows_drop(&mut self) -> bool {
        if !self.typed().is_empty() || !self.editor.is_empty() {
            self.typed_here = true;
        } else if self.has_output() {
            self.typed_here = false;
        }
        !self.typed_here && self.is_empty()
    }

    /// The tips are for a first look, not for every new pane.
    pub fn shows_tips(&mut self) -> bool {
        self.previous.is_none()
            && !self.session.is_standard()
            && !self.split
            && self.menu.is_none()
            && self.is_empty()
    }

    fn render_welcome(&self, cx: &App) -> impl IntoElement + use<> {
        let settings = cx.global::<Settings>();
        let ui = settings.ui;
        let row = |keys: &'static str, what: &'static str| {
            div()
                .flex()
                .gap(px(18.0))
                .child(div().w(px(64.0)).text_right().text_color(hsla(ui.text)).child(keys))
                .child(what)
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            // Below the watermark, if there is one.
            .when_some(watermark::height(self.blocks.bounds, true), |tips, height| {
                tips.pt(px(height + watermark::TIPS - 95.0))
            })
            .text_size(px(13.0))
            .text_color(hsla(ui.muted))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .child(row("⇥", "accept the suggestion, or complete"))
                    .child(row("⌃R", "search history"))
                    .child(row("⌘⇧T", "try on themes"))
                    .child(row("⌘,", "open settings")),
            )
    }
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self.shows_editor();
        let tips = self.shows_tips();
        let measure = {
            let (pane, clicked) = (cx.entity(), cx.entity());
            canvas(
                move |bounds, _, cx| pane.update(cx, |pane, _| pane.bounds = bounds),
                // Listening to the window rather than an element also catches
                // presses on panels, which keep them from what is behind.
                move |bounds, (), window, _| {
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                        if phase == gpui::DispatchPhase::Capture && bounds.contains(&event.position) {
                            clicked.update(cx, |_, cx| cx.emit(PaneEvent::Clicked));
                        }
                    });
                },
            )
            .absolute()
            .size_full()
        };
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .key_context(self.key_context(window, cx))
            .track_focus(&self.focus)
            .drag_over::<ExternalPaths>(|pane, _, _, cx| {
                pane.bg(hsla(cx.global::<Settings>().ui.accent).opacity(0.12))
            })
            .on_drop(cx.listener(Self::dropped))
            .on_key_down(cx.listener(Self::key_down))
            // ⌘ decides which links a click opens.
            .on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify()))
            .on_action(cx.listener(Self::tab))
            .on_action(cx.listener(Self::tab_back))
            .on_action(cx.listener(Self::open_menu))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::clear_line))
            .on_action(cx.listener(Self::interrupt))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::line_end))
            .on_action(cx.listener(Self::end_input))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::clear_blocks))
            .on_action(cx.listener(Self::open_find))
            .on_action(cx.listener(|p, _: &FindOlder, _, cx| p.go_to_match(true, cx)))
            .on_action(cx.listener(|p, _: &FindNewer, _, cx| p.go_to_match(false, cx)))
            .on_action(
                cx.listener(|p, _: &MoveLeft, _, cx| p.in_editor(cx, |p, cx| p.go(Motion::Left, false, cx))),
            )
            .on_action(cx.listener(|p, _: &MoveWordLeft, _, cx| {
                p.edit_anywhere(LineEdit::WordLeft, cx, |p, cx| p.go(Motion::WordLeft, false, cx))
            }))
            .on_action(cx.listener(|p, _: &MoveLineStart, _, cx| {
                p.edit_anywhere(LineEdit::GoToStart, cx, |p, cx| p.go(Motion::LineStart, false, cx))
            }))
            .on_action(cx.listener(|p, _: &MoveToStart, _, cx| {
                p.in_editor(cx, |p, cx| p.go(Motion::Start, false, cx))
            }))
            .on_action(
                cx.listener(|p, _: &MoveToEnd, _, cx| p.in_editor(cx, |p, cx| p.go(Motion::End, false, cx))),
            )
            .on_action(
                cx.listener(|p, _: &SelectLeft, _, cx| p.in_editor(cx, |p, cx| p.go(Motion::Left, true, cx))),
            )
            .on_action(
                cx.listener(|p, _: &SelectRight, _, cx| {
                    p.in_editor(cx, |p, cx| p.go(Motion::Right, true, cx))
                }),
            )
            .on_action(cx.listener(|p, _: &SelectWordLeft, _, cx| {
                p.in_editor(cx, |p, cx| p.go(Motion::WordLeft, true, cx))
            }))
            .on_action(cx.listener(|p, _: &SelectWordRight, _, cx| {
                p.in_editor(cx, |p, cx| p.go(Motion::WordRight, true, cx))
            }))
            .on_action(cx.listener(|p, _: &SelectLineStart, _, cx| {
                p.in_editor(cx, |p, cx| p.go(Motion::LineStart, true, cx))
            }))
            .on_action(cx.listener(|p, _: &SelectLineEnd, _, cx| {
                p.in_editor(cx, |p, cx| p.go(Motion::LineEnd, true, cx))
            }))
            .on_action(
                cx.listener(|p, _: &DeleteLeft, _, cx| p.in_editor(cx, |p, cx| p.remove(Motion::Left, cx))),
            )
            .on_action(
                cx.listener(|p, _: &DeleteRight, _, cx| p.in_editor(cx, |p, cx| p.remove(Motion::Right, cx))),
            )
            .on_action(cx.listener(|p, _: &DeleteWordLeft, _, cx| {
                p.in_editor(cx, |p, cx| p.remove(Motion::WordLeft, cx))
            }))
            .on_action(cx.listener(|p, _: &DeleteWordRight, _, cx| {
                p.edit_anywhere(LineEdit::DeleteWordRight, cx, |p, cx| p.remove(Motion::WordRight, cx))
            }))
            .on_action(cx.listener(|p, _: &DeleteToLineStart, _, cx| {
                p.edit_anywhere(LineEdit::DeleteLine, cx, |p, cx| p.remove(Motion::LineStart, cx))
            }))
            .on_action(cx.listener(|p, _: &DeleteToLineEnd, _, cx| {
                p.edit_anywhere(LineEdit::DeleteToEnd, cx, |p, cx| p.remove(Motion::LineEnd, cx))
            }))
            .on_action(cx.listener(|p, _: &Yank, _, cx| {
                p.in_editor(cx, |p, cx| {
                    p.editor.yank();
                    p.edited(cx);
                });
            }))
            .on_action(cx.listener(|p, _: &Undo, _, cx| {
                // Programs have no usual key for it.
                if p.session.is_busy() {
                    return cx.propagate();
                }
                p.edit_anywhere(LineEdit::Undo, cx, |p, cx| {
                    p.editor.undo();
                    p.edited(cx);
                });
            }))
            .on_action(cx.listener(|p, _: &Redo, _, cx| {
                p.in_editor(cx, |p, cx| {
                    p.editor.redo();
                    p.edited(cx);
                });
            }))
            .on_action(cx.listener(|p, _: &SelectOlderBlock, _, cx| p.select_block(true, cx)))
            .on_action(cx.listener(|p, _: &SelectNewerBlock, _, cx| p.select_block(false, cx)))
            .on_action(cx.listener(|p, _: &PageUp, _, cx| p.page(true, cx)))
            .on_action(cx.listener(|p, _: &PageDown, _, cx| p.page(false, cx)))
            .on_action(cx.listener(|p, _: &ScrollToTop, _, cx| p.scroll_to(Pixels::MAX, cx)))
            .on_action(cx.listener(|p, _: &ScrollToBottom, _, cx| p.follow_output(cx)))
            .child(measure)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::right_click))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_scroll(cx.listener(Self::wheel))
                    .child(BlocksElement { pane: cx.entity() })
                    .child(
                        div()
                            .absolute()
                            .bottom(px(12.0))
                            .left_0()
                            .right_0()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(8.0))
                            .children(self.render_copied(cx))
                            .children(self.render_way_back(cx)),
                    )
                    .when(tips, |area| area.child(self.render_welcome(cx))),
            )
            .when(editing, |pane| pane.child(self.render_input(window, cx)))
            .children(self.render_menu(window, cx))
            .children(self.render_find(window, cx))
            .when(self.dimmed, |pane| {
                let veil = cx.global::<Settings>().theme.background;
                pane.child(div().absolute().inset_0().bg(hsla(veil).opacity(0.38)))
            })
            .when_some(self.context_menu.as_ref(), |pane, (menu, _)| {
                // A click beside the menu closes it and does nothing else.
                let shield = div().absolute().inset_0().occlude();
                let shield = shield.on_mouse_down(MouseButton::Right, cx.listener(Self::right_click));
                pane.child(shield).child(menu.clone())
            })
    }
}

/// Goes to the back of the main thread's queue, so input and drawing get their
/// turn while output pours in.
pub async fn let_others_run() {
    let mut waited = false;
    std::future::poll_fn(|cx| {
        if waited {
            return std::task::Poll::Ready(());
        }
        waited = true;
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    })
    .await;
}

fn is_for_browser(address: &str) -> bool {
    let starts_with =
        |scheme: &str| address.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme));
    starts_with("https://") || starts_with("http://")
}

/// Notifications crash programs that aren't in an app bundle.
fn is_bundled() -> bool {
    std::env::current_exe().is_ok_and(|path| path.to_string_lossy().contains(".app/Contents/MacOS/"))
}

fn git_status(cwd: &Path) -> Option<GitStatus> {
    let output = Command::new("git")
        .args(["status", "--porcelain=v2", "--branch"])
        .current_dir(cwd)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    parse_git_status(&String::from_utf8_lossy(&output.stdout))
}

fn parse_git_status(text: &str) -> Option<GitStatus> {
    let mut status = GitStatus::default();
    let mut commit = "";
    for line in text.lines() {
        if let Some(oid) = line.strip_prefix("# branch.oid ") {
            commit = oid;
        } else if let Some(head) = line.strip_prefix("# branch.head ") {
            status.branch = head.to_owned();
        } else if let Some(counts) = line.strip_prefix("# branch.ab ") {
            let mut counts = counts.split(' ').filter_map(|count| count[1..].parse().ok());
            status.ahead = counts.next().unwrap_or(0);
            status.behind = counts.next().unwrap_or(0);
        } else if !line.starts_with('#') {
            status.changes += 1;
        }
    }
    if status.branch == "(detached)" {
        status.branch = commit.chars().take(7).collect();
    }
    (!status.branch.is_empty()).then_some(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_git_status() {
        let text = "# branch.oid 1234567890\n# branch.head main\n# branch.upstream origin/main\n\
            # branch.ab +2 -1\n1 .M N... 100644 100644 100644 a b src/x\n? new\n";
        let expected = GitStatus { branch: "main".into(), changes: 2, ahead: 2, behind: 1 };
        assert_eq!(parse_git_status(text), Some(expected));
        let detached = parse_git_status("# branch.oid 1234567890\n# branch.head (detached)\n").unwrap();
        assert_eq!(detached.branch, "1234567");
        assert_eq!(parse_git_status(""), None);
    }
}
