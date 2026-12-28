//! One Ghostty terminal and the view of it that Rain draws.
//!
//! Rows are addressed from the top of the scrollback, so row 0 is the first
//! line a command printed.

use std::{
    ops::Range,
    sync::{Arc, Once},
};

use anyhow::Result;
use libghostty_vt::{
    RenderState, Terminal,
    alloc::Allocator,
    color::{Palette, Rgb},
    effect,
    fmt::{Format, Formatter},
    grid_ref::GridRef,
    kitty::graphics::ImageFormat,
    mode::Mode,
    point::{Coordinate, Point},
    render::{CellIterator, Dirty, ImageIterator, ImageLayer, Overscan, RowIterator},
    report::{ColorScheme, SizeReportSize},
    screen::CellWide,
    search::{MatchBuffer, Search},
    selection::Selection,
    snapshot::Decoder,
    style::{StyleColor, Underline},
    terminal::{CompressionActivity, CompressionMode, CompressionResult, CursorStyle, ScrollViewport},
};

/// The memory pictures may take up, in one screen and in a whole session.
pub const IMAGE_BYTES: u64 = 256 * 1024 * 1024;
/// Name of the terminfo entry programs see.
pub const TERMINFO_NAME: &str = "xterm-ghostty";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    /// Cell size in device pixels, which is what image protocols work in.
    pub cell_width: u32,
    pub cell_height: u32,
}

/// The colours a terminal starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Colors {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// The 16 ANSI colours. The rest of the 256 are Ghostty's defaults.
    pub ansi: [Rgb; 16],
}

impl Colors {
    pub fn is_dark(&self) -> bool {
        self.background.perceived_luminance() <= 0.5
    }
}

/// Something a program asked for that the terminal can't do by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Bell,
    Title(String),
    CopyToClipboard(String),
    Notify { title: String, body: String },
}

#[derive(Default)]
struct Handler {
    replies: Vec<u8>,
    requests: Vec<Request>,
    size: Option<Size>,
    dark: bool,
    /// Inside a synchronized update, so the grid shouldn't be drawn yet.
    held: bool,
}

type Term<'a> = Terminal<'a>;

impl effect::OnPtyWrite for Handler {
    fn on_pty_write<'t>(&mut self, _: &'t Term<'_>, data: &'t [u8]) {
        self.replies.extend_from_slice(data);
    }
}
impl effect::OnBell for Handler {
    fn on_bell(&mut self, _: &Term<'_>) {
        if !self.requests.contains(&Request::Bell) {
            self.requests.push(Request::Bell);
        }
    }
}
impl effect::OnTitleChanged for Handler {
    fn on_title_changed(&mut self, terminal: &Term<'_>) {
        if let Ok(title) = terminal.title() {
            self.requests.push(Request::Title(String::from_utf8_lossy(title).into_owned()));
        }
    }
}
impl effect::OnXtversion for Handler {
    fn on_xtversion<'t>(&mut self, _: &'t Term<'_>) -> Option<&'t [u8]> {
        Some(concat!("rain ", env!("CARGO_PKG_VERSION")).as_bytes())
    }
}
impl effect::OnSize for Handler {
    fn on_size(&mut self, _: &Term<'_>) -> Option<SizeReportSize> {
        self.size.map(|size| SizeReportSize {
            rows: size.rows,
            columns: size.cols,
            cell_width: size.cell_width,
            cell_height: size.cell_height,
        })
    }
}
impl effect::OnColorScheme for Handler {
    fn on_color_scheme(&mut self, _: &Term<'_>) -> Option<ColorScheme> {
        Some(if self.dark { ColorScheme::Dark } else { ColorScheme::Light })
    }
}
impl effect::OnDeviceAttributes for Handler {
    fn on_device_attributes(&mut self, _: &Term<'_>) -> Option<effect::DeviceAttributes> {
        use effect::{ConformanceLevel, DeviceAttributeFeature as Feature, DeviceType};
        // Sixel is real here: Rain decodes it before Ghostty sees it.
        const FEATURES: [Feature; 3] = [Feature::SIXEL, Feature::ANSI_COLOR, Feature::CLIPBOARD];
        Some(effect::DeviceAttributes {
            primary: effect::PrimaryDeviceAttributes::new(ConformanceLevel::VT220, &FEATURES),
            secondary: effect::SecondaryDeviceAttributes {
                device_type: DeviceType::VT220,
                firmware_version: 0,
                rom_cartridge: 0,
            },
            tertiary: effect::TertiaryDeviceAttributes::default(),
        })
    }
}
impl effect::OnClipboardWrite for Handler {
    fn on_clipboard_write<'t>(
        &mut self,
        _: &'t Term<'_>,
        write: effect::ClipboardWrite<'t>,
    ) -> effect::Replied {
        for content in write.contents() {
            let is_text = content.mime.is_empty() || content.mime.starts_with(b"text/plain");
            if is_text && let Ok(text) = std::str::from_utf8(content.data) {
                self.requests.push(Request::CopyToClipboard(text.to_owned()));
                break;
            }
        }
        write.reply(Ok(())).finish()
    }
}
impl effect::OnDesktopNotification for Handler {
    fn on_desktop_notification<'t>(
        &mut self,
        _: &'t Term<'_>,
        notification: effect::DesktopNotification<'t>,
    ) {
        self.requests.push(Request::Notify {
            title: String::from_utf8_lossy(notification.title()).into_owned(),
            body: String::from_utf8_lossy(notification.body()).into_owned(),
        });
    }
}
impl effect::OnRenderHold for Handler {
    fn on_render_hold(&mut self, _: &Term<'_>, held: bool) {
        self.held = held;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunStyle {
    pub color: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: Option<Underline>,
    pub underline_color: Option<Rgb>,
    pub strikethrough: bool,
}

/// Neighbouring cells that share a style and can be shaped together. Each
/// character in a multi-cell run is exactly one cell wide.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRun {
    pub col: u16,
    pub cells: u16,
    pub text: String,
    pub style: RunStyle,
}

/// A character Rain draws as geometry so it meets its neighbours exactly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sprite {
    pub col: u16,
    pub ch: char,
    pub color: Rgb,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fill {
    pub col: u16,
    pub cells: u16,
    pub color: Rgb,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub text: Vec<TextRun>,
    pub sprites: Vec<Sprite>,
    pub fills: Vec<Fill>,
}

impl Row {
    /// The first column from `from` on with something in it.
    pub fn first_used(&self, from: u16) -> Option<u16> {
        let text = self.text.iter().map(|run| (run.col, run.cells));
        let sprites = self.sprites.iter().map(|sprite| (sprite.col, 1));
        let fills = self.fills.iter().map(|fill| (fill.col, fill.cells));
        let used = text.chain(sprites).chain(fills).filter(|(col, cells)| col + cells > from);
        used.map(|(col, _)| col.max(from)).min()
    }

    fn is_blank(&self) -> bool {
        self.text.is_empty() && self.sprites.is_empty() && self.fills.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cursor {
    pub col: u16,
    /// Row from the top of the scrollback.
    pub row: usize,
    pub shape: CursorStyle,
    pub blinking: bool,
    pub wide: bool,
}

/// Decoded pixels in BGRA order, ready for the GPU.
#[derive(Debug)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct PlacedImage {
    /// Changes whenever the pixels do. [`Screen::pixels`] reads them.
    pub key: (u32, u64),
    /// Width and height of the whole image.
    pub size: [u32; 2],
    /// Position in device pixels from the top left of the first viewed row.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Part of the image to show: x, y, width, height.
    pub source: [u32; 4],
    pub below_text: bool,
    pub z: i32,
}

#[derive(Debug, Clone, Default)]
pub struct View {
    /// Row number of `rows[0]`.
    pub first: usize,
    pub rows: Vec<Arc<Row>>,
    pub cursor: Option<Cursor>,
    pub images: Vec<PlacedImage>,
}

/// A position in a screen: row from the top of the scrollback, and column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    pub row: usize,
    pub col: u16,
}

/// A link in the text, with its first and last cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub address: String,
    pub from: Position,
    pub to: Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectBy {
    Word,
    Line,
}

/// Ghostty's objects for a screen, and what has been read from them.
struct Live {
    terminal: Terminal<'static>,
    render: RenderState<'static>,
    row_iter: RowIterator<'static>,
    cell_iter: CellIterator<'static>,
    image_iter: ImageIterator<'static>,
    /// Rows of the current viewport, kept while Ghostty reports them clean.
    cache: Vec<Arc<Row>>,
    /// How many of them are above the viewport.
    above: usize,
    /// The state of the scrollback in which there was nothing left to pack.
    packed: Option<CompressionActivity>,
}

/// Rows above the last screenful that are read along with it, so that a view
/// which starts a little higher doesn't have to move the viewport.
const ABOVE: u16 = 2;

enum State {
    Awake(Box<Live>),
    /// A compressed snapshot. A terminal takes hundreds of kilobytes however
    /// little is on it; this takes one or two.
    Asleep(Vec<u8>),
}

pub struct Screen {
    state: State,
    size: Size,
    colors: Colors,
    scrollback_lines: usize,
    used_rows: Option<usize>,
    version: u64,
    dropped: usize,
    /// What pictures take up, as of a state of the engine's image storage.
    images: (u64, u64),
    image_limit: u64,
}

/// Cells in one of the engine's pages, which it drops as a whole. Measured
/// with libghostty-vt 1.1.
const PAGE_CELLS: usize = 48_000;

/// Sets how many rows are kept, at the least, after they scroll off the top.
fn limit(terminal: &mut Terminal<'static>, lines: usize, cols: u16) -> Result<()> {
    // At its limit, the engine drops a page and is that much below it.
    let lines = if lines == 0 { 0 } else { lines + PAGE_CELLS / usize::from(cols.max(1)) + 1 };
    // The widest rows take about half of this, so the bytes never count first.
    terminal.set_scrollback_max_bytes(Some(lines.saturating_mul(8 * 1024)))?;
    terminal.set_scrollback_max_lines(Some(lines))?;
    Ok(())
}

fn install_png_decoder() {
    static ONCE: Once = Once::new();
    static DECODER: libghostty_vt::sys::RustPngDecoder = libghostty_vt::sys::RustPngDecoder::new();
    ONCE.call_once(|| {
        if let Err(error) = libghostty_vt::sys::PNG_DECODER.install(&DECODER) {
            log::error!("PNG images won't display: {error}");
        }
    });
}

impl Live {
    fn new(
        mut terminal: Terminal<'static>,
        size: Size,
        colors: &Colors,
        scrollback_lines: usize,
        image_limit: u64,
    ) -> Result<Self> {
        limit(&mut terminal, scrollback_lines, size.cols)?;
        terminal.set_terminfo_name(Some(TERMINFO_NAME.as_bytes()))?;
        terminal.set_kitty_image_storage_limit(Some(image_limit))?;
        terminal.set_kitty_apc_max_bytes(Some(128 * 1024 * 1024))?;
        // `kitten icat` and yazi send local images as files.
        terminal.allow_kitty_image_from_file(true)?;
        terminal.set_kitty_image_temp_file_dir(Some(std::env::temp_dir().as_path()))?;
        terminal.allow_kitty_image_from_shared_mem(Some(true))?;
        // Programs that care about grapheme clusters ask for this anyway, and
        // it keeps emoji sequences in one cell run.
        terminal.set_default_mode(Mode::GRAPHEME_CLUSTER, true)?;
        // Whether it really blinks is up to Rain's settings.
        terminal.enable_default_cursor_blink(true)?;
        let handler = Handler { size: Some(size), dark: colors.is_dark(), ..Default::default() };
        terminal
            .register_effects(handler)?
            .with_on_pty_write()?
            .with_on_bell()?
            .with_on_title_changed()?
            .with_on_xtversion()?
            .with_on_size()?
            .with_on_color_scheme()?
            .with_on_device_attributes()?
            .with_on_clipboard_write()?
            .with_on_desktop_notification()?
            .with_on_render_hold()?;
        let mut live = Self {
            terminal,
            render: RenderState::new()?,
            row_iter: RowIterator::new()?,
            cell_iter: CellIterator::new()?,
            image_iter: ImageIterator::new()?,
            cache: Vec::new(),
            above: 0,
            packed: None,
        };
        // Scrolling by pixels can show part of a row at both ends, which is one
        // or two more than the terminal has.
        live.render.set_overscan(Some(Overscan { above: ABOVE as _, below: 2 }))?;
        live.apply_colors(colors)?;
        Ok(live)
    }

    fn apply_colors(&mut self, colors: &Colors) -> Result<()> {
        let mut palette = Palette::default();
        palette.0[..16].copy_from_slice(&colors.ansi);
        self.terminal.set_default_fg_color(Some(colors.foreground))?;
        self.terminal.set_default_bg_color(Some(colors.background))?;
        self.terminal.set_default_cursor_color(Some(colors.cursor))?;
        self.terminal.set_default_color_palette(Some(palette))?;
        self.cache.clear();
        Ok(())
    }

    fn handler(&mut self) -> &mut Handler {
        self.terminal.effect_handler_mut::<Handler>().expect("registered in Live::new")
    }

    fn scrollback_rows(&self) -> usize {
        self.terminal.scrollback_rows().unwrap_or(0)
    }

    fn measure(&mut self, size: Size) -> Result<usize> {
        self.terminal.scroll_viewport(ScrollViewport::Bottom)?;
        self.refresh()?;
        let scrollback = self.scrollback_rows();
        let text = self.cache[self.above..].iter().rposition(|row| !row.is_blank()).map_or(0, |row| row + 1);

        let snapshot = self.render.update(&self.terminal)?;
        let mut images = self.image_iter.update(&snapshot)?;
        let mut bottom = 0i64;
        while let Some(image) = images.next() {
            let top = i64::from(image.viewport_row()?) * i64::from(size.cell_height)
                + i64::from(image.cell_offset_y()?);
            bottom = bottom.max(top + i64::from(image.pixel_height()?));
        }
        let images = (bottom as f64 / f64::from(size.cell_height.max(1))).ceil() as usize;

        let used = text.max(images.min(usize::from(size.rows)));
        Ok(if used == 0 && scrollback == 0 { 0 } else { scrollback + used })
    }

    /// Copies what changed in the current viewport into `cache`.
    fn refresh(&mut self) -> Result<()> {
        let snapshot = self.render.update(&self.terminal)?;
        let dirty = snapshot.dirty()?;
        let overscan = snapshot.overscan()?;
        self.above = usize::from(overscan.above);
        let height = self.above + usize::from(snapshot.rows()?) + usize::from(overscan.below);
        let rebuild = self.cache.len() != height || dirty == Dirty::Full;
        if !rebuild && dirty == Dirty::Clean {
            return Ok(());
        }
        let colors = snapshot.colors()?;
        self.cache.resize_with(height, Arc::default);
        let mut rows = self.row_iter.update(&snapshot)?;
        let mut y = 0;
        while let Some(row) = rows.next() {
            if y >= height {
                break;
            }
            if rebuild || row.dirty()? {
                let mut cells = self.cell_iter.update(row)?;
                self.cache[y] = Arc::new(build_row(&mut cells, &colors)?);
                row.set_dirty(false)?;
            }
            y += 1;
        }
        snapshot.clean()?;
        Ok(())
    }

    /// Reads up to `count` rows starting at row `first`.
    fn view(&mut self, size: Size, first: usize, count: usize) -> Result<View> {
        // The viewport can't start below the active area, so the rows asked
        // for may begin partway down it.
        let scrollback = self.scrollback_rows();
        let top = if first + usize::from(ABOVE) >= scrollback { scrollback } else { first };
        if top == scrollback {
            self.terminal.scroll_viewport(ScrollViewport::Bottom)?;
        } else {
            self.terminal.scroll_viewport(ScrollViewport::Row(top))?;
        }
        self.refresh()?;
        let skip = first + self.above - top;
        let rows = self.cache.iter().skip(skip).take(count).cloned().collect();

        let snapshot = self.render.update(&self.terminal)?;
        let cursor = snapshot.cursor()?;
        let cursor = cursor.viewport.filter(|_| cursor.visible).map(|at| Cursor {
            col: at.x.saturating_sub(u16::from(at.at_wide_tail)),
            row: top + usize::from(at.y),
            shape: cursor.visual_style,
            blinking: cursor.blinking,
            wide: at.at_wide_tail,
        });

        let mut images = Vec::new();
        let mut placements = self.image_iter.update(&snapshot)?;
        while let Some(placement) = placements.next() {
            let key = (placement.image_id()?, placement.image_generation()?);
            let graphics = self.terminal.kitty_graphics()?;
            let Some(image) = graphics.image(key.0) else { continue };
            let whole = [image.width()?, image.height()?];
            let cell = (size.cell_width as i32, size.cell_height as i32);
            images.push(PlacedImage {
                key,
                size: whole,
                x: placement.viewport_col()? * cell.0 + placement.cell_offset_x()? as i32,
                y: (placement.viewport_row()? + top as i32 - first as i32) * cell.1
                    + placement.cell_offset_y()? as i32,
                width: placement.pixel_width()?,
                height: placement.pixel_height()?,
                source: [
                    placement.source_x()?,
                    placement.source_y()?,
                    placement.source_width()?,
                    placement.source_height()?,
                ],
                below_text: placement.layer()? != ImageLayer::AboveText,
                z: placement.z()?,
            });
        }
        images.sort_by_key(|image| image.z);
        Ok(View { first, rows, cursor, images })
    }
}

impl Screen {
    pub fn new(size: Size, colors: &Colors, scrollback_lines: usize) -> Result<Self> {
        install_png_decoder();
        // Rust's allocator, because the app has one that suits pictures.
        let mut terminal = Terminal::new_in(&Allocator::GLOBAL, size.cols, size.rows)?;
        terminal.resize(size.cols, size.rows, size.cell_width, size.cell_height)?;
        terminal.set_mode(Mode::GRAPHEME_CLUSTER, true)?;
        let mut live = Live::new(terminal, size, colors, scrollback_lines, IMAGE_BYTES)?;
        // The default cursor only takes effect with a reset.
        live.terminal.vt_write(b"\x1b[0 q");
        Ok(Self {
            state: State::Awake(Box::new(live)),
            size,
            colors: colors.clone(),
            scrollback_lines,
            used_rows: None,
            version: 0,
            dropped: 0,
            images: (0, 0),
            image_limit: IMAGE_BYTES,
        })
    }

    /// Packs a finished screen away until it is needed again. Its height stays
    /// known, so it can be laid out without waking it.
    pub fn sleep(&mut self) {
        // Measure first; nothing can be measured asleep.
        self.content_rows(false);
        let pictures = self.image_bytes() > 0;
        let State::Awake(live) = &mut self.state else { return };
        match live.terminal.encode_snapshot_alloc(Some(&Allocator::GLOBAL)) {
            Ok(Some(snapshot)) => {
                let packed = lz4_flex::compress_prepend_size(&snapshot);
                self.images = (0, if pictures { packed.len() as u64 } else { 0 });
                self.state = State::Asleep(packed);
            }
            Ok(None) => {}
            Err(error) => log::warn!("could not pack a screen away: {error}"),
        }
    }

    /// Packs some of what has scrolled off the top, which the engine unpacks
    /// when it is needed. Returns whether there is more to do.
    pub fn pack(&mut self) -> bool {
        let State::Awake(live) = &mut self.state else { return false };
        let Ok(now) = live.terminal.compression_activity() else { return false };
        if live.packed == Some(now) {
            return false;
        }
        let more =
            matches!(live.terminal.compress(CompressionMode::Incremental), Ok(CompressionResult::Pending));
        if !more {
            live.packed = live.terminal.compression_activity().ok();
        }
        more
    }

    pub fn is_asleep(&self) -> bool {
        matches!(self.state, State::Asleep(_))
    }

    fn wake(&self, packed: &[u8]) -> Result<Live> {
        let terminal = unpack(packed, self.image_limit)?;
        Live::new(terminal, self.size, &self.colors, self.scrollback_lines, self.image_limit)
    }

    fn live(&mut self) -> &mut Live {
        if let State::Asleep(packed) = &self.state {
            let live = self.wake(packed).or_else(|error| {
                log::error!("a block's output was lost: {error:#}");
                let terminal = Terminal::new(self.size.cols, self.size.rows)?;
                Live::new(terminal, self.size, &self.colors, self.scrollback_lines, self.image_limit)
            });
            self.state = State::Awake(Box::new(live.expect("an empty terminal can be made")));
        }
        match &mut self.state {
            State::Awake(live) => live,
            State::Asleep(_) => unreachable!("woken above"),
        }
    }

    /// The terminal, unless the screen is asleep. Running programs never are.
    pub fn terminal(&self) -> Option<&Terminal<'static>> {
        match &self.state {
            State::Awake(live) => Some(&live.terminal),
            State::Asleep(_) => None,
        }
    }

    pub fn set_colors(&mut self, colors: &Colors) -> Result<()> {
        if self.colors != *colors {
            self.colors = colors.clone();
            // A sleeping screen gets them when it wakes.
            if let State::Awake(live) = &mut self.state {
                live.handler().dark = colors.is_dark();
                live.apply_colors(colors)?;
            }
        }
        Ok(())
    }

    pub fn write(&mut self, bytes: &[u8]) {
        self.change(|terminal| terminal.vt_write(bytes));
    }

    pub fn set_scrollback_lines(&mut self, lines: usize) -> Result<()> {
        if self.scrollback_lines == lines {
            return Ok(());
        }
        self.scrollback_lines = lines;
        let (mut result, cols) = (Ok(()), self.size.cols);
        self.change(|terminal| result = limit(terminal, lines, cols));
        result
    }

    /// Changes the terminal and counts the rows that are dropped at the top.
    fn change(&mut self, act: impl FnOnce(&mut Terminal<'static>)) {
        let live = self.live();
        let row = live.scrollback_rows() + usize::from(live.terminal.cursor_y().unwrap_or(0));
        // The row with the cursor moves up by as many.
        let followed = (live.scrollback_rows() > 0)
            .then(|| {
                let y = u32::from(live.terminal.cursor_y().ok()?);
                live.terminal.track_grid_ref(Point::Active(Coordinate { x: 0, y })).ok()
            })
            .flatten();
        act(&mut live.terminal);
        if let Some(followed) = followed {
            let now = followed.point(libghostty_vt::point::Space::Screen).ok().flatten();
            // Without an answer, it was dropped along with all above it.
            self.dropped += now.map_or(row + 1, |now| row.saturating_sub(now.y as usize));
        }
        self.used_rows = None;
        self.version += 1;
    }

    /// Rows dropped from the top so far. Positions from before a row was
    /// dropped are too high by one.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Bytes the terminal wants to send back to the program.
    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.live().handler().replies)
    }

    pub fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.live().handler().requests)
    }

    /// Whether a program is in the middle of a synchronized update.
    pub fn is_held(&mut self) -> bool {
        self.live().handler().held
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn resize(&mut self, size: Size) -> Result<()> {
        if self.size != size {
            // Wake at the old size, which is what the snapshot has.
            self.live();
            self.size = size;
            let lines = self.scrollback_lines;
            let live = self.live();
            live.handler().size = Some(size);
            live.cache.clear();
            live.terminal.resize(size.cols, size.rows, size.cell_width, size.cell_height)?;
            limit(&mut live.terminal, lines, size.cols)?;
            self.used_rows = None;
            self.version += 1;
        }
        Ok(())
    }

    /// Rows that have scrolled off the top of the screen.
    pub fn scrollback_rows(&mut self) -> usize {
        self.live().scrollback_rows()
    }

    /// Whether a full-screen program such as vim is running.
    pub fn is_alternate(&self) -> bool {
        matches!(
            self.terminal().map(Terminal::active_screen),
            Some(Ok(libghostty_vt::screen::Screen::Alternate))
        )
    }

    pub fn wants_mouse(&self) -> bool {
        self.terminal().is_some_and(|terminal| terminal.is_mouse_tracking().unwrap_or(false))
    }

    /// Whether a program asked to get every key as an escape code, even ones
    /// that type text.
    pub fn wants_every_key(&self) -> bool {
        let flags = self.terminal().and_then(|terminal| terminal.kitty_keyboard_flags().ok());
        flags.is_some_and(|flags| flags.contains(libghostty_vt::key::KittyKeyFlags::REPORT_ALL))
    }

    /// Whether a program understands more keys than old terminals had.
    pub fn knows_every_key(&self) -> bool {
        let flags = self.terminal().and_then(|terminal| terminal.kitty_keyboard_flags().ok());
        flags.is_some_and(|flags| !flags.is_empty())
    }

    pub fn mode(&self, mode: Mode) -> bool {
        self.terminal().is_some_and(|terminal| terminal.mode(mode).unwrap_or(false))
    }

    /// Column the cursor is in.
    pub fn cursor_col(&self) -> u16 {
        self.terminal().and_then(|terminal| terminal.cursor_x().ok()).unwrap_or(0)
    }

    /// Where the cursor is, counting rows from the top of the scrollback.
    pub fn cursor(&mut self) -> Position {
        let live = self.live();
        let row = usize::from(live.terminal.cursor_y().unwrap_or(0));
        Position { row: live.scrollback_rows() + row, col: live.terminal.cursor_x().unwrap_or(0) }
    }

    /// The text typed from `start` on, and the cursor's place in it. Wrapped
    /// rows are joined.
    pub fn typed_from(&mut self, start: Position) -> Option<(String, usize)> {
        let (cursor, cols) = (self.cursor(), usize::from(self.size.cols));
        let cells = |to: Position| {
            (to.row * cols + usize::from(to.col)).checked_sub(start.row * cols + usize::from(start.col))
        };
        let before = cells(cursor)?;
        let at = |cells: usize| {
            let cells = start.row * cols + usize::from(start.col) + cells;
            Position { row: cells / cols, col: (cells % cols) as u16 }
        };
        let mut text = if before == 0 { String::new() } else { self.text(start, at(before - 1)).ok()? };
        // Spaces at the end are left out of the screen's text.
        let width = unicode_width::UnicodeWidthStr::width(text.as_str());
        text.extend(std::iter::repeat_n(' ', before.saturating_sub(width)));
        let typed = text.len();
        let last = self.content_rows(false).max(cursor.row + 1) - 1;
        let end = Position { row: last, col: self.size.cols - 1 };
        text.push_str(self.text(cursor, end).ok()?.trim_end());
        Some((text, typed))
    }

    /// Number of rows with something on them, counting from the top of the
    /// scrollback. `with_cursor` also counts the row the cursor is on.
    pub fn content_rows(&mut self, with_cursor: bool) -> usize {
        let used = match self.used_rows {
            Some(used) => used,
            None => {
                let size = self.size;
                let used = self.live().measure(size).unwrap_or_else(|error| {
                    log::error!("could not measure a screen: {error}");
                    0
                });
                self.used_rows = Some(used);
                used
            }
        };
        if with_cursor {
            let live = self.live();
            let row = usize::from(live.terminal.cursor_y().unwrap_or(0));
            used.max(live.scrollback_rows() + row + 1)
        } else {
            used
        }
    }

    /// Reads up to `count` rows starting at row `first`.
    pub fn view(&mut self, first: usize, count: usize) -> Result<View> {
        let size = self.size;
        self.live().view(size, first, count)
    }

    /// Advances animated images. Returns when the next frame is due.
    pub fn tick_images(&mut self, now_ms: u64) -> Option<u64> {
        self.live().terminal.kitty_graphics().ok()?.tick_animation(now_ms).ok()?
    }

    /// Reads an image that is on the screen, unless it is still being sent.
    pub fn pixels(&mut self, image: &PlacedImage) -> Option<Pixels> {
        read_pixels(&self.live().terminal.kitty_graphics().ok()?.image(image.key.0)?)
    }

    /// The memory pictures take up here. Those of a sleeping screen are packed.
    pub fn image_bytes(&mut self) -> u64 {
        let State::Awake(live) = &self.state else { return self.images.1 };
        // Adding it up takes a look at every page, so only do it after a change.
        let changed = live.terminal.kitty_graphics().and_then(|graphics| graphics.generation()).unwrap_or(0);
        if self.images.0 != changed {
            let bytes = live.terminal.memory_usage();
            let bytes = bytes.map_or(0, |usage| usage.primary.image_bytes + usage.alternate.image_bytes);
            self.images = (changed, bytes);
        }
        self.images.1
    }

    /// Forgets the pictures of a finished screen. The rows they were on stay,
    /// so nothing moves.
    pub fn drop_images(&mut self) {
        let (rows, asleep) = (self.content_rows(false), self.is_asleep());
        self.image_limit = 0;
        if let Err(error) = self.live().terminal.set_kitty_image_storage_limit(Some(0)) {
            log::error!("could not drop pictures: {error}");
        }
        self.used_rows = Some(rows);
        if asleep {
            self.sleep();
        }
    }

    /// Plain text between two positions, both included.
    pub fn text(&mut self, from: Position, to: Position) -> Result<String> {
        let (from, to) = (from.min(to), from.max(to));
        let last = self.size.cols - 1;
        let point = |at: Position| Point::Screen(Coordinate { x: at.col.min(last), y: at.row as u32 });
        let terminal = &self.live().terminal;
        let start = terminal.grid_ref(point(from))?;
        let end = terminal.grid_ref(point(to))?;
        format_text(terminal, Some(Selection::new(terminal, start, end, false)))
    }

    /// Everything on the screen and in its scrollback as plain text. A sleeping
    /// screen stays asleep.
    pub fn all_text(&self) -> Result<String> {
        match &self.state {
            State::Awake(live) => format_text(&live.terminal, None),
            State::Asleep(packed) => format_text(&unpack(packed, 0)?, None),
        }
    }

    /// Changes whenever text may have moved, so positions can be checked for
    /// being out of date.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Finds text, ignoring the case of ASCII letters. Gives the first and last
    /// cell of each match from top to bottom. A sleeping screen stays asleep.
    pub fn find(&mut self, needle: &str) -> Result<Vec<(Position, Position)>> {
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        match &mut self.state {
            State::Awake(live) => find(&mut live.terminal, needle),
            State::Asleep(packed) => find(&mut unpack(packed, 0)?, needle),
        }
    }

    /// Expands a position to the word or line around it.
    pub fn expand(&mut self, at: Position, by: SelectBy) -> Option<(Position, Position)> {
        let terminal = &self.live().terminal;
        let point = Point::Screen(Coordinate { x: at.col, y: at.row as u32 });
        let cell = terminal.grid_ref(point).ok()?;
        let selection = match by {
            SelectBy::Word => terminal.select_word(cell).finish(),
            SelectBy::Line => terminal.select_line(cell).finish(),
        }
        .ok()??;
        let position = |cell| {
            let at = terminal.point_from_grid_ref(cell, libghostty_vt::point::Space::Screen).ok()??;
            Some(Position { row: at.y as usize, col: at.x })
        };
        Some((position(selection.start())?, position(selection.end())?))
    }

    /// The link under a cell: an OSC 8 hyperlink, or a URL in the text.
    pub fn link_at(&mut self, at: Position) -> Option<Link> {
        let cols = self.size.cols;
        let cells = Cells { terminal: &self.live().terminal, cols };
        if let Some(address) = cells.hyperlink(at) {
            let (before, after) =
                cells.around(at, |at| (cells.hyperlink(at).as_ref() == Some(&address)).then_some(()));
            let from = before.last().map_or(at, |(at, ())| *at);
            let to = after.last().map_or(at, |(at, ())| *at);
            return Some(Link { address, from, to });
        }
        let in_url = |at| cells.text(at).filter(|text| text.is_none_or(is_in_url));
        let here = in_url(at)?;
        let (mut found, after) = cells.around(at, in_url);
        found.reverse();
        let index = found.len();
        found.push((at, here));
        found.extend(after);
        // The second half of a wide character has no text of its own.
        let pointed = found[..=index].iter().filter(|(_, text)| text.is_some()).count().checked_sub(1)?;
        let (places, word): (Vec<Position>, Vec<char>) =
            found.into_iter().filter_map(|(at, text)| Some((at, text?))).unzip();
        let url = url_in(&word).filter(|url| url.contains(&pointed))?;
        let (from, last) = (places[url.start], places[url.end - 1]);
        let to = if cells.is_wide(last) { Position { col: last.col + 1, ..last } } else { last };
        Some(Link { address: word[url].iter().collect(), from, to })
    }
}

/// Longer links are cut off, so that a file on one line can't hold Rain up.
const LONGEST_LINK: usize = 4096;

/// Goes from cell to cell, along with the lines that didn't fit in a row.
struct Cells<'a> {
    terminal: &'a Terminal<'static>,
    cols: u16,
}

impl Cells<'_> {
    fn cell(&self, at: Position) -> Option<GridRef<'_>> {
        self.terminal.grid_ref(Point::Screen(Coordinate { x: at.col, y: at.row as u32 })).ok()
    }

    /// The character in a cell. Some cells only belong to a wide character
    /// beside them, and empty ones are `None`.
    fn text(&self, at: Position) -> Option<Option<char>> {
        let cell = self.cell(at)?.cell().ok()?;
        match cell.wide().ok()? {
            CellWide::SpacerTail | CellWide::SpacerHead => Some(None),
            _ => cell.codepoint().ok().filter(|ch| *ch != '\0').map(Some),
        }
    }

    fn is_wide(&self, at: Position) -> bool {
        self.cell(at).and_then(|cell| cell.cell().ok()?.wide().ok()) == Some(CellWide::Wide)
    }

    fn hyperlink(&self, at: Position) -> Option<String> {
        let cell = self.cell(at)?;
        if !cell.cell().ok()?.has_hyperlink().ok()? {
            return None;
        }
        let mut buffer = vec![0u8; LONGEST_LINK];
        let len = cell.hyperlink_uri(&mut buffer).ok().filter(|len| *len > 0)?;
        buffer.truncate(len);
        String::from_utf8(buffer).ok()
    }

    fn before(&self, at: Position) -> Option<Position> {
        if at.col > 0 {
            return Some(Position { col: at.col - 1, ..at });
        }
        let continues = self.cell(at)?.row().ok()?.is_wrap_continuation().ok()?;
        continues.then_some(Position { row: at.row.checked_sub(1)?, col: self.cols - 1 })
    }

    fn after(&self, at: Position) -> Option<Position> {
        if at.col + 1 < self.cols {
            return Some(Position { col: at.col + 1, ..at });
        }
        let continues = self.cell(at)?.row().ok()?.is_wrapped().ok()?;
        continues.then_some(Position { row: at.row + 1, col: 0 })
    }

    /// The neighbours of a cell on both sides, nearest first, for as long as
    /// `keep` has something for them.
    #[allow(clippy::type_complexity)]
    fn around<T>(
        &self,
        at: Position,
        keep: impl Fn(Position) -> Option<T>,
    ) -> (Vec<(Position, T)>, Vec<(Position, T)>) {
        let walk = |step: &dyn Fn(Position) -> Option<Position>| {
            let mut found = Vec::new();
            let mut next = step(at);
            while let Some((place, kept)) = next.and_then(|at| Some((at, keep(at)?)))
                && found.len() < LONGEST_LINK
            {
                found.push((place, kept));
                next = step(place);
            }
            found
        };
        (walk(&|at| self.before(at)), walk(&|at| self.after(at)))
    }
}

fn unpack(packed: &[u8], image_limit: u64) -> Result<Terminal<'static>> {
    let snapshot = lz4_flex::decompress_size_prepended(packed)?;
    let mut decoder = Decoder::new_buf_in(&Allocator::GLOBAL, &snapshot)?;
    decoder.set_kitty_image_storage_limit(Some(image_limit))?;
    Ok(decoder.decode()?)
}

fn find(terminal: &mut Terminal<'static>, needle: &str) -> Result<Vec<(Position, Position)>> {
    let mut search = Search::new(terminal)?;
    search.set_needle(terminal, needle)?;
    search.run(terminal)?;
    let mut buffer = MatchBuffer::new();
    let position = |cell| -> Option<Position> {
        let at = terminal.point_from_grid_ref(cell, libghostty_vt::point::Space::Screen).ok()??;
        Some(Position { row: at.y as usize, col: at.x })
    };
    let mut found: Vec<_> = search
        .matches(terminal, &mut buffer)?
        .filter_map(|found| Some((position(found.start())?, position(found.end())?)))
        .collect();
    found.sort_unstable();
    Ok(found)
}

fn format_text(terminal: &Terminal<'static>, selection: Option<Selection<'_>>) -> Result<String> {
    let mut formatter = Formatter::new(terminal)?;
    formatter.set_format(Format::Plain)?.set_trim(true)?.set_unwrap(true)?;
    if selection.is_some() {
        formatter.set_selection(selection)?;
    }
    let bytes = formatter.format_alloc(None)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether a character can be part of a URL. Programs draw boxes around text
/// with the last few.
fn is_in_url(ch: char) -> bool {
    !ch.is_whitespace()
        && !ch.is_control()
        && !"<>\"'`|{}\\^".contains(ch)
        && !('\u{2500}'..='\u{259f}').contains(&ch)
}

/// Finds the URL in a word.
fn url_in(word: &[char]) -> Option<Range<usize>> {
    let starts_with = |at: usize, text: &str| text.chars().eq(word[at..].iter().copied().take(text.len()));
    let (start, scheme) = (0..word.len()).find_map(|at| {
        let scheme = ["https://", "http://", "file://"].into_iter().find(|scheme| starts_with(at, scheme))?;
        Some((at, scheme.len()))
    })?;
    let mut end = word.len();
    // Trailing punctuation usually belongs to the sentence around the URL.
    while end > start {
        let count = |ch: char| word[start..end].iter().filter(|other| **other == ch).count();
        let strip = match word[end - 1] {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            _ => false,
        };
        if !strip {
            break;
        }
        end -= 1;
    }
    (end > start + scheme).then_some(start..end)
}

fn read_pixels(image: &libghostty_vt::kitty::graphics::Image<'_>) -> Option<Pixels> {
    let (width, height) = (image.width().ok()?, image.height().ok()?);
    let data = image.data().ok()??;
    let bgra: Vec<u8> = match image.format().ok()? {
        ImageFormat::Rgba | ImageFormat::Png => {
            data.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect()
        }
        ImageFormat::Rgb => data.as_chunks::<3>().0.iter().flat_map(|p| [p[2], p[1], p[0], 255]).collect(),
        ImageFormat::GrayAlpha => {
            data.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]).collect()
        }
        ImageFormat::Gray => data.iter().flat_map(|&p| [p, p, p, 255]).collect(),
        _ => return None,
    };
    (bgra.len() == width as usize * height as usize * 4).then_some(Pixels { width, height, bgra })
}

/// Characters that only look right when they fill their cell exactly.
pub fn is_sprite(ch: char) -> bool {
    matches!(ch, '\u{2500}'..='\u{259f}' | '\u{2800}'..='\u{28ff}' | '\u{e0b0}'..='\u{e0b3}')
}

fn mix(a: Rgb, b: Rgb) -> Rgb {
    let half = |a: u8, b: u8| ((u16::from(a) + u16::from(b)) / 2) as u8;
    Rgb { r: half(a.r, b.r), g: half(a.g, b.g), b: half(a.b, b.b) }
}

fn build_row(
    cells: &mut libghostty_vt::render::CellIteration<'_, '_>,
    colors: &libghostty_vt::render::Colors,
) -> Result<Row> {
    let mut row = Row::default();
    let mut current: Option<TextRun> = None;
    let mut text = String::new();
    let mut col = 0u16;
    // Blank cells are only worth keeping if text or decoration follows them.
    let mut blanks = 0u16;

    let plain = RunStyle {
        color: colors.foreground,
        bold: false,
        italic: false,
        underline: None,
        underline_color: None,
        strikethrough: false,
    };

    while let Some(cell) = cells.next() {
        let at = col;
        col += 1;
        let raw = cell.raw_cell()?;
        let wide = raw.wide()?;
        if matches!(wide, CellWide::SpacerTail | CellWide::SpacerHead) {
            continue;
        }
        let width = if wide == CellWide::Wide { 2 } else { 1 };

        let mut background = cell.bg_color()?;
        let mut hidden = false;
        let style = if raw.has_styling()? {
            let style = cell.style()?;
            let mut color = cell.fg_color()?.unwrap_or(colors.foreground);
            if style.inverse {
                let behind = background.unwrap_or(colors.background);
                background = Some(color);
                color = behind;
            }
            if style.faint {
                color = mix(color, background.unwrap_or(colors.background));
            }
            hidden = style.invisible;
            RunStyle {
                color,
                bold: style.bold,
                italic: style.italic,
                underline: (style.underline != Underline::None).then_some(style.underline),
                underline_color: match style.underline_color {
                    StyleColor::Rgb(rgb) => Some(rgb),
                    StyleColor::Palette(index) => Some(colors.palette[usize::from(index.0)]),
                    StyleColor::None => None,
                },
                strikethrough: style.strikethrough,
            }
        } else {
            plain.clone()
        };

        if let Some(color) = background {
            match row.fills.last_mut() {
                Some(last) if last.color == color && last.col + last.cells == at => {
                    last.cells += width;
                }
                _ => row.fills.push(Fill { col: at, cells: width, color }),
            }
        }

        text.clear();
        if raw.has_text()? && !hidden {
            cell.graphemes_utf8(&mut text)?;
        }
        let decorated = style.underline.is_some() || style.strikethrough;
        let first = text.chars().next();
        // U+10EEEE marks a cell that belongs to a Kitty image.
        let first = first.filter(|ch| *ch != '\u{10eeee}');
        let Some(first) = first.filter(|ch| *ch != ' ' || decorated).or(decorated.then_some(' ')) else {
            blanks += width;
            continue;
        };
        if text.is_empty() {
            text.push(' ');
        }

        if is_sprite(first) && !decorated {
            row.text.extend(current.take());
            blanks = 0;
            row.sprites.push(Sprite { col: at, ch: first, color: style.color });
            continue;
        }

        let single = width == 1 && text.chars().nth(1).is_none();
        let joins = single
            && current.as_ref().is_some_and(|run| {
                run.style == style && run.col + run.cells + blanks == at && run.cells > 0
                    // Decoration would be drawn under the blanks as well.
                    && (blanks == 0 || !decorated)
            })
            && current.as_ref().is_some_and(|run| run.text.chars().count() == usize::from(run.cells));
        if joins {
            let run = current.as_mut().expect("checked above");
            run.text.extend(std::iter::repeat_n(' ', usize::from(blanks)));
            run.text.push_str(&text);
            run.cells += blanks + 1;
        } else {
            row.text.extend(current.take());
            current = Some(TextRun { col: at, cells: width, text: text.clone(), style });
            if !single {
                row.text.extend(current.take());
            }
        }
        blanks = 0;
    }
    row.text.extend(current);
    Ok(row)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{inline_image::Metrics, inline_image::to_kitty};

    pub(crate) const SIZE: Size = Size { cols: 20, rows: 6, cell_width: 10, cell_height: 20 };

    pub(crate) fn colors() -> Colors {
        let gray = |v| Rgb { r: v, g: v, b: v };
        let mut ansi = [gray(0); 16];
        for (i, color) in ansi.iter_mut().enumerate() {
            *color = gray(i as u8 * 10);
        }
        Colors { foreground: gray(200), background: gray(20), cursor: gray(255), ansi }
    }

    fn screen(input: &str) -> Screen {
        let mut screen = Screen::new(SIZE, &colors(), 1 << 20).unwrap();
        screen.write(input.as_bytes());
        screen
    }

    fn plain(view: &View) -> Vec<String> {
        view.rows
            .iter()
            .map(|row| {
                let mut line = String::new();
                for run in &row.text {
                    while line.chars().count() < usize::from(run.col) {
                        line.push(' ');
                    }
                    line.push_str(&run.text);
                }
                line
            })
            .collect()
    }

    /// The image that is on the first row.
    fn first_pixels(screen: &mut Screen) -> Vec<u8> {
        let image = screen.view(0, 6).unwrap().images.remove(0);
        screen.pixels(&image).unwrap().bgra
    }

    #[test]
    fn pictures_can_be_dropped_without_moving_anything() {
        let metrics = Metrics { cols: 20, rows: 6, cell_width: 10, cell_height: 20 };
        let red = image::RgbaImage::from_pixel(30, 70, image::Rgba([255, 0, 0, 255]));
        for asleep in [false, true] {
            let mut screen = screen("above\r\n");
            assert_eq!(screen.image_bytes(), 0);
            screen.write(&to_kitty(red.clone(), None, metrics));
            assert_eq!(screen.image_bytes(), 30 * 70 * 4);
            let rows = screen.content_rows(false);
            if asleep {
                screen.sleep();
                assert!((1..30 * 70 * 4).contains(&screen.image_bytes()), "packed");
            }
            screen.drop_images();
            assert_eq!(screen.is_asleep(), asleep);
            assert_eq!((screen.image_bytes(), screen.content_rows(false)), (0, rows));
            let view = screen.view(0, 6).unwrap();
            assert!(view.images.is_empty());
            assert_eq!(plain(&view)[0], "above");
        }
    }

    #[test]
    fn counts_only_rows_with_content() {
        assert_eq!(screen("").content_rows(false), 0);
        assert_eq!(screen("one\r\ntwo\r\n").content_rows(false), 2);
        assert_eq!(screen("one\r\ntwo\r\n").content_rows(true), 3);
        // Content below the cursor still counts.
        assert_eq!(screen("a\r\nb\r\nc\x1b[2A").content_rows(false), 3);
    }

    #[test]
    fn views_reach_into_the_scrollback() {
        let lines: String = (0..100).map(|n| format!("line {n}\r\n")).collect();
        let mut screen = screen(&lines);
        assert_eq!(screen.content_rows(false), 100);
        assert_eq!(plain(&screen.view(0, 2).unwrap()), ["line 0", "line 1"]);
        assert_eq!(plain(&screen.view(50, 2).unwrap()), ["line 50", "line 51"]);
        assert_eq!(plain(&screen.view(98, 2).unwrap()), ["line 98", "line 99"]);
        // One more row than the terminal has, for a view between two rows.
        assert_eq!(screen.view(50, 7).unwrap().rows.len(), 7);
        // Moving the view must not change what is measured.
        assert_eq!(screen.content_rows(false), 100);
    }

    #[test]
    fn cached_rows_follow_new_output() {
        let mut screen = screen("aaa\r\nbbb");
        assert_eq!(plain(&screen.view(0, 2).unwrap()), ["aaa", "bbb"]);
        screen.write(b"\x1b[1;1Hxyz");
        assert_eq!(plain(&screen.view(0, 2).unwrap()), ["xyz", "bbb"]);
        for n in 0..10 {
            screen.write(format!("\r\nnew {n}").as_bytes());
        }
        let last = screen.content_rows(false) - 1;
        assert_eq!(plain(&screen.view(last, 1).unwrap()), ["new 9"]);
    }

    /// Drawing measures the screen first, and mostly starts a row or two above
    /// the last screenful.
    #[test]
    fn typing_only_reads_the_row_it_is_on() {
        let lines: Vec<String> = (0..100).map(|n| format!("line {n}")).collect();
        let mut screen = screen(&lines.join("\r\n"));
        for above in 0..=usize::from(ABOVE) {
            let first = screen.scrollback_rows() - above;
            let draw = |screen: &mut Screen| {
                screen.content_rows(true);
                screen.view(first, 6 + above).unwrap().rows
            };
            let before = draw(&mut screen);
            assert_eq!(plain(&View { rows: before.clone(), ..View::default() })[..], lines[first..]);
            screen.write(b"x\x08");
            let after = draw(&mut screen);
            let last = after.len() - 1;
            assert!((0..last).all(|row| Arc::ptr_eq(&before[row], &after[row])), "{above} rows above");
            assert_eq!(plain(&View { rows: after, ..View::default() })[last], "line 99x");
            screen.write(b" \x08");
        }
    }

    #[test]
    fn runs_split_on_style_and_width() {
        let mut screen = screen("ab \x1b[1mcd\x1b[0m 世 e\x1b[41m  \x1b[0m");
        let view = screen.view(0, 1).unwrap();
        let runs: Vec<_> = view.rows[0].text.iter().map(|r| (r.col, r.cells, r.text.as_str())).collect();
        assert_eq!(runs, [(0, 2, "ab"), (3, 2, "cd"), (6, 2, "世"), (9, 1, "e")]);
        assert!(view.rows[0].text[1].style.bold);
        assert_eq!(view.rows[0].fills, [Fill { col: 10, cells: 2, color: colors().ansi[1] }]);
    }

    #[test]
    fn box_drawing_becomes_sprites() {
        let view = screen("┌─ok").view(0, 1).unwrap();
        assert_eq!(view.rows[0].sprites.len(), 2);
        assert_eq!(view.rows[0].text[0].col, 2);
    }

    #[test]
    fn inverse_and_faint_resolve_to_plain_colours() {
        let view = screen("\x1b[7ma\x1b[0;2mb").view(0, 1).unwrap();
        let row = &view.rows[0];
        assert_eq!(row.text[0].style.color, colors().background);
        assert_eq!(row.fills[0].color, colors().foreground);
        assert_eq!(row.text[1].style.color.r, 110);
    }

    #[test]
    fn images_are_placed_and_measured() {
        let metrics = Metrics { cols: 20, rows: 6, cell_width: 10, cell_height: 20 };
        let red = image::RgbaImage::from_pixel(30, 50, image::Rgba([255, 0, 0, 255]));
        let mut screen = screen("hi\r\n");
        screen.write(&to_kitty(red, None, metrics));
        assert_eq!(screen.content_rows(false), 4);
        let view = screen.view(0, 6).unwrap();
        assert_eq!(view.images.len(), 1);
        let image = &view.images[0];
        assert_eq!((image.x, image.y, image.width, image.height), (0, 20, 30, 50));
        assert_eq!(image.size, [30, 50]);
        assert_eq!(first_pixels(&mut screen)[..4], [0, 0, 255, 255]);
        // Seen from the second row, the image starts at the top.
        assert_eq!(screen.view(1, 5).unwrap().images[0].y, 0);
        // The same with rows above the last screenful.
        screen.write(b"\r\n\n\n\n");
        let above = screen.scrollback_rows();
        assert_eq!(above, 2);
        for first in 0..=above {
            assert_eq!(screen.view(first, 6).unwrap().images[0].y, 20 - 20 * first as i32);
        }
    }

    #[test]
    fn animations_advance() {
        // A one-pixel image with a red and a blue frame, 100 ms each.
        let mut screen = screen(
            "\x1b_Ga=T,f=24,s=1,v=1,i=1,q=2;/wAA\x1b\\\x1b_Ga=f,f=24,s=1,v=1,i=1,z=100,q=2;AAD/\x1b\\\
             \x1b_Ga=a,i=1,r=1,z=100,q=2\x1b\\\x1b_Ga=a,i=1,s=3,v=1,q=2\x1b\\",
        );
        let color = |screen: &mut Screen| first_pixels(screen)[..3].to_vec();
        let due = screen.tick_images(1000).expect("an animation is playing");
        assert_eq!(color(&mut screen), [0, 0, 255]);
        assert!(due > 1000 && due <= 1100, "{due}");
        screen.tick_images(due);
        assert_eq!(color(&mut screen), [255, 0, 0]);
    }

    #[test]
    fn png_images_decode() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
        let mut screen = screen(&format!("\x1b_Ga=T,f=100,q=2;{data}\x1b\\"));
        assert_eq!(first_pixels(&mut screen)[..4], [3, 2, 1, 255]);
    }

    #[test]
    fn replies_and_requests_reach_the_host() {
        let mut screen = screen("\x1b[c\x07\x1b]0;hello\x07\x1b]52;c;aGk=\x07");
        assert_eq!(screen.take_replies(), b"\x1b[?62;4;22;52c");
        assert_eq!(
            screen.take_requests(),
            [Request::Bell, Request::Title("hello".into()), Request::CopyToClipboard("hi".into())]
        );
        assert!(screen.take_requests().is_empty());
    }

    #[test]
    fn text_joins_wrapped_lines() {
        let long = "x".repeat(30);
        let mut screen = screen(&format!("{long}\r\nend\r\n"));
        assert_eq!(screen.all_text().unwrap(), format!("{long}\nend"));
        let from = Position { row: 0, col: 18 };
        assert_eq!(
            screen.text(from, Position { row: 2, col: 2 }).unwrap(),
            format!("{}\nend", "x".repeat(12))
        );
    }

    #[test]
    fn finds_text_through_the_scrollback() {
        let mut screen = screen("");
        for n in 0..60 {
            let word = if n % 20 == 5 { "an Error here" } else { "fine" };
            screen.write(format!("{n} {word}\r\n").as_bytes());
        }
        let found = screen.find("error").unwrap();
        let at = |row, from, to| (Position { row, col: from }, Position { row, col: to });
        assert_eq!(found, [at(5, 5, 9), at(25, 6, 10), at(45, 6, 10)]);
        let (from, to) = found[1];
        assert_eq!(screen.text(from, to).unwrap(), "Error");
        assert!(screen.find("nothing like it").unwrap().is_empty());
        assert!(screen.find("").unwrap().is_empty());

        // The same goes for a sleeping screen, which stays asleep.
        screen.sleep();
        assert_eq!(screen.find("error").unwrap(), found);
        assert!(screen.is_asleep());
    }

    #[test]
    fn finds_text_across_a_wrap() {
        let mut screen = screen(&format!("{}needle", "x".repeat(17)));
        let found = screen.find("needle").unwrap();
        assert_eq!(found, [(Position { row: 0, col: 17 }, Position { row: 1, col: 2 })]);
        let before = screen.version();
        screen.resize(Size { cols: 40, ..SIZE }).unwrap();
        assert_ne!(screen.version(), before, "positions from before are out of date");
        assert_eq!(screen.find("needle").unwrap()[0].0, Position { row: 0, col: 17 });
    }

    #[test]
    fn old_rows_are_dropped_and_counted() {
        for (cols, lines) in [(20, 300), (80, 100), (200, 1000)] {
            let size = Size { cols, ..SIZE };
            let mut screen = Screen::new(size, &colors(), lines).unwrap();
            for n in 0..12_000 {
                screen.write(format!("line {n}\r\n").as_bytes());
                if n > 5000 {
                    let kept = screen.scrollback_rows();
                    assert!((lines..lines + 5000).contains(&kept), "{cols} columns: {kept}");
                }
            }
            // Counting them says where every line is now.
            let row = 11_990 - screen.dropped();
            assert_eq!(
                screen.text(Position { row, col: 0 }, Position { row, col: 19 }).unwrap(),
                "line 11990"
            );
            screen.set_scrollback_lines(10).unwrap();
            let row = 11_997 - screen.dropped();
            assert_eq!(
                screen.text(Position { row, col: 0 }, Position { row, col: 19 }).unwrap(),
                "line 11997"
            );
        }
    }

    #[test]
    fn the_cursor_blinks_unless_a_program_stops_it() {
        let mut screen = Screen::new(SIZE, &colors(), 0).unwrap();
        let mut blinks = |bytes: &[u8]| {
            screen.write(bytes);
            screen.view(0, 1).unwrap().cursor.unwrap().blinking
        };
        assert!(blinks(b"$ "));
        assert!(!blinks(b"\x1b[2 q"));
        assert!(blinks(b"\x1b[0 q"));
    }

    /// The link at a cell, with where it starts and ends.
    fn link(screen: &mut Screen, row: usize, col: u16) -> Option<(String, [usize; 4])> {
        let Link { address, from, to } = screen.link_at(Position { row, col })?;
        Some((address, [from.row, from.col.into(), to.row, to.col.into()]))
    }

    #[test]
    fn finds_links() {
        let mut screen = screen("a (http://x.io/b). c\r\n\x1b]8;;https://y.io\x07here\x1b]8;;\x07 no");
        let first = Some(("http://x.io/b".to_owned(), [0, 3, 0, 15]));
        assert_eq!(link(&mut screen, 0, 9), first);
        assert_eq!(link(&mut screen, 0, 3), first);
        assert_eq!(link(&mut screen, 0, 15), first);
        for col in [0, 2, 16, 17, 19] {
            assert_eq!(link(&mut screen, 0, col), None, "column {col}");
        }
        assert_eq!(link(&mut screen, 1, 1), Some(("https://y.io".to_owned(), [1, 0, 1, 3])));
        assert_eq!(link(&mut screen, 1, 5), None);
    }

    #[test]
    fn links_go_on_in_the_next_row() {
        let cols = usize::from(SIZE.cols);
        let address = format!("https://x.io/{}", "a".repeat(cols));
        let mut screen = screen(&format!("see {address} it\r\nhttps://y.io"));
        let found = Some((address, [0, 4, 1, 16]));
        assert_eq!(link(&mut screen, 0, 4), found);
        assert_eq!(link(&mut screen, 1, 16), found);
        assert_eq!(link(&mut screen, 1, 18), None);
        assert_eq!(link(&mut screen, 2, 0).unwrap().1, [2, 0, 2, 11]);
    }

    #[test]
    fn links_can_have_wide_characters() {
        let mut screen = screen("世 https://x.io/世界 │https://y.io│\r\n123456https://x.io/世");
        let first = Some(("https://x.io/世界".to_owned(), [0, 3, 0, 19]));
        for col in [3, 16, 17, 18, 19] {
            assert_eq!(link(&mut screen, 0, col), first, "column {col}");
        }
        assert_eq!(link(&mut screen, 0, 1), None);
        assert_eq!(link(&mut screen, 1, 5), Some(("https://y.io".to_owned(), [1, 2, 1, 13])));
        // The last one doesn't fit at the end of the row.
        let last = Some(("https://x.io/世".to_owned(), [2, 6, 3, 1]));
        assert_eq!(link(&mut screen, 2, 8), last);
        assert_eq!(link(&mut screen, 3, 1), last);
    }

    #[test]
    fn finds_urls_in_words() {
        let url = |word: &str| {
            let word: Vec<char> = word.chars().collect();
            url_in(&word).map(|range| word[range].iter().collect::<String>())
        };
        for (word, expected) in [
            ("[a](https://x.io/b)", Some("https://x.io/b")),
            ("https://x.io/a_(b)", Some("https://x.io/a_(b)")),
            ("url=http://x.io/?a=1&b=2,", Some("http://x.io/?a=1&b=2")),
            ("https://a.io/https://b.io", Some("https://a.io/https://b.io")),
            ("https://", None),
            ("https://...", None),
            ("x.io", None),
        ] {
            assert_eq!(url(word).as_deref(), expected, "{word}");
        }
    }

    #[test]
    fn selects_words() {
        let mut screen = screen("cargo build now");
        let (from, to) = screen.expand(Position { row: 0, col: 7 }, SelectBy::Word).unwrap();
        assert_eq!((from.col, to.col), (6, 10));
    }

    #[test]
    fn sleeping_screens_come_back_the_same() {
        let metrics = Metrics { cols: 20, rows: 6, cell_width: 10, cell_height: 20 };
        let mut screen = screen("");
        for n in 0..50 {
            screen.write(format!("\x1b[31mrow\x1b[0m {n} 世\r\n").as_bytes());
        }
        let red = image::RgbaImage::from_pixel(30, 40, image::Rgba([255, 0, 0, 255]));
        screen.write(&to_kitty(red, None, metrics));
        let rows = screen.content_rows(false);
        let red_pixels = [0, 0, 255, 255].repeat(30 * 40);
        let (top, bottom) = (screen.view(3, 4).unwrap().rows, screen.view(rows - 3, 3).unwrap());
        let text = screen.all_text().unwrap();

        screen.sleep();
        assert!(screen.is_asleep());
        assert_eq!(screen.content_rows(false), rows, "the height is known without waking");
        assert_eq!(screen.all_text().unwrap(), text, "and so is the text");
        assert!(screen.is_asleep());
        assert_eq!(screen.view(3, 4).unwrap().rows, top);
        let again = screen.view(rows - 3, 3).unwrap();
        assert_eq!(again.rows, bottom.rows);
        assert_eq!(again.images[0].size, bottom.images[0].size);
        assert_eq!(screen.pixels(&again.images[0]).unwrap().bgra, red_pixels);
        assert_eq!(screen.all_text().unwrap(), text);

        // Colours and size may change in the meantime.
        screen.sleep();
        let mut other = colors();
        other.ansi[1] = Rgb { r: 1, g: 2, b: 3 };
        screen.set_colors(&other).unwrap();
        assert!(screen.is_asleep());
        assert_eq!(screen.view(3, 1).unwrap().rows[0].text[0].style.color, other.ansi[1]);
        screen.sleep();
        screen.resize(Size { cols: 5, ..SIZE }).unwrap();
        assert!(screen.content_rows(false) > rows);
    }

    #[test]
    fn packed_scrollback_reads_the_same() {
        let bytes =
            |screen: &Screen| screen.terminal().unwrap().memory_usage().unwrap().primary.resident_bytes;
        let lines: String = (0..20_000).map(|n| format!("\x1b[3{}mline {n}\r\n", n % 8)).collect();
        let mut screen = screen(&format!("{lines}x\x08"));
        let (text, rows, before) = (screen.all_text().unwrap(), screen.content_rows(true), bytes(&screen));
        let some = screen.view(5_000, 6).unwrap().rows;
        while screen.pack() {}
        assert!(bytes(&screen) < before / 2, "{} of {before} bytes are left", bytes(&screen));
        assert!(!screen.pack(), "there is nothing left to do");

        // Typing leaves it packed.
        screen.write(b"x\x08");
        screen.content_rows(true);
        screen.view(rows - 6, 6).unwrap();
        assert!(bytes(&screen) < before / 2);

        assert_eq!(screen.view(5_000, 6).unwrap().rows, some);
        assert_eq!(screen.find("line 12345").unwrap().len(), 1);
        while screen.pack() {}
        assert!(screen.all_text().unwrap() == text);
        while screen.pack() {}
        screen.sleep();
        assert!(screen.all_text().unwrap() == text);
    }

    #[test]
    fn alternate_screen_is_reported() {
        let mut screen = screen("\x1b[?1049h");
        assert!(screen.is_alternate());
        screen.write(b"\x1b[?1049l");
        assert!(!screen.is_alternate());
    }
}
