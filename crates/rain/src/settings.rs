//! The current settings, theme and shared services, and the watcher that
//! applies changes to the settings file while Rain runs.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
    time::SystemTime,
};

use gpui::{
    App, BorrowAppContext, Font, FontFallbacks, FontFeatures, FontStyle, FontWeight, Global, Hsla, Pixels,
    Window, px,
};
use rain_suggest::{history::History, native::Native};
use rain_term::{Rgb, screen::Colors};
use rain_theme::{
    Color, Config, Interface, Library, Theme,
    config::{self, Value},
    theme::GHOSTTY,
};

use crate::glass;

/// As see-through as Rain's own controls make the window. Text gets hard to
/// read below this, but the settings file allows it.
pub const LOWEST_OPACITY: f32 = 0.3;

pub struct Paths {
    pub config: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
    pub home: PathBuf,
}

impl Paths {
    fn new() -> Self {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/".into()));
        let base = |name: &str, fallback: &str| {
            std::env::var_os(name).map_or_else(|| home.join(fallback), PathBuf::from).join("rain")
        };
        Self {
            config: base("XDG_CONFIG_HOME", ".config"),
            data: base("XDG_DATA_HOME", ".local/share"),
            cache: base("XDG_CACHE_HOME", ".cache"),
            home,
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }
}

pub struct Settings {
    pub config: Config,
    pub theme: Theme,
    pub ui: Interface,
    pub library: Library,
    pub paths: Paths,
    /// What is wrong with the settings file, if anything.
    pub problem: Option<String>,
    /// Font size changes made with the keyboard. Not saved.
    pub zoom: f32,
    pub history: Rc<RefCell<History>>,
    pub native: Native,
    /// macOS is set to use less transparency, which beats Rain's settings.
    solid: bool,
    /// When the settings file that is in use was written.
    seen: Option<SystemTime>,
}

impl Global for Settings {}

pub fn hsla(color: Color) -> Hsla {
    gpui::rgb(u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b)).into()
}

/// Secondary text on a panel. Glass takes on any colour from behind the
/// window, so this fades the text instead of mixing it with a fixed one.
pub fn dim_color(ui: Interface) -> Hsla {
    hsla(ui.text).opacity(0.7)
}

/// Hints, placeholders and suggestions on a panel.
pub fn faint_color(ui: Interface) -> Hsla {
    hsla(ui.text).opacity(0.5)
}

/// Marks what the pointer is over. See-through, so it works on glass too.
pub fn hover_color(ui: Interface) -> Hsla {
    hsla(ui.text).opacity(0.045)
}

/// Marks what is selected.
pub fn selected_color(ui: Interface) -> Hsla {
    hsla(ui.accent).opacity(0.18)
}

pub fn rgb_hsla(color: Rgb) -> Hsla {
    hsla(Color::new(color.r, color.g, color.b))
}

impl Settings {
    pub fn load(cx: &App) -> Self {
        let paths = Paths::new();
        let library = Library::load(&Library::directories(&paths.config, &paths.home), Path::new(GHOSTTY));
        let shell_history = [
            std::env::var_os("HISTFILE").map(PathBuf::from),
            Some(paths.home.join(".zsh_history")),
            Some(paths.home.join(".bash_history")),
        ];
        let mut shell_history: Vec<PathBuf> = shell_history.into_iter().flatten().collect();
        shell_history.dedup();
        let history = History::load(paths.data.join("history.jsonl"), &shell_history);
        let theme = Library::default_theme(true);
        let mut settings = Self {
            config: Config::default(),
            ui: theme.interface(),
            theme,
            library,
            native: Native::new(paths.cache.clone()),
            paths,
            problem: None,
            zoom: 0.0,
            history: Rc::new(RefCell::new(history)),
            solid: false,
            seen: None,
        };
        settings.reload(cx);
        settings
    }

    /// Reads the settings file again. A mistake in it keeps the old settings.
    pub fn reload(&mut self, cx: &App) {
        self.problem = None;
        self.solid = glass::is_unwanted();
        self.seen = self.file_time();
        match Config::load(&self.paths.config_file()) {
            Ok(config) => self.config = config,
            Err(error) => self.problem = Some(format!("{error:#}")),
        }
        let yours = Library::directories(&self.paths.config, &self.paths.home);
        self.library.reload(&yours, Path::new(GHOSTTY));
        self.apply_theme(cx);
    }

    fn file_time(&self) -> Option<SystemTime> {
        std::fs::metadata(self.paths.config_file()).and_then(|meta| meta.modified()).ok()
    }

    pub fn apply_theme(&mut self, cx: &App) {
        match self.library.get(self.config.theme_name(system_is_dark(cx))) {
            Ok(theme) => self.set_theme(theme),
            Err(error) => self.problem = Some(format!("{error:#}")),
        }
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.ui = theme.interface();
        self.theme = theme;
    }

    pub fn terminal_colors(&self) -> Colors {
        let rgb = |color: Color| Rgb { r: color.r, g: color.g, b: color.b };
        Colors {
            foreground: rgb(self.theme.foreground),
            background: rgb(self.theme.background),
            cursor: rgb(self.theme.cursor),
            ansi: self.theme.ansi.map(rgb),
        }
    }

    pub fn font(&self) -> Font {
        Font {
            family: self.config.font.family.clone().into(),
            features: if self.config.font.ligatures {
                FontFeatures::default()
            } else {
                FontFeatures::disable_ligatures()
            },
            fallbacks: Some(FontFallbacks::from_fonts(vec![
                "JetBrains Mono".into(),
                "Symbols Nerd Font Mono".into(),
                "Menlo".into(),
                "Apple Color Emoji".into(),
            ])),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        }
    }

    /// Whether macOS is set to use less transparency.
    pub fn is_solid(&self) -> bool {
        self.solid
    }

    /// How solid the window is, from 0 to 1.
    pub fn opacity(&self) -> f32 {
        if self.solid { 1.0 } else { self.config.window.opacity }
    }

    pub fn has_glass(&self) -> bool {
        self.config.window.glass && !self.solid && glass::is_available()
    }

    /// The colour behind everything in the window.
    pub fn window_color(&self) -> Hsla {
        hsla(self.theme.background).opacity(self.opacity())
    }

    pub fn font_size(&self) -> f32 {
        (self.config.font.size + self.zoom).clamp(6.0, 72.0)
    }
}

/// The size of a character cell on screen.
#[derive(Clone, Debug)]
pub struct Metrics {
    pub font: Font,
    pub font_size: Pixels,
    pub cell: Pixels,
    pub line: Pixels,
    pub scale: f32,
}

impl Metrics {
    pub fn new(window: &Window, cx: &App) -> Self {
        let settings = cx.global::<Settings>();
        let font = settings.font();
        let font_size = px(settings.font_size());
        let scale = window.scale_factor();
        let text = cx.text_system();
        let id = text.resolve_font(&font);
        let cell = text.advance(id, font_size, 'm').map_or(font_size * 0.6, |size| size.width);
        let line = font_size * settings.config.font.line_height;
        // Whole device pixels keep rows sharp and free of seams.
        let line = px((f32::from(line) * scale).round() / scale);
        Self { font, font_size, cell, line, scale }
    }

    /// Cell size in device pixels, for programs that ask.
    pub fn device_cell(&self) -> (u32, u32) {
        let device = |length: Pixels| (f32::from(length) * self.scale).round().max(1.0) as u32;
        (device(self.cell), device(self.line))
    }
}

/// Applies edits to the settings file shortly after they are saved.
pub fn watch(cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_millis(800)).await;
            cx.update(|cx| {
                let settings = cx.global::<Settings>();
                if settings.file_time() != settings.seen {
                    reload(cx);
                }
            });
        }
    })
    .detach();
}

pub fn reload(cx: &mut App) {
    cx.update_global::<Settings, _>(|settings, cx| settings.reload(cx));
    crate::bind_keys(cx);
    cx.refresh_windows();
}

/// Changes a setting now and in the settings file. `keys` say where it is in
/// the file, and `apply` makes the same change to the settings in use.
pub fn change(cx: &mut App, keys: &[&str], value: Value, apply: impl FnOnce(&mut Config)) {
    cx.update_global::<Settings, _>(|settings, cx| {
        apply(&mut settings.config);
        settings.problem = None;
        if keys == ["theme"] {
            settings.apply_theme(cx);
        }
        let up_to_date = settings.seen == settings.file_time();
        match config::save(&settings.paths.config_file(), keys, value) {
            // Reading it again would only undo what changes in the meantime.
            Ok(()) if up_to_date => settings.seen = settings.file_time(),
            Ok(()) => {}
            Err(error) => settings.problem = Some(format!("The change wasn't saved: {error:#}")),
        }
    });
}

/// Picks a theme. If Rain follows the system, it is for one of the two modes.
pub fn change_theme(cx: &mut App, name: &str, dark: bool) {
    let theme = cx.global::<Settings>().config.theme_with(name, dark);
    change(cx, &["theme"], theme.clone().into(), |config| config.theme = theme);
}

pub fn system_is_dark(cx: &App) -> bool {
    use gpui::WindowAppearance::{Dark, VibrantDark};
    matches!(cx.window_appearance(), Dark | VibrantDark)
}

/// Matches the window's transparency to the settings.
pub fn apply_window_background(settings: &Settings, window: &mut Window) {
    window.set_background_appearance(background_appearance(settings));
}

pub fn background_appearance(settings: &Settings) -> gpui::WindowBackgroundAppearance {
    use gpui::WindowBackgroundAppearance::{Blurred, Opaque, Transparent};
    // Glass needs something behind it even if the rest of the window is solid.
    if settings.opacity() >= 1.0 && !settings.has_glass() {
        Opaque
    } else if settings.config.window.blur {
        Blurred
    } else {
        Transparent
    }
}
