//! Themes, read from Ghostty's and Warp's theme files.

use std::{
    cell::OnceCell,
    collections::BTreeMap,
    fmt, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(try_from = "String")]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

impl TryFrom<String> for Color {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        Self::parse(&text)
    }
}

impl Color {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parses `#rrggbb`, `rrggbb` and `#rgb`.
    pub fn parse(text: &str) -> Result<Self> {
        let hex = text.trim().trim_matches(['"', '\'']).trim_start_matches('#');
        let wide = match hex.len() {
            3 => hex.chars().flat_map(|c| [c, c]).collect(),
            6 => hex.to_owned(),
            _ => bail!("{text:?} is not a colour"),
        };
        let value = u32::from_str_radix(&wide, 16).with_context(|| format!("{text:?} is not a colour"))?;
        Ok(Self::new((value >> 16) as u8, (value >> 8) as u8, value as u8))
    }

    /// The hue, the saturation and the brightness, each from 0 to 1. Greys
    /// have no hue, and get 0.
    pub fn hsv(self) -> [f32; 3] {
        let [r, g, b] = [self.r, self.g, self.b].map(|v| f32::from(v) / 255.0);
        let brightest = r.max(g).max(b);
        let range = brightest - r.min(g).min(b);
        if range == 0.0 {
            return [0.0, 0.0, brightest];
        }
        let hue = if brightest == r {
            (g - b) / range
        } else if brightest == g {
            (b - r) / range + 2.0
        } else {
            (r - g) / range + 4.0
        };
        [(hue / 6.0).rem_euclid(1.0), range / brightest, brightest]
    }

    pub fn from_hsv([hue, saturation, brightness]: [f32; 3]) -> Self {
        let channel = |offset: f32| {
            let at = (offset + hue * 6.0).rem_euclid(6.0);
            let less = at.min(4.0 - at).clamp(0.0, 1.0);
            (brightness * (1.0 - saturation * less) * 255.0).round() as u8
        };
        Self::new(channel(5.0), channel(3.0), channel(1.0))
    }

    /// Moves this colour towards another. 0 keeps it, 1 replaces it.
    pub fn mix(self, other: Self, amount: f32) -> Self {
        let channel = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * amount).round() as u8;
        Self::new(channel(self.r, other.r), channel(self.g, other.g), channel(self.b, other.b))
    }

    fn linear(self) -> [f32; 3] {
        [self.r, self.g, self.b].map(|v| {
            let v = f32::from(v) / 255.0;
            if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        })
    }

    pub fn luminance(self) -> f32 {
        let [r, g, b] = self.linear();
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// The colour in OKLab, where distances follow what the eye sees. Black
    /// and white are 1 apart.
    fn oklab(self) -> [f32; 3] {
        let [r, g, b] = self.linear();
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        [
            0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        ]
    }

    pub fn contrast(self, other: Self) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Moves this colour towards `towards` until it reads against `behind`.
    fn readable(self, behind: Self, towards: Self, ratio: f32) -> Self {
        (0..=10)
            .map(|step| self.mix(towards, step as f32 / 10.0))
            .find(|color| color.contrast(behind) >= ratio)
            .unwrap_or(towards)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub name: String,
    pub background: Color,
    pub foreground: Color,
    pub cursor: Color,
    pub cursor_text: Color,
    pub selection: Color,
    pub accent: Color,
    pub ansi: [Color; 16],
}

/// Colours for Rain's own interface, worked out from the theme so that every
/// theme gets a matching one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interface {
    /// Menus and dialogs.
    pub raised: Color,
    pub border: Color,
    pub text: Color,
    pub muted: Color,
    /// Suggestions and placeholders.
    pub faint: Color,
    pub accent: Color,
    pub success: Color,
    pub error: Color,
    /// Parts of a command being typed.
    pub command: Color,
    pub option: Color,
    pub quoted: Color,
    pub variable: Color,
}

/// How far apart two colours can be, in OKLab, and still pass for the same one.
/// Up to here two themes look alike even side by side. A little further on, one
/// has a bluer or warmer background, or a red made for the colour-blind.
const ALIKE: f32 = 0.04;

/// What a theme looks like: its background, text and 16 colours.
struct Look([[f32; 3]; 18]);

impl Look {
    fn of(theme: &Theme) -> Self {
        let mut colors = [theme.background.oklab(); 18];
        colors[1] = theme.foreground.oklab();
        for (slot, color) in colors[2..].iter_mut().zip(theme.ansi) {
            *slot = color.oklab();
        }
        Self(colors)
    }

    /// Whether every colour is close to the same one in the other theme.
    fn is_like(&self, other: &Self) -> bool {
        self.0.iter().zip(&other.0).all(|(a, b)| {
            let apart: f32 = a.iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum();
            apart <= ALIKE * ALIKE
        })
    }
}

impl Theme {
    pub fn is_dark(&self) -> bool {
        self.background.luminance() < 0.18
    }

    pub fn interface(&self) -> Interface {
        let (bg, fg) = (self.background, self.foreground);
        let (lift, extreme) =
            if self.is_dark() { (1.0, Color::new(255, 255, 255)) } else { (0.8, Color::new(0, 0, 0)) };
        let raised = bg.mix(fg, 0.05 * lift);
        Interface {
            raised,
            border: bg.mix(fg, 0.13 * lift),
            text: fg.readable(raised, extreme, 4.5),
            muted: bg.mix(fg, 0.6).readable(raised, extreme, 4.5),
            faint: bg.mix(fg, 0.42).readable(bg, extreme, 3.0),
            accent: self.accent.readable(raised, extreme, 4.5),
            success: self.ansi[2].readable(bg, extreme, 3.0),
            error: self.ansi[1].readable(bg, extreme, 3.0),
            command: self.ansi[4].readable(raised, extreme, 4.5),
            option: self.ansi[6].readable(raised, extreme, 4.5),
            quoted: self.ansi[2].readable(raised, extreme, 4.5),
            variable: self.ansi[5].readable(raised, extreme, 4.5),
        }
    }

    /// Parses Ghostty's `key = value` format. Rain adds one key, `accent`.
    pub fn parse_ghostty(name: &str, text: &str) -> Result<Self> {
        let mut values = BTreeMap::new();
        let mut palette = [None; 16];
        for line in text.lines().map(str::trim).filter(|line| !line.starts_with('#')) {
            let Some((key, value)) = line.split_once('=') else { continue };
            let (key, value) = (key.trim(), value.trim());
            if key == "palette" {
                let (index, color) = value.split_once('=').context("a palette entry needs an index")?;
                let index: usize = index.trim().parse().context("a palette index is not a number")?;
                if let Some(slot) = palette.get_mut(index) {
                    *slot = Some(Color::parse(color)?);
                }
            } else if let Ok(color) = Color::parse(value) {
                values.insert(key, color);
            }
        }
        Self::assemble(name, |key| values.get(key).copied(), palette)
    }

    /// Parses Warp's YAML themes, which only use plain nested keys.
    pub fn parse_warp(name: &str, text: &str) -> Result<Self> {
        const NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
        let mut section = String::new();
        let mut values = BTreeMap::new();
        let mut palette = [None; 16];
        for line in text.lines() {
            // A `#` starts a comment only after a space; colours are quoted.
            let line = line.split(" #").next().unwrap_or_default();
            let Some((key, value)) = line.split_once(':') else { continue };
            let (key, value) = (key.trim(), value.trim());
            if value.is_empty() {
                section = key.to_owned();
                continue;
            }
            let Ok(color) = Color::parse(value) else { continue };
            let nested = line.starts_with([' ', '\t']);
            match (section.as_str(), NAMES.iter().position(|name| *name == key)) {
                ("normal", Some(index)) if nested => palette[index] = Some(color),
                ("bright", Some(index)) if nested => palette[index + 8] = Some(color),
                // Gradients give two colours; the first is close enough.
                ("background" | "accent", None) if nested => {
                    values.entry(section.clone()).or_insert(color);
                }
                _ if !nested => {
                    values.insert(key.to_owned(), color);
                }
                _ => {}
            }
        }
        Self::assemble(name, |key| values.get(key).copied(), palette)
    }

    fn assemble(
        name: &str,
        get: impl Fn(&str) -> Option<Color>,
        palette: [Option<Color>; 16],
    ) -> Result<Self> {
        let background = get("background").context("the theme has no background colour")?;
        let foreground = get("foreground").context("the theme has no foreground colour")?;
        let mut ansi = [foreground; 16];
        for (index, slot) in ansi.iter_mut().enumerate() {
            *slot = palette[index]
                .or_else(|| palette[index % 8])
                .with_context(|| format!("the theme has no palette colour {index}"))?;
        }
        let accent = get("accent").unwrap_or(ansi[4]);
        Ok(Self {
            name: name.to_owned(),
            background,
            foreground,
            cursor: get("cursor-color").or_else(|| get("cursor")).unwrap_or(accent),
            cursor_text: get("cursor-text").unwrap_or(background),
            selection: get("selection-background").unwrap_or_else(|| background.mix(accent, 0.35)),
            accent,
            ansi,
        })
    }
}

macro_rules! built_in {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../../../assets/themes/", $name)))),*]
    };
}

pub const DEFAULT_DARK: &str = "Rain";
pub const DEFAULT_LIGHT: &str = "Rain Day";

/// Rain's own themes: one for the dark, then the same one for the light.
const OWN: [[&str; 2]; 3] =
    [[DEFAULT_DARK, DEFAULT_LIGHT], ["Rain Blue", "Rain Blue Day"], ["Rain Cherry", "Rain Cherry Day"]];

const BUILT_IN: &[(&str, &str)] = built_in![
    "Rain",
    "Rain Day",
    "Rain Blue",
    "Rain Blue Day",
    "Rain Cherry",
    "Rain Cherry Day",
    "Catppuccin Latte",
    "Catppuccin Mocha",
    "Dracula",
    "Gruvbox Dark",
    "Gruvbox Light",
    "Nord",
    "Rose Pine",
    "Rose Pine Dawn",
    "TokyoNight",
    "iTerm2 Solarized Dark",
    "iTerm2 Solarized Light",
];

/// The hundreds of themes that come with Ghostty.
pub const GHOSTTY: &str = "/Applications/Ghostty.app/Contents/Resources/ghostty/themes";

/// The theme to use in the other mode next to `name`: its partner if it is one
/// of Rain's own, or else the default.
pub fn partner(name: &str, dark: bool) -> &'static str {
    let pair = OWN.iter().find(|pair| pair.iter().any(|own| own.eq_ignore_ascii_case(name)));
    pair.unwrap_or(&OWN[0])[usize::from(!dark)]
}

#[derive(Debug, Clone)]
enum Source {
    BuiltIn(&'static str),
    /// Comes with Ghostty.
    Ghostty(PathBuf),
    /// In a folder of yours.
    Yours(PathBuf),
}

/// Every theme that can be chosen by name. Files are read when needed.
#[derive(Debug, Clone, Default)]
pub struct Library {
    themes: BTreeMap<String, Source>,
    /// Ghostty's themes that look like another one, with the name of that one.
    /// Finding them means reading them all, so it waits until a list is needed.
    copies: OnceCell<BTreeMap<String, String>>,
}

impl Library {
    /// Finds the themes in your folders, where earlier ones win, and Ghostty's.
    /// Yours win over built-in themes of the same name, and those over Ghostty's.
    pub fn load(yours: &[PathBuf], ghostty: &Path) -> Self {
        let mut themes = BTreeMap::new();
        themes.extend(files(ghostty).map(|(name, path)| (name, Source::Ghostty(path))));
        themes.extend(BUILT_IN.iter().map(|(name, text)| ((*name).to_owned(), Source::BuiltIn(text))));
        for directory in yours.iter().rev() {
            themes.extend(files(directory).map(|(name, path)| (name, Source::Yours(path))));
        }
        Self { themes, copies: OnceCell::new() }
    }

    /// Looks for themes again. Keeps what it knows about copies: those are
    /// Ghostty's, which don't change when your settings do.
    pub fn reload(&mut self, yours: &[PathBuf], ghostty: &Path) {
        self.themes = Self::load(yours, ghostty).themes;
    }

    /// The folders your own themes can be in.
    pub fn directories(config: &Path, home: &Path) -> Vec<PathBuf> {
        vec![config.join("themes"), home.join(".config/ghostty/themes"), home.join(".warp/themes")]
    }

    /// The names to choose from, Rain's own first. Leaves out themes of
    /// Ghostty's that look like another one, unless it is the `chosen` one.
    pub fn names(&self, chosen: &str) -> Vec<String> {
        let own = OWN.as_flattened();
        let copies = self.copies.get_or_init(|| self.find_copies());
        let is_copy = |name: &str| {
            // The one it looks like may have been replaced by one of yours.
            let original = copies.get(name).and_then(|original| self.themes.get(original));
            matches!(original, Some(Source::BuiltIn(_) | Source::Ghostty(_)))
        };
        let listed = |(name, source): &(&String, &Source)| match source {
            _ if own.contains(&name.as_str()) => false,
            Source::Ghostty(_) => name.eq_ignore_ascii_case(chosen) || !is_copy(name),
            Source::BuiltIn(_) | Source::Yours(_) => true,
        };
        let mut rest: Vec<String> = self.themes.iter().filter(listed).map(|(name, _)| name.clone()).collect();
        rest.sort_by_key(|name| name.to_lowercase());
        own.iter().map(|name| (*name).to_owned()).chain(rest).collect()
    }

    /// Goes through the built-in themes and then Ghostty's, short names first,
    /// and notes each one that looks like one before it.
    fn find_copies(&self) -> BTreeMap<String, String> {
        let shipped = self.themes.iter().filter(|(_, source)| !matches!(source, Source::Yours(_)));
        let mut names: Vec<_> =
            shipped.map(|(name, source)| (matches!(source, Source::Ghostty(_)), name.len(), name)).collect();
        names.sort();
        let mut copies = BTreeMap::new();
        let mut originals: Vec<(&String, Look)> = Vec::new();
        for (_, _, name) in names {
            let Ok(theme) = self.get(name) else { continue };
            let look = Look::of(&theme);
            match originals.iter().find(|(_, other)| look.is_like(other)) {
                Some((original, _)) => {
                    copies.insert(name.clone(), (*original).clone());
                }
                None => originals.push((name, look)),
            }
        }
        copies
    }

    pub fn get(&self, name: &str) -> Result<Theme> {
        let found = self
            .themes
            .get_key_value(name)
            .or_else(|| self.themes.iter().find(|(other, _)| other.eq_ignore_ascii_case(name)));
        let (name, source) = found.with_context(|| format!("there is no theme called {name:?}"))?;
        match source {
            Source::BuiltIn(text) => Theme::parse_ghostty(name, text),
            Source::Ghostty(path) | Source::Yours(path) => {
                let text = fs::read_to_string(path)?;
                let theme = if is_warp(path) {
                    Theme::parse_warp(name, &text)
                } else {
                    Theme::parse_ghostty(name, &text)
                };
                theme.with_context(|| format!("could not read {}", path.display()))
            }
        }
    }

    /// Rain's default theme, for when the chosen one can't be used.
    pub fn default_theme(dark: bool) -> Theme {
        let name = if dark { DEFAULT_DARK } else { DEFAULT_LIGHT };
        let (_, text) = BUILT_IN.iter().find(|(other, _)| *other == name).expect("built in");
        Theme::parse_ghostty(name, text).expect("built-in themes are valid")
    }
}

/// The themes in a folder: their names and files.
fn files(directory: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    fs::read_dir(directory).into_iter().flatten().flatten().filter_map(|entry| {
        let path = entry.path();
        let warp = is_warp(&path);
        let name = if warp { path.file_stem() } else { path.file_name() }?.to_str()?;
        if name.starts_with('.') || !path.is_file() {
            return None;
        }
        Some((if warp { title_case(name) } else { name.to_owned() }, path))
    })
}

fn is_warp(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some("yaml" | "yml"))
}

fn title_case(name: &str) -> String {
    let words = name.split(['_', '-', ' ']).filter(|word| !word.is_empty());
    let capitalise = |word: &str| {
        let mut chars = word.chars();
        chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
    };
    words.map(capitalise).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the built-in themes.
    fn built_in() -> Library {
        Library::load(&[], Path::new("/nonexistent"))
    }

    #[test]
    fn built_in_themes_are_valid_and_readable() {
        let library = built_in();
        assert_eq!(library.names("").len(), BUILT_IN.len());
        for name in library.names("") {
            let theme = library.get(&name).unwrap();
            let ui = theme.interface();
            assert!(ui.text.contrast(ui.raised) >= 4.5, "{name}: text");
            assert!(ui.muted.contrast(ui.raised) >= 4.5, "{name}: muted");
            assert!(ui.faint.contrast(theme.background) >= 3.0, "{name}: faint");
            assert!(ui.error.contrast(theme.background) >= 3.0, "{name}: error");
            for color in [ui.accent, ui.command, ui.option, ui.quoted, ui.variable] {
                assert!(color.contrast(ui.raised) >= 4.5, "{name}: {color:?}");
            }
        }
        assert!(library.find_copies().is_empty());
        assert_eq!(library.get("rain").unwrap().name, "Rain");
    }

    #[test]
    fn rains_own_themes_are_easy_to_read() {
        for (index, name) in OWN.as_flattened().iter().enumerate() {
            let theme = built_in().get(name).unwrap();
            assert_eq!(theme.is_dark(), index % 2 == 0, "{name}");
            let contrast = |color: Color| color.contrast(theme.background);
            assert!(contrast(theme.foreground) >= 4.5, "{name}: text");
            assert!(contrast(theme.accent) >= 4.5, "{name}: accent");
            assert!(contrast(theme.ansi[8]) >= 3.0, "{name}: comments");
            for index in (1..7).chain(9..15) {
                assert!(contrast(theme.ansi[index]) >= 4.5, "{name}: colour {index}");
            }
            // Programs count on red being red.
            for bright in [0, 8] {
                let is = |index: usize, looks: fn(Color) -> bool| {
                    assert!(looks(theme.ansi[bright + index]), "{name}: colour {}", bright + index);
                };
                is(1, |c| c.r > c.g && c.r > c.b);
                is(2, |c| c.g > c.r && c.g > c.b);
                is(3, |c| c.r > c.g && c.g > c.b);
                is(4, |c| c.b > c.g && c.g > c.r);
                is(5, |c| c.b > c.r && c.r > c.g);
                is(6, |c| c.b > c.r && c.g > c.r);
            }
        }
    }

    #[test]
    fn the_default_theme_is_just_black() {
        let theme = Library::default_theme(true);
        assert_eq!(theme.background, Color::new(0, 0, 0));
        for theme in [theme, Library::default_theme(false)] {
            let greys = [0, 7, 8, 15].map(|index| theme.ansi[index]);
            for color in greys.into_iter().chain([theme.background, theme.foreground, theme.selection]) {
                assert!(color.r == color.g && color.g == color.b, "{}: {color:?}", theme.name);
            }
        }
    }

    #[test]
    fn rains_own_themes_come_in_pairs() {
        assert_eq!(partner("Rain Cherry", false), "Rain Cherry Day");
        assert_eq!(partner("rain blue day", true), "Rain Blue");
        // The one that is already right stays.
        assert_eq!(partner("Rain Blue", true), "Rain Blue");
        assert_eq!(partner("Nord", false), DEFAULT_LIGHT);
        assert_eq!(partner("Nord", true), DEFAULT_DARK);
    }

    #[test]
    fn copies_are_left_out_of_the_list_but_still_work() {
        let (yours, ghostty) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (_, nord) = BUILT_IN.iter().find(|(name, _)| *name == "Nord").unwrap();
        let slate = nord.replace("background = #2e3440", "background = #1c2733");
        assert_ne!(*nord, slate);
        let write =
            |dir: &tempfile::TempDir, name, text: &str| fs::write(dir.path().join(name), text).unwrap();
        write(&ghostty, "Arctic", &nord.replace("background = #2e3440", "background = #2e3541"));
        write(&ghostty, "Slate", &slate);
        write(&ghostty, "Slate Extra", &slate);
        write(&yours, "Mine", nord);
        let folders = [yours.path().to_owned()];
        let mut library = Library::load(&folders, ghostty.path());
        let extra = |names: Vec<String>| -> Vec<String> {
            names.into_iter().filter(|name| BUILT_IN.iter().all(|(other, _)| name != other)).collect()
        };
        assert_eq!(extra(library.names("Nord")), ["Mine", "Slate"]);
        assert_eq!(library.get("Arctic").unwrap().background, Color::new(0x2e, 0x35, 0x41));
        // The theme in use is always there to be found.
        assert_eq!(extra(library.names("slate extra")), ["Mine", "Slate", "Slate Extra"]);

        // Once `Slate` means something else, nothing listed looks like the copy.
        write(&yours, "Slate", &nord.replace("background = #2e3440", "background = #ffffff"));
        library.reload(&folders, ghostty.path());
        assert_eq!(extra(library.names("Nord")), ["Mine", "Slate", "Slate Extra"]);
    }

    #[test]
    fn the_list_starts_with_rains_own_themes() {
        let names = built_in().names("");
        assert_eq!(names[..6], *OWN.as_flattened());
        assert!(names[6..].is_sorted_by_key(|name| name.to_lowercase()));
    }

    #[test]
    fn reads_every_theme_ghostty_ships() {
        let directory = Path::new(GHOSTTY);
        if !directory.is_dir() {
            return;
        }
        let library = Library::load(&[], directory);
        let failures: Vec<_> = library.themes.keys().filter_map(|name| library.get(name).err()).collect();
        assert!(failures.is_empty(), "{failures:?}");
        let listed = library.names("").len();
        assert!(listed > 400 && listed < library.themes.len());
    }

    #[test]
    fn reads_warp_themes() {
        let dir = tempfile::tempdir().unwrap();
        let text = "accent: '#ff0000' # red\nbackground:\n  top: '#101010'\n  bottom: '#202020'\nforeground: \"#eeeeee\"\ndetails: darker\n\
            terminal_colors:\n  bright:\n    black: '#111111'\n    red: '#222222'\n    green: '#333333'\n    yellow: '#444444'\n    blue: '#555555'\n    magenta: '#666666'\n    cyan: '#777777'\n    white: '#888888'\n  \
            normal:\n    black: '#000000'\n    red: '#aa0000'\n    green: '#00aa00'\n    yellow: '#aaaa00'\n    blue: '#0000aa'\n    magenta: '#aa00aa'\n    cyan: '#00aaaa'\n    white: '#aaaaaa'\n";
        fs::write(dir.path().join("my_theme.yaml"), text).unwrap();
        let theme = Library::load(&[dir.path().into()], Path::new("")).get("My Theme").unwrap();
        assert_eq!(theme.accent, Color::new(255, 0, 0));
        assert_eq!(theme.background, Color::new(16, 16, 16));
        assert_eq!(theme.ansi[1], Color::new(0xaa, 0, 0));
        assert_eq!(theme.ansi[9], Color::new(0x22, 0x22, 0x22));
    }

    #[test]
    fn a_theme_of_yours_replaces_a_built_in_one() {
        let dir = tempfile::tempdir().unwrap();
        let text = BUILT_IN[0].1.replace("background = #000000", "background = #123");
        fs::write(dir.path().join("Rain"), text).unwrap();
        let library = Library::load(&[dir.path().into()], Path::new(""));
        assert_eq!(library.get("Rain").unwrap().background, Color::new(0x11, 0x22, 0x33));
    }

    #[test]
    fn colours_survive_being_picked_apart() {
        for value in (0..=0xffffff).step_by(1237) {
            let color = Color::new((value >> 16) as u8, (value >> 8) as u8, value as u8);
            assert_eq!(Color::from_hsv(color.hsv()), color);
            assert_eq!(Color::parse(&color.to_string()).unwrap(), color);
        }
        assert_eq!(Color::from_hsv([0.0, 1.0, 1.0]), Color::new(255, 0, 0));
        // The far end of the hues is red again.
        assert_eq!(Color::from_hsv([1.0, 1.0, 1.0]), Color::new(255, 0, 0));
        assert_eq!(Color::from_hsv([2.0 / 3.0, 0.5, 1.0]), Color::new(128, 128, 255));
    }

    #[test]
    fn broken_themes_explain_themselves() {
        let error = Theme::parse_ghostty("x", "foreground = #fff").unwrap_err().to_string();
        assert!(error.contains("background"), "{error}");
        assert!(Color::parse("#12345").is_err());
        assert!(Color::parse("blue").is_err());
    }
}
