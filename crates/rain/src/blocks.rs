//! Draws the list of command blocks, or a full-screen program on its own.

use std::{rc::Rc, sync::Arc, time::Duration};

use gpui::{
    App, Bounds, ContentMask, Corners, Element, ElementId, ElementInputHandler, Entity, FontWeight,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Pixels, Point, SharedString, Style, TextAlign, TextRun, UnderlineStyle,
    Window, fill, point, px, relative, size,
};
use rain_term::{
    CursorStyle,
    screen::{self, PlacedImage, Position, Size, View},
    session::{BlockId, Outcome},
};
use rain_theme::config::CursorShape;

use crate::{
    editor::Flow,
    input, paint,
    pane::{Pane, Selection},
    scrollbar::Scrollbar,
    settings::{Metrics, Settings, faint_color, hover_color, hsla, rgb_hsla, selected_color},
    watermark,
};

/// Space left of the text for a block's drop.
pub const RAIL: f32 = 18.0;
const TOP: f32 = 10.0;
pub const BOTTOM: f32 = 12.0;
const DIRECTORY: f32 = 22.0;
/// Columns kept free beside a command for its time and exit code.
const META_COLS: usize = 18;
const ACTION: f32 = 24.0;
/// Lines the view can be moved up by accident, and how long until new output
/// brings it back.
const NUDGE: f32 = 2.0;
const NUDGED: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockAction {
    CopyOutput,
    Rerun,
}

/// A command and where its lines break. Commands don't change, so this is only
/// worked out again when the width does.
#[derive(Debug)]
pub struct Wrapped {
    pub command: SharedString,
    pub flow: Flow,
    cols: usize,
}

/// The part of a block above its output.
#[derive(Debug, Clone)]
pub struct Header {
    pub directory: Option<SharedString>,
    pub wrapped: Rc<Wrapped>,
    pub height: Pixels,
}

/// A block on screen.
#[derive(Debug)]
pub struct Placed {
    pub id: BlockId,
    pub bounds: Bounds<Pixels>,
    pub header: Option<Header>,
    pub outcome: Option<Outcome>,
    pub elapsed: Duration,
    /// Where row 0 would be, even if it has scrolled away.
    pub grid: Point<Pixels>,
    pub rows: usize,
    pub view: View,
}

/// Where a block is in the whole list, on screen or not.
#[derive(Debug, Clone, Copy)]
pub struct Extent {
    pub id: BlockId,
    /// From the block's bottom edge to the end of the list.
    pub below: Pixels,
    pub head: Pixels,
    pub rows: usize,
}

#[derive(Debug, Default)]
pub struct BlocksLayout {
    pub bounds: Bounds<Pixels>,
    pub cell: Pixels,
    pub line: Pixels,
    pub cols: u16,
    pub placed: Vec<Placed>,
    pub total: Pixels,
    /// If there is more than fits.
    pub scrollbar: Option<Scrollbar>,
    pub fullscreen: bool,
    /// One ordinary terminal instead of blocks.
    pub standard: bool,
    pub actions: Vec<(Bounds<Pixels>, BlockId, BlockAction)>,
    /// Every block with its distance from the end of the last one.
    pub extents: Vec<Extent>,
    /// When an animated image shows its next frame, on the pane's clock.
    pub next_frame: Option<u64>,
    /// The drop is drawn, because nothing is there yet.
    pub drop: bool,
}

impl BlocksLayout {
    pub fn block_at(&self, at: Point<Pixels>) -> Option<&Placed> {
        self.placed.iter().find(|placed| placed.bounds.contains(&at))
    }

    /// The cell of a block nearest to a point.
    pub fn position_in(&self, placed: &Placed, at: Point<Pixels>) -> Position {
        let row = ((at.y - placed.grid.y) / self.line).floor().max(0.0) as usize;
        let col = ((at.x - placed.grid.x) / self.cell).floor().max(0.0) as u16;
        if row >= placed.rows {
            return Position { row: placed.rows.saturating_sub(1), col: self.cols.saturating_sub(1) };
        }
        Position { row, col: col.min(self.cols.saturating_sub(1)) }
    }

    /// The cell of the output that is drawn at a point.
    pub fn cell_at(&self, at: Point<Pixels>) -> Option<(BlockId, Position)> {
        let covered = self.sticky_bar().is_some_and(|bar| bar.contains(&at))
            || self.scrollbar.is_some_and(|bar| bar.contains(at));
        let placed = self.block_at(at).filter(|_| !covered)?;
        let inside = at - placed.grid;
        if inside.x < px(0.0) || inside.y < px(0.0) {
            return None;
        }
        let position = Position { row: (inside.y / self.line) as usize, col: (inside.x / self.cell) as u16 };
        (position.row < placed.rows && position.col < self.cols).then_some((placed.id, position))
    }

    /// Where a long block's command stays in view while reading its output.
    fn sticky_bar(&self) -> Option<Bounds<Pixels>> {
        let block = self.placed.first().filter(|_| !self.fullscreen)?;
        let header = block.header.as_ref()?;
        let bounds = self.bounds;
        let height = self.line + px(12.0);
        let gone = block.bounds.top() + header.height <= bounds.top();
        (gone && block.bounds.bottom() >= bounds.top() + height * 2.0)
            .then(|| Bounds::new(bounds.origin, size(bounds.size.width, height)))
    }
}

pub fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        0 => format!("{} ms", duration.as_millis()),
        1..60 => format!("{:.1} s", duration.as_secs_f32()),
        60..3600 => format!("{} m {:02} s", seconds / 60, seconds % 60),
        _ => format!("{} h {:02} m", seconds / 3600, seconds / 60 % 60),
    }
}

impl Pane {
    /// Works out where every visible block goes. Also tells the shell about a
    /// new size.
    pub fn layout_blocks(&mut self, bounds: Bounds<Pixels>, metrics: &Metrics, cx: &App) {
        let padding = px(cx.global::<Settings>().config.window.padding);
        let standard = self.session.is_standard();
        let rail = if standard { px(0.0) } else { px(RAIL) };
        let usable = bounds.size.width - padding * 2.0 - rail;
        let cols = ((usable / metrics.cell).floor() as u16).max(10);
        let rows = (((self.bounds.size.height - px(8.0)) / metrics.line).floor() as u16).max(4);
        let (cell_width, cell_height) = metrics.device_cell();
        if let Err(error) = self.session.resize(Size { cols, rows, cell_width, cell_height }) {
            log::error!("could not resize: {error:#}");
        }

        let dropped = std::mem::take(&mut self.dropped_rows);
        let mut layout = BlocksLayout {
            bounds,
            cell: metrics.cell,
            line: metrics.line,
            cols,
            fullscreen: self.is_fullscreen(),
            standard,
            ..Default::default()
        };
        if standard {
            self.place_standard(&mut layout, padding, rows, dropped);
        } else if layout.fullscreen {
            self.place_fullscreen(&mut layout, rows);
        } else {
            self.place_blocks(&mut layout, padding, metrics, dropped);
        }
        if !layout.fullscreen {
            layout.scrollbar = Scrollbar::new(layout.bounds, layout.total, self.scroll);
        }
        self.blocks = layout;
        self.blocks.drop = self.shows_drop();
    }

    fn place_fullscreen(&mut self, layout: &mut BlocksLayout, rows: u16) {
        let bounds = layout.bounds;
        let grid_size = size(layout.cell * f32::from(layout.cols), layout.line * f32::from(rows));
        let grid = bounds.origin
            + point(
                (bounds.size.width - grid_size.width) / 2.0,
                (bounds.size.height - grid_size.height) / 2.0,
            );
        let Some(block) = self.session.running_mut() else { return };
        let (id, elapsed) = (block.id, block.started.elapsed());
        layout.next_frame = block.screen.tick_images(self.opened.elapsed().as_millis() as u64);
        match block.screen.view(0, usize::from(rows)) {
            Ok(view) => layout.placed.push(Placed {
                id,
                bounds,
                header: None,
                outcome: None,
                elapsed,
                grid,
                rows: usize::from(rows),
                view,
            }),
            Err(error) => log::error!("could not read the screen: {error:#}"),
        }
    }

    /// Keeps what is being read in place while output arrives below it, and
    /// while old output is dropped above it.
    fn keep_place(&mut self, total: Pixels, dropped: Pixels, line: Pixels) {
        let more = total - self.last_total + dropped;
        self.last_total = total;
        if self.scroll <= px(0.0) {
            return;
        }
        self.scroll += more;
        // A brush of the trackpad isn't a wish to stay behind.
        if more > px(0.0) && !self.has_strayed(line) && self.strayed_at.elapsed() > NUDGED {
            self.scroll = px(0.0);
        }
    }

    /// Whether the view was moved away from the end on purpose.
    pub fn has_strayed(&self, line: Pixels) -> bool {
        self.strayed > line * NUDGE
    }

    /// Call once the view can't be further from the end than there is output.
    fn settle(&mut self) {
        if self.scroll <= px(0.0) {
            self.strayed = px(0.0);
            self.unseen = false;
        }
    }

    /// Fits the last screenful to the pane, with the scrollback above it.
    fn place_standard(&mut self, layout: &mut BlocksLayout, padding: Pixels, rows: u16, dropped: usize) {
        let (bounds, line) = (layout.bounds, layout.line);
        let now = self.opened.elapsed().as_millis() as u64;
        let last = self.session.blocks().len().saturating_sub(1);
        let Some(block) = self.session.block_mut(last) else { return };
        let above = block.screen.scrollback_rows();
        let rows = above + usize::from(rows);
        // What is left over when the pane isn't a whole number of rows high.
        let spare = bounds.size.height - line * (rows - above) as f32;
        let margin = px(TOP / 2.0).min(spare.max(px(0.0)));
        layout.total = bounds.size.height + line * above as f32;

        self.keep_place(layout.total, line * dropped as f32, line);
        self.scroll = self.scroll.clamp(px(0.0), line * above as f32);
        self.settle();

        let grid = point(bounds.left() + padding, bounds.top() + margin + self.scroll - line * above as f32);
        // Rounding must not let a sliver of the row above in.
        let hidden = (line * above as f32 - self.scroll) / line;
        let first = (hidden + 0.01).floor().max(0.0) as usize;
        let end = (((bounds.bottom() - grid.y) / line).ceil().max(0.0) as usize).min(rows);
        let count = end.saturating_sub(first);
        let Some(block) = self.session.block_mut(last) else { return };
        layout.next_frame = block.screen.tick_images(now);
        let id = block.id;
        layout.extents.push(Extent { id, below: spare - margin - px(BOTTOM), head: px(0.0), rows });
        match block.screen.view(first, count) {
            Ok(view) => layout.placed.push(Placed {
                id,
                bounds,
                header: None,
                outcome: block.outcome,
                elapsed: block.started.elapsed(),
                grid,
                rows,
                view,
            }),
            Err(error) => log::error!("could not read the screen: {error:#}"),
        }
        self.session.rest(&[id]);
    }

    fn header(&mut self, index: usize, cols: u16, metrics: &Metrics) -> Option<Header> {
        let block = &self.session.blocks()[index];
        if block.is_startup() {
            return None;
        }
        // A directory is only worth a line when it changes.
        let previous = self.session.blocks()[..index].iter().rev().find(|block| !block.is_startup());
        let directory = previous
            .is_none_or(|previous| previous.cwd != block.cwd)
            .then(|| self.short_path(&block.cwd).into());
        let cols = usize::from(cols).saturating_sub(META_COLS).max(10);
        let wrapped = match self.wrapped.get(&block.id) {
            Some(wrapped) if wrapped.cols == cols => wrapped.clone(),
            _ => {
                let (command, flow) = (block.command.clone().into(), Flow::new(&block.command, cols));
                let wrapped = Rc::new(Wrapped { command, flow, cols });
                self.wrapped.insert(block.id, wrapped.clone());
                wrapped
            }
        };
        let height = px(TOP)
            + if directory.is_some() { px(DIRECTORY) } else { px(0.0) }
            + metrics.line * wrapped.flow.rows.len() as f32
            + px(4.0);
        Some(Header { directory, wrapped, height })
    }

    fn place_blocks(
        &mut self,
        layout: &mut BlocksLayout,
        padding: Pixels,
        metrics: &Metrics,
        dropped: usize,
    ) {
        let bounds = layout.bounds;
        let count = self.session.blocks().len();
        // Bringing a block to a new width reflows it. Blocks in view need it
        // now, the rest catch up over the next frames.
        let mut budget = 40;
        let mut sizes = Vec::with_capacity(count);
        for index in (0..count).rev() {
            let current = self.session.is_current(index) || budget > 0;
            if !self.session.is_current(index) {
                budget -= 1;
                self.reflowing = budget <= 0;
            }
            let rows = self.session.block_rows(index, current);
            // A shell that starts quietly has nothing to show yet.
            if rows == 0 && self.session.blocks()[index].is_startup() {
                continue;
            }
            let header = self.header(index, layout.cols, metrics);
            let head = header.as_ref().map_or(px(TOP), |header| header.height);
            sizes.push((index, rows, header, head));
        }
        let height = |rows: usize, head: Pixels| head + layout.line * rows as f32 + px(BOTTOM);
        layout.total = sizes.iter().fold(px(0.0), |sum, (_, rows, _, head)| sum + height(*rows, *head));

        // Blocks that were removed at the top are gone from the total too.
        let oldest = self.session.blocks().first().map(|block| block.id);
        let is_gone = |id: BlockId| oldest.is_none_or(|oldest| id < oldest);
        if self.wrapped.len() > count {
            self.wrapped.retain(|id, _| !is_gone(*id));
        }
        let removed = self.blocks.extents.iter().filter(|old| is_gone(old.id));
        let removed = removed.fold(px(0.0), |sum, old| sum + height(old.rows, old.head));
        // The input bar takes its room at the bottom, where scrolling counts from.
        let taller = bounds.size.height - self.blocks.bounds.size.height;
        self.keep_place(layout.total, removed + layout.line * dropped as f32 - taller, layout.line);
        let limit = (layout.total - bounds.size.height).max(px(0.0));
        self.scroll = self.scroll.clamp(px(0.0), limit);
        self.settle();

        let mut bottom = bounds.bottom() + self.scroll;
        for (index, rows, header, head) in sizes {
            let tall = height(rows, head);
            let below = bounds.bottom() + self.scroll - bottom;
            layout.extents.push(Extent { id: self.session.blocks()[index].id, below, head, rows });
            let top = bottom - tall;
            let area = Bounds::new(point(bounds.left(), top), size(bounds.size.width, tall));
            bottom = top;
            if area.top() >= bounds.bottom() {
                continue;
            }
            if area.bottom() <= bounds.top() {
                continue;
            }
            let grid = point(bounds.left() + padding + px(RAIL), top + head);
            let first = ((bounds.top() - grid.y) / layout.line).floor().max(0.0) as usize;
            let last = ((bounds.bottom() - grid.y) / layout.line).ceil().max(0.0) as usize;
            let first = first.min(rows.saturating_sub(1));
            let wanted = last.min(rows).saturating_sub(first);
            let now = self.opened.elapsed().as_millis() as u64;
            let Some(block) = self.session.block_mut(index) else { continue };
            let due = block.screen.tick_images(now);
            layout.next_frame = layout.next_frame.into_iter().chain(due).min();
            let view = block.screen.view(first, wanted).unwrap_or_else(|error| {
                log::error!("could not read a block: {error:#}");
                View::default()
            });
            layout.placed.push(Placed {
                id: block.id,
                bounds: area,
                header,
                outcome: block.outcome,
                elapsed: block.started.elapsed(),
                grid,
                rows,
                view,
            });
        }
        // Topmost first.
        layout.placed.reverse();
        let in_view: Vec<BlockId> = layout.placed.iter().map(|placed| placed.id).collect();
        self.session.rest(&in_view);
    }
}

pub struct BlocksElement {
    pub pane: Entity<Pane>,
}

impl Element for BlocksElement {
    type RequestLayoutState = ();
    type PrepaintState = (Metrics, Hitbox);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> (Metrics, Hitbox) {
        let metrics = Metrics::new(window, cx);
        self.pane.update(cx, |pane, cx| {
            pane.layout_blocks(bounds, &metrics, cx);
            pane.drop_textures(window);
            pane.look_for_password(cx);
            if std::mem::take(&mut pane.reflowing) {
                window.request_animation_frame();
            }
            pane.schedule_animation(cx);
        });
        (metrics, window.insert_hitbox(bounds, HitboxBehavior::Normal))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        (metrics, hitbox): &mut (Metrics, Hitbox),
        window: &mut Window,
        cx: &mut App,
    ) {
        follow_links(&self.pane, hitbox, window, cx);
        let focus = self.pane.read(cx).focus.clone();
        if !self.pane.read(cx).shows_editor() {
            window.handle_input(&focus, ElementInputHandler::new(bounds, self.pane.clone()), cx);
        }
        let layout = self.pane.update(cx, |pane, _| std::mem::take(&mut pane.blocks));
        let mut painter = Painter {
            layout,
            metrics: metrics.clone(),
            focused: focus.is_focused(window) && window.is_window_active(),
        };
        window
            .with_content_mask(Some(ContentMask { bounds }), |window| painter.paint(&self.pane, window, cx));
        let layout = painter.layout;
        self.pane.update(cx, |pane, _| pane.blocks = layout);
    }
}

/// Keeps track of the link under the pointer, which also changes when the text
/// moves and the pointer doesn't.
fn follow_links(pane: &Entity<Pane>, hitbox: &Hitbox, window: &mut Window, cx: &mut App) {
    let look = |pane: &mut Pane, hitbox: &Hitbox, window: &Window| {
        let link = hitbox.is_hovered(window).then(|| pane.link_to_open(window.mouse_position(), window));
        std::mem::replace(&mut pane.hovered_link, link.flatten()) != pane.hovered_link
    };
    let is_on_link = pane.update(cx, |pane, _| {
        look(pane, hitbox, window);
        pane.hovered_link.is_some()
    });
    if is_on_link {
        window.set_cursor_style(gpui::CursorStyle::PointingHand, hitbox);
    }
    let (pane, hitbox) = (pane.clone(), hitbox.clone());
    // All moves in the window, to notice when the pointer leaves.
    window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
        if phase.capture() {
            pane.update(cx, |pane, cx| {
                if look(pane, &hitbox, window) {
                    cx.notify();
                }
            });
        }
    });
}

struct Painter {
    layout: BlocksLayout,
    metrics: Metrics,
    focused: bool,
}

/// Draws a short label and returns its width. `right` aligns it to end at the
/// given point.
pub fn label(
    text: impl Into<SharedString>,
    at: Point<Pixels>,
    right: bool,
    color: Hsla,
    metrics: &Metrics,
    window: &mut Window,
    cx: &mut App,
) -> Pixels {
    let text = text.into();
    let font = gpui::font(".SystemUIFont");
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let font_size = (metrics.font_size * 0.88).max(px(9.0));
    let shaped = window.text_system().shape_line(text, font_size, &[run], None);
    let width = shaped.width();
    let from = if right { point(at.x - width, at.y) } else { at };
    let _ = shaped.paint(from, metrics.line, TextAlign::Left, None, window, cx);
    width
}

impl Painter {
    fn paint(&mut self, pane: &Entity<Pane>, window: &mut Window, cx: &mut App) {
        if self.layout.drop {
            let tips = pane.update(cx, |pane, _| pane.shows_tips());
            let text = hsla(cx.global::<Settings>().ui.text);
            watermark::paint(self.layout.bounds, tips, text, &self.metrics, window, cx);
        }
        // A see-through window can't hide text under the bar of a long block,
        // so nothing is drawn there in the first place.
        let bar = self.layout.sticky_bar();
        let placed = std::mem::take(&mut self.layout.placed);
        let mut bounds = self.layout.bounds;
        if let Some(bar) = bar {
            bounds.origin.y += bar.size.height;
            bounds.size.height -= bar.size.height;
        }
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for block in &placed {
                if !self.layout.fullscreen && !self.layout.standard {
                    self.chrome(block, pane, window, cx);
                }
                self.output(block, pane, window, cx);
            }
        });
        if let (Some(bar), Some(first)) = (bar, placed.first()) {
            self.sticky(first, bar, pane, window, cx);
        }
        if !self.layout.fullscreen {
            self.scrollbar(pane, window, cx);
        }
        self.layout.placed = placed;
    }

    /// Everything around a block's output.
    fn chrome(&mut self, block: &Placed, pane: &Entity<Pane>, window: &mut Window, cx: &mut App) {
        let ui = cx.global::<Settings>().ui;
        let (selected, hovered) = {
            let pane = pane.read(cx);
            (pane.is_selected(block.id), pane.hovered_block == Some(block.id))
        };
        if selected {
            window.paint_quad(fill(block.bounds, selected_color(ui)));
        } else if hovered {
            window.paint_quad(fill(block.bounds, hover_color(ui)));
        }
        let rule = Bounds::new(block.bounds.origin, size(block.bounds.size.width, px(1.0)));
        window.paint_quad(fill(rule, hsla(ui.border).opacity(0.6)));

        let Some(header) = &block.header else { return };
        let running = block.outcome.is_none();
        let mut y = block.bounds.top() + px(TOP);
        if let Some(directory) = &header.directory {
            let at = point(block.grid.x, y - (self.metrics.line - px(DIRECTORY)) / 2.0 - px(2.0));
            label(directory.clone(), at, false, hsla(ui.muted), &self.metrics, window, cx);
            y += px(DIRECTORY);
        }

        self.status(block, y, pane, window, cx);
        self.command(header, point(block.grid.x, y), window, cx);
        let right = block.bounds.right() - (block.grid.x - block.bounds.left() - px(RAIL));
        let mut right = right;
        if hovered && !running {
            for (icon, action) in [("\u{f021}", BlockAction::Rerun), ("\u{f0c5}", BlockAction::CopyOutput)] {
                let bounds = Bounds::new(point(right - px(ACTION), y), size(px(ACTION), self.metrics.line));
                let over = bounds.contains(&window.mouse_position());
                let color = hsla(if over { ui.text } else { ui.muted });
                let at = point(bounds.left() + (px(ACTION) - self.metrics.cell) / 2.0, y);
                self.mono(icon, at, color, false, window, cx);
                self.layout.actions.push((bounds, block.id, action));
                right -= px(ACTION);
            }
            right -= px(8.0);
        }
        self.meta(block, point(right, y), window, cx);
    }

    /// The drop beside a command, which marks how it went.
    fn status(&self, block: &Placed, y: Pixels, pane: &Entity<Pane>, window: &mut Window, cx: &App) {
        let ui = cx.global::<Settings>().ui;
        let pane = pane.read(cx);
        let color = match block.outcome {
            Some(outcome) if outcome.exit != 0 => hsla(ui.error),
            None => hsla(ui.accent).opacity(if pane.blink { 1.0 } else { 0.45 }),
            _ if pane.is_selected(block.id) => hsla(ui.accent),
            _ => hsla(ui.faint),
        };
        drop(point(block.grid.x - px(RAIL) + px(4.0), y + self.metrics.line / 2.0), color, window);
    }

    fn meta(&self, block: &Placed, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let ui = cx.global::<Settings>().ui;
        let (time, exit) = match block.outcome {
            Some(outcome) => (outcome.duration, outcome.exit),
            None => (block.elapsed, 0),
        };
        let mut x = at.x;
        // Quick commands don't need a time next to them.
        if time >= Duration::from_millis(500) {
            x -=
                label(format_duration(time), point(x, at.y), true, hsla(ui.muted), &self.metrics, window, cx);
            x -= px(10.0);
        }
        if exit != 0 {
            let text = match exit {
                126 => "not executable".to_owned(),
                127 => "not found".to_owned(),
                130 => "stopped".to_owned(),
                code => format!("exit {code}"),
            };
            label(text, point(x, at.y), true, hsla(ui.error), &self.metrics, window, cx);
        }
    }

    fn command(&self, header: &Header, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let color = hsla(cx.global::<Settings>().ui.text);
        for (index, row) in header.wrapped.flow.rows.iter().enumerate() {
            let at = point(at.x, at.y + self.metrics.line * index as f32);
            let text = header.wrapped.command[row.start..row.end].replace('\t', " ");
            self.mono(&text, at, color, true, window, cx);
        }
    }

    fn mono(
        &self,
        text: &str,
        at: Point<Pixels>,
        color: Hsla,
        bold: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut font = self.metrics.font.clone();
        if bold {
            font.weight = FontWeight::BOLD;
        }
        let run = TextRun {
            len: text.len(),
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        paint::line(text.to_owned().into(), &[run], text.is_ascii(), at, &self.metrics, window, cx);
    }

    fn sticky(
        &self,
        block: &Placed,
        bar: Bounds<Pixels>,
        pane: &Entity<Pane>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(header) = &block.header else { return };
        let bounds = self.layout.bounds;
        let ui = cx.global::<Settings>().ui;
        window.paint_quad(fill(bar, hover_color(ui)));
        let rule = Bounds::new(point(bar.left(), bar.bottom() - px(1.0)), size(bar.size.width, px(1.0)));
        window.paint_quad(fill(rule, hsla(ui.border)));
        let at = point(block.grid.x, bar.top() + px(6.0));
        self.status(block, at.y, pane, window, cx);
        let first = &header.wrapped.flow.rows[0];
        let more = if header.wrapped.flow.rows.len() > 1 { " …" } else { "" };
        let text = format!("{}{more}", &header.wrapped.command[first.start..first.end]);
        self.mono(&text, at, hsla(ui.text), true, window, cx);
        let right = bounds.right() - (block.grid.x - bounds.left() - px(RAIL));
        self.meta(block, point(right, at.y), window, cx);
    }

    /// Drawn wider while the pointer is on it. Pane::mouse_down takes hold of
    /// it; the moves after that count anywhere in the window.
    fn scrollbar(&self, pane: &Entity<Pane>, window: &mut Window, cx: &mut App) {
        let Some(bar) = self.layout.scrollbar else { return };
        let (held, near, away) = {
            let pane = pane.read(cx);
            (pane.scroll_grip.is_some(), pane.near_scrollbar, pane.scroll > px(0.0))
        };
        let text = hsla(cx.global::<Settings>().ui.text);
        let wide = if held || near { 7.0 } else { 4.0 };
        let strong = match (held, near, away) {
            (true, ..) => 0.55,
            (_, true, _) => 0.42,
            (_, _, true) => 0.32,
            _ => 0.18,
        };
        let thumb = Bounds::new(
            point(bar.lane.right() - px(wide + 2.0), bar.thumb.top()),
            size(px(wide), bar.thumb.size.height),
        );
        window.paint_quad(fill(thumb, text.opacity(strong)).corner_radii(px(wide / 2.0)));

        let (moved, up) = (pane.clone(), pane.clone());
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if !phase.capture() {
                return;
            }
            let (grip, was_near) = (moved.read(cx).scroll_grip, moved.read(cx).near_scrollbar);
            if let Some(grip) = grip {
                moved.update(cx, |pane, cx| pane.scroll_to(bar.scroll_at(event.position.y, grip), cx));
            }
            // Text that is being selected can run under the bar.
            let near = bar.contains(event.position) && (grip.is_some() || event.pressed_button.is_none());
            if near != was_near {
                moved.update(cx, |pane, cx| {
                    pane.near_scrollbar = near;
                    cx.notify();
                });
            }
        });
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase.capture() && up.read(cx).scroll_grip.is_some() {
                up.update(cx, |pane, cx| {
                    pane.scroll_grip = None;
                    cx.notify();
                });
            }
        });
    }

    fn output(&self, block: &Placed, pane: &Entity<Pane>, window: &mut Window, cx: &mut App) {
        let view = &block.view;
        let row_at = |row: usize| point(block.grid.x, block.grid.y + self.metrics.line * row as f32);

        self.images(block, true, pane, window, cx);
        for (index, row) in view.rows.iter().enumerate() {
            paint::fills(row, row_at(view.first + index), &self.metrics, window);
        }
        let selected = match pane.read(cx).selection {
            Some(Selection::Text(text)) if text.block == block.id => Some(text.range()),
            // Blocks are marked as a whole, along with their commands.
            Some(Selection::All) if self.layout.fullscreen || self.layout.standard => {
                let end = Position { row: block.rows.max(1) - 1, col: self.layout.cols - 1 };
                Some((Position { row: 0, col: 0 }, end))
            }
            _ => None,
        };
        if let Some((from, to)) = selected {
            let color = hsla(cx.global::<Settings>().theme.selection);
            for (_, bounds) in self.rows_between(block, from, to) {
                window.paint_quad(fill(bounds, color));
            }
        }
        self.matches(block, pane, window, cx);
        window.paint_layer(|window| {
            for (index, row) in view.rows.iter().enumerate() {
                paint::text(row, row_at(view.first + index), &self.metrics, window, cx);
            }
        });
        self.link(block, pane, window, cx);
        self.images(block, false, pane, window, cx);
        if let Some(ghost) = pane.read(cx).line_ghost().map(str::to_owned) {
            self.ghost(block, &ghost, window, cx);
        }
        if block.outcome.is_none() && !pane.read(cx).shows_editor() {
            self.cursor(block, pane, window, cx);
        }
    }

    /// Draws a suggestion after the cursor of the shell's own prompt, where
    /// the shell would put the text.
    fn ghost(&self, block: &Placed, ghost: &str, window: &mut Window, cx: &mut App) {
        let Some(cursor) = block.view.cursor else { return };
        let color = faint_color(cx.global::<Settings>().ui);
        let before = usize::from(cursor.col);
        let text = format!("{}{ghost}", " ".repeat(before));
        for (index, row) in Flow::new(&text, usize::from(self.layout.cols)).rows.iter().enumerate() {
            let from = if index == 0 { before } else { 0 };
            let line = cursor.row + index;
            // It must not cover anything, such as a prompt on the right.
            let taken = line.checked_sub(block.view.first).and_then(|at| block.view.rows.get(at));
            let Some(taken) = taken else { return };
            let free = taken.first_used(from as u16).map_or(usize::from(self.layout.cols), usize::from);
            if index > 0 && free < usize::from(self.layout.cols) {
                return;
            }
            let shown = row.cells.iter().skip_while(|cell| cell.col < from);
            let shown: String = shown
                .take_while(|cell| cell.col + cell.width <= free)
                .map(|cell| &text[cell.byte..cell.byte + cell.len])
                .collect();
            let at = point(
                block.grid.x + self.metrics.cell * from as f32,
                block.grid.y + self.metrics.line * line as f32,
            );
            self.mono(&shown, at, color, false, window, cx);
        }
    }

    /// The part of each row in view that is between two cells, both included,
    /// with its place in the view.
    fn rows_between(&self, block: &Placed, from: Position, to: Position) -> Vec<(usize, Bounds<Pixels>)> {
        let (first, last) = (block.view.first, block.view.first + block.view.rows.len());
        let rows = from.row.max(first)..(to.row + 1).min(last);
        rows.map(|row| {
            let left = if row == from.row { from.col } else { 0 };
            let right = if row == to.row { to.col + 1 } else { self.layout.cols };
            let at = point(self.metrics.cell * f32::from(left), self.metrics.line * row as f32);
            let area = size(self.metrics.cell * f32::from(right.saturating_sub(left)), self.metrics.line);
            (row - first, Bounds::new(block.grid + at, area))
        })
        .collect()
    }

    /// Underlines the link that a click would open, in the colour of its text.
    fn link(&self, block: &Placed, pane: &Entity<Pane>, window: &mut Window, cx: &App) {
        let Some((id, link)) = &pane.read(cx).hovered_link else { return };
        if *id != block.id {
            return;
        }
        let text = cx.text_system();
        let font = text.resolve_font(&self.metrics.font);
        let size = self.metrics.font_size;
        // As GPUI measures text, for a line where it would put one.
        let (ascent, descent) = (text.ascent(font, size), text.descent(font, size).abs());
        let down = gpui::underline_y_offset(self.metrics.line, ascent, descent);
        for (row, bounds) in self.rows_between(block, link.from, link.to) {
            let col = if block.view.first + row == link.from.row { link.from.col } else { 0 };
            let runs = &block.view.rows[row].text;
            let run = runs.iter().find(|run| (run.col..run.col + run.cells).contains(&col));
            let color =
                run.map_or_else(|| hsla(cx.global::<Settings>().ui.text), |run| rgb_hsla(run.style.color));
            let style = UnderlineStyle { thickness: px(1.0), color: Some(color), wavy: false };
            window.paint_underline(bounds.origin + point(px(0.0), down), bounds.size.width, &style);
        }
    }

    /// Marks what the find bar found.
    fn matches(&self, block: &Placed, pane: &Entity<Pane>, window: &mut Window, cx: &mut App) {
        let Some(find) = &pane.read(cx).find else { return };
        let settings = cx.global::<Settings>();
        let (found, current) = (hsla(settings.theme.ansi[3]), hsla(settings.ui.accent));
        let (first, last) = (block.view.first, block.view.first + block.view.rows.len());
        for ((from, to), is_current) in find.in_rows(block.id, first, last) {
            for (_, bounds) in self.rows_between(block, from, to) {
                let color = if is_current { current.opacity(0.55) } else { found.opacity(0.26) };
                window.paint_quad(fill(bounds, color).corner_radii(px(3.0)));
                if is_current {
                    window.paint_quad(
                        gpui::outline(bounds, current, gpui::BorderStyle::Solid).corner_radii(px(3.0)),
                    );
                }
            }
        }
    }

    fn cursor(&self, block: &Placed, pane: &Entity<Pane>, window: &mut Window, cx: &mut App) {
        let Some(cursor) = block.view.cursor else { return };
        let settings = cx.global::<Settings>();
        let color = hsla(settings.theme.cursor);
        let configured = settings.config.terminal.cursor;
        let at = point(
            block.grid.x + self.metrics.cell * f32::from(cursor.col),
            block.grid.y + self.metrics.line * cursor.row as f32,
        );
        let composing = pane.read(cx).editor.text().to_owned();
        if !composing.is_empty() {
            // Text from an input method that the program hasn't received yet.
            let background = selected_color(cx.global::<Settings>().ui);
            let cells = Flow::new(&composing, 200).position(composing.len()).1;
            let area = size(self.metrics.cell * cells as f32, self.metrics.line);
            window.paint_quad(fill(Bounds::new(at, area), background));
            self.mono(&composing, at, color, false, window, cx);
            return;
        }
        if pane.read(cx).password {
            self.mono("\u{f023}", at, color, false, window, cx);
            return;
        }
        let cells = if cursor.wide { 2 } else { 1 };
        if !self.focused {
            let area = Bounds::new(at, size(self.metrics.cell * f32::from(cells), self.metrics.line));
            window.paint_quad(gpui::outline(area, color.opacity(0.6), gpui::BorderStyle::Solid));
            return;
        }
        if cursor.blinking && !pane.read(cx).cursor_visible(cx) {
            return;
        }
        // A program that picked a shape gets it; otherwise use the setting.
        let shape = match cursor.shape {
            CursorStyle::Bar => CursorShape::Bar,
            CursorStyle::Underline => CursorShape::Underline,
            CursorStyle::Block if self.layout.fullscreen => CursorShape::Block,
            _ => configured,
        };
        input::paint_cursor(shape, at, &self.metrics, cells, color, window);
    }

    fn images(&self, block: &Placed, below: bool, pane: &Entity<Pane>, window: &mut Window, cx: &mut App) {
        let view = &block.view;
        for image in view.images.iter().filter(|image| image.below_text == below) {
            let Some(data) = pane.update(cx, |pane, _| pane.texture(block.id, image)) else { continue };
            let (target, whole) = self.image_bounds(image, block);
            // The mask cuts the image to the part of the block in view.
            if let Err(error) = window.paint_image(target, whole, Corners::default(), data, 0, false) {
                log::error!("could not draw an image: {error}");
            }
        }
    }

    /// Where an image is drawn, and where all of it would be if only a part
    /// of it is shown.
    fn image_bounds(&self, image: &PlacedImage, block: &Placed) -> (Bounds<Pixels>, Bounds<Pixels>) {
        let (cell_width, cell_height) = self.metrics.device_cell();
        // The engine measures in whole device pixels per cell.
        let x = |value: f32| self.metrics.cell * (value / cell_width as f32);
        let y = |value: f32| self.metrics.line * (value / cell_height as f32);
        let origin = point(
            block.grid.x + x(image.x as f32),
            block.grid.y + self.metrics.line * block.view.first as f32 + y(image.y as f32),
        );
        let target = Bounds::new(origin, size(x(image.width as f32), y(image.height as f32)));
        let [sx, sy, sw, sh] = image.source.map(|value| value as f32);
        if sw == 0.0 || sh == 0.0 {
            return (target, target);
        }
        let (scale_x, scale_y) = (target.size.width / sw, target.size.height / sh);
        let whole = Bounds::new(
            point(origin.x - scale_x * sx, origin.y - scale_y * sy),
            size(scale_x * image.size[0] as f32, scale_y * image.size[1] as f32),
        );
        (target, whole)
    }
}

/// A falling drop, pointed at the top.
fn drop(at: Point<Pixels>, color: Hsla, window: &mut Window) {
    let offset = |x: f32, y: f32| at + point(px(x), px(y));
    let mut path = PathBuilder::fill();
    path.move_to(offset(0.0, -6.0));
    path.cubic_bezier_to(offset(3.4, 1.4), offset(0.8, -3.4), offset(3.4, -1.0));
    path.cubic_bezier_to(offset(0.0, 4.8), offset(3.4, 3.3), offset(1.9, 4.8));
    path.cubic_bezier_to(offset(-3.4, 1.4), offset(-1.9, 4.8), offset(-3.4, 3.3));
    path.cubic_bezier_to(offset(0.0, -6.0), offset(-3.4, -1.0), offset(-0.8, -3.4));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// Puts an image's pixels in the form GPUI draws.
pub fn render_image(pixels: screen::Pixels) -> Option<Arc<gpui::RenderImage>> {
    // GPUI reads these bytes as BGRA, which is how the engine gives them.
    let buffer = image::RgbaImage::from_raw(pixels.width, pixels.height, pixels.bgra)?;
    Some(Arc::new(gpui::RenderImage::new(vec![image::Frame::new(buffer)])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_naturally() {
        let format = |ms: u64| format_duration(Duration::from_millis(ms));
        assert_eq!(format(740), "740 ms");
        assert_eq!(format(3_420), "3.4 s");
        assert_eq!(format(125_000), "2 m 05 s");
        assert_eq!(format(3_720_000), "1 h 02 m");
    }
}
