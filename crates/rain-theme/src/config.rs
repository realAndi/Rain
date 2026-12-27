//! Rain's settings file.

use std::{
    collections::BTreeMap,
    fs,
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer};
pub use toml_edit::Value;

use crate::{
    part::{Changes, Part},
    theme::Color,
};

/// The commented file new users start from.
pub const TEMPLATE: &str = include_str!("../../../assets/config.toml");

// Values outside these would make Rain unusable.
pub const FONT_SIZE: RangeInclusive<f32> = 6.0..=72.0;
pub const LINE_HEIGHT: RangeInclusive<f32> = 1.0..=3.0;
pub const OPACITY: RangeInclusive<f32> = 0.1..=1.0;
pub const BLUR: RangeInclusive<f32> = 0.0..=1.0;
pub const PADDING: RangeInclusive<f32> = 0.0..=80.0;
pub const COLUMNS: RangeInclusive<u16> = 20..=500;
pub const ROWS: RangeInclusive<u16> = 6..=200;
pub const SCROLLBACK_LINES: RangeInclusive<usize> = 100..=1_000_000;
pub const MAX_BLOCKS: RangeInclusive<usize> = 1..=10_000;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub theme: String,
    pub font: Font,
    pub window: Window,
    pub input: Input,
    pub terminal: Terminal,
    pub updates: Updates,
    pub env: BTreeMap<String, String>,
    pub keys: BTreeMap<String, String>,
    /// Your changes to the colours of themes, by the theme's name.
    pub colors: BTreeMap<String, Changes>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Font {
    pub family: String,
    pub size: f32,
    pub line_height: f32,
    pub ligatures: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Window {
    pub opacity: f32,
    /// How much to blur what shows through, from 0 to 1.
    #[serde(deserialize_with = "amount")]
    pub blur: f32,
    pub glass: bool,
    pub padding: f32,
    pub columns: u16,
    pub rows: u16,
    pub restore_tabs: bool,
    pub confirm_close: bool,
}

/// As much as macOS blurs its own windows.
const DEFAULT_BLUR: f32 = 0.5;

/// Reads an amount that once was only on or off.
fn amount<'de, D: Deserializer<'de>>(from: D) -> Result<f32, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged, expecting = "expected a number from 0 to 1")]
    enum Amount {
        Switch(bool),
        Number(f32),
    }
    Ok(match Amount::deserialize(from)? {
        Amount::Switch(on) => f32::from(on) * DEFAULT_BLUR,
        Amount::Number(amount) => amount,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tab {
    Accept,
    Menu,
}

/// Where commands are typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputMode {
    /// Rain's own editor, below one block for each command.
    Bar,
    /// The shell's prompt, as in any other terminal.
    Standard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputStyle {
    /// A floating panel.
    Bubble,
    /// A line above it, and nothing else.
    Separator,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Input {
    pub mode: InputMode,
    pub style: InputStyle,
    pub tab: Tab,
    pub suggestions: bool,
    pub predict_next: bool,
    pub menu_as_you_type: bool,
    pub highlight: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorShape {
    Bar,
    Block,
    Underline,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Terminal {
    pub shell: Option<PathBuf>,
    pub cursor: CursorShape,
    pub cursor_blink: bool,
    pub option_as_alt: bool,
    pub secure_input: bool,
    pub scrollback_lines: usize,
    pub max_blocks: usize,
    pub copy_on_select: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Updates {
    pub automatic: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: crate::theme::DEFAULT_DARK.to_owned(),
            font: Font::default(),
            window: Window::default(),
            input: Input::default(),
            terminal: Terminal::default(),
            updates: Updates::default(),
            env: BTreeMap::new(),
            keys: BTreeMap::new(),
            colors: BTreeMap::new(),
        }
    }
}

impl Default for Font {
    fn default() -> Self {
        Self { family: "JetBrains Mono".to_owned(), size: 13.0, line_height: 1.35, ligatures: false }
    }
}

impl Default for Window {
    fn default() -> Self {
        Self {
            opacity: 0.85,
            blur: DEFAULT_BLUR,
            glass: true,
            padding: 14.0,
            columns: 110,
            rows: 34,
            restore_tabs: true,
            confirm_close: true,
        }
    }
}

impl Default for Input {
    fn default() -> Self {
        Self {
            mode: InputMode::Bar,
            style: InputStyle::Bubble,
            tab: Tab::Accept,
            suggestions: true,
            predict_next: true,
            menu_as_you_type: false,
            highlight: true,
        }
    }
}

impl Default for Terminal {
    fn default() -> Self {
        Self {
            shell: None,
            cursor: CursorShape::Bar,
            cursor_blink: true,
            option_as_alt: true,
            secure_input: true,
            scrollback_lines: 10_000,
            max_blocks: 500,
            copy_on_select: false,
        }
    }
}

impl Default for Updates {
    fn default() -> Self {
        Self { automatic: true }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let mut config: Self = toml::from_str(text)?;
        config.font.size = within(config.font.size, FONT_SIZE);
        config.font.line_height = within(config.font.line_height, LINE_HEIGHT);
        config.window.opacity = within(config.window.opacity, OPACITY);
        config.window.blur = within(config.window.blur, BLUR);
        config.window.padding = within(config.window.padding, PADDING);
        config.window.columns = within(config.window.columns, COLUMNS);
        config.window.rows = within(config.window.rows, ROWS);
        config.terminal.scrollback_lines = within(config.terminal.scrollback_lines, SCROLLBACK_LINES);
        config.terminal.max_blocks = within(config.terminal.max_blocks, MAX_BLOCKS);
        // Written by the settings tab to go back to the login shell.
        config.terminal.shell = config.terminal.shell.filter(|shell| !shell.as_os_str().is_empty());
        Ok(config)
    }

    /// Reads the file, or gives the defaults if there is none.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).with_context(|| format!("{} has a mistake", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
        }
    }

    /// The theme to use. `light:A,dark:B` follows the system.
    pub fn theme_name(&self, dark: bool) -> &str {
        let wanted = if dark { "dark" } else { "light" };
        self.theme
            .split(',')
            .filter_map(|part| part.split_once(':'))
            .find_map(|(kind, name)| (kind.trim() == wanted).then(|| name.trim()))
            .unwrap_or(&self.theme)
    }

    /// Whether there is one theme for light mode and one for dark mode.
    pub fn follows_system(&self) -> bool {
        self.theme_name(true) != self.theme && self.theme_name(false) != self.theme
    }

    /// The `theme` setting after picking `name`. While Rain follows the
    /// system, that replaces the theme of one mode and keeps the other.
    pub fn theme_with(&self, name: &str, dark: bool) -> String {
        match (self.follows_system(), dark) {
            (false, _) => name.to_owned(),
            (true, true) => theme_pair(self.theme_name(false), name),
            (true, false) => theme_pair(name, self.theme_name(true)),
        }
    }

    /// Your changes to a theme, and the name they are under.
    pub fn changes_to(&self, theme: &str) -> Option<(&str, &Changes)> {
        let found = self.colors.get_key_value(theme);
        let found = found.or_else(|| self.colors.iter().find(|(name, _)| name.eq_ignore_ascii_case(theme)));
        found.map(|(name, changes)| (name.as_str(), changes))
    }

    /// Changes a colour of a theme, or goes back to the theme's own.
    pub fn set_color(&mut self, theme: &str, part: Part, color: Option<Color>) {
        let changes = self.colors.entry(theme.to_owned()).or_default();
        match color {
            Some(color) => changes.insert(part, color),
            None => changes.remove(&part),
        };
    }
}

/// A `theme` setting that follows the system.
pub fn theme_pair(light: &str, dark: &str) -> String {
    format!("light:{light},dark:{dark}")
}

fn within<T: PartialOrd + Copy>(value: T, range: RangeInclusive<T>) -> T {
    if value < *range.start() {
        *range.start()
    } else if value > *range.end() {
        *range.end()
    } else {
        value
    }
}

/// A number for the settings file, as 0.85 rather than 0.8500000238.
pub fn decimal(value: f32) -> Value {
    ((f64::from(value) * 100.0).round() / 100.0).into()
}

/// Creates the settings file with explanations if there is none yet.
pub fn ensure_file(path: &Path) -> Result<()> {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, TEMPLATE)?;
    }
    Ok(())
}

/// Changes one setting in the file and leaves the rest as it is. `keys` are
/// its section and name.
pub fn save(path: &Path, keys: &[&str], value: Value) -> Result<()> {
    edit(path, |document| {
        let (last, parents) = keys.split_last().context("a setting needs a name")?;
        // Comments at the end are about the section they follow, so they stay
        // above a new one.
        let mut comments = String::new();
        if parents.first().is_some_and(|section| !document.contains_key(section)) {
            comments = document.trailing().as_str().unwrap_or_default().to_owned();
            document.set_trailing("");
        }
        let mut table: &mut dyn toml_edit::TableLike = document.as_table_mut();
        for key in parents {
            let new = || {
                let mut section = toml_edit::Table::new();
                // Without a heading of its own if it only has sections in it.
                section.set_implicit(true);
                section.decor_mut().set_prefix(format!("{comments}\n"));
                toml_edit::Item::Table(section)
            };
            table = table
                .entry(key)
                .or_insert_with(new)
                .as_table_like_mut()
                .with_context(|| format!("{key} is not a section"))?;
        }
        match table.get_mut(last).and_then(|item| item.as_value_mut()) {
            // Keeps a comment that follows the old value.
            Some(old) => {
                let decor = old.decor().clone();
                *old = value;
                *old.decor_mut() = decor;
            }
            None => {
                table.insert(last, toml_edit::Item::Value(value));
            }
        }
        Ok(())
    })
}

/// Takes one setting out of the file, which brings back its default.
pub fn remove(path: &Path, keys: &[&str]) -> Result<()> {
    edit(path, |document| {
        let (last, parents) = keys.split_last().context("a setting needs a name")?;
        let mut table: &mut dyn toml_edit::TableLike = document.as_table_mut();
        for key in parents {
            let Some(section) = table.get_mut(key).and_then(|item| item.as_table_like_mut()) else {
                return Ok(());
            };
            table = section;
        }
        table.remove(last);
        Ok(())
    })
}

fn edit(path: &Path, change: impl FnOnce(&mut toml_edit::DocumentMut) -> Result<()>) -> Result<()> {
    ensure_file(path)?;
    let text = fs::read_to_string(path)?;
    let mut document: toml_edit::DocumentMut = text.parse().context("the settings file has a mistake")?;
    change(&mut document)?;
    let temporary = path.with_extension("toml.tmp");
    fs::write(&temporary, document.to_string())?;
    // Follow a symlink, so a settings file kept in a dotfiles repo stays there.
    fs::rename(&temporary, fs::canonicalize(path)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_template_states_the_real_defaults() {
        assert_eq!(Config::parse(TEMPLATE).unwrap(), Config::default());
        // Uncommenting every setting must change nothing either.
        let mut section = "";
        let mut text = String::new();
        for line in TEMPLATE.lines() {
            if line.starts_with('[') {
                section = line;
            }
            let bare = line.strip_prefix("# ").filter(|bare| {
                bare.split_once(" = ")
                    .is_some_and(|(key, _)| key.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
                    && !matches!(section, "[env]" | "[keys]" | "")
                    && !bare.starts_with("shell")
            });
            text.push_str(bare.unwrap_or(line));
            text.push('\n');
        }
        assert!(text.contains("\nline_height = 1.35"));
        assert_eq!(Config::parse(&text).unwrap(), Config::default());
    }

    #[test]
    fn mistakes_name_the_setting() {
        let error = Config::parse("[font]\nsise = 12").unwrap_err().to_string();
        assert!(error.contains("sise") && error.contains("size"), "{error}");
    }

    #[test]
    fn values_are_kept_in_range() {
        let config = Config::parse("[font]\nsize = 900\n[window]\nopacity = 0").unwrap();
        assert_eq!((config.font.size, config.window.opacity), (72.0, 0.1));
    }

    #[test]
    fn theme_can_follow_the_system() {
        let config = Config { theme: "light:Rain Day, dark:Nord".into(), ..Config::default() };
        assert_eq!(config.theme_name(true), "Nord");
        assert_eq!(config.theme_name(false), "Rain Day");
        assert_eq!(Config::default().theme_name(false), "Rain");
    }

    #[test]
    fn picking_a_theme_keeps_the_one_for_the_other_mode() {
        let one = Config { theme: "Nord".into(), ..Config::default() };
        assert!(!one.follows_system());
        assert_eq!(one.theme_with("Dracula", true), "Dracula");
        let both = Config { theme: "light:Rain Day, dark:Nord".into(), ..Config::default() };
        assert!(both.follows_system());
        assert_eq!(both.theme_with("Dracula", true), "light:Rain Day,dark:Dracula");
        assert_eq!(both.theme_with("Rose Pine Dawn", false), "light:Rose Pine Dawn,dark:Nord");
    }

    #[test]
    fn an_empty_shell_means_the_login_shell() {
        assert_eq!(Config::parse("[terminal]\nshell = \"\"").unwrap(), Config::default());
    }

    #[test]
    fn saving_keeps_comments_and_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rain/config.toml");
        save(&path, &["theme"], "Nord".into()).unwrap();
        save(&path, &["font", "size"], 15.0.into()).unwrap();
        save(&path, &["window", "opacity"], decimal(0.7)).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("theme = \"Nord\""));
        assert!(text.contains("# Any theme by name."));
        assert!(text.contains("opacity = 0.7\n"), "{text}");
        let config = Config::load(&path).unwrap();
        assert_eq!((config.theme.as_str(), config.font.size), ("Nord", 15.0));

        fs::write(&path, "theme = \"A\" # mine\n[font]\nsize = 10\n").unwrap();
        save(&path, &["theme"], "B".into()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "theme = \"B\" # mine\n[font]\nsize = 10\n");
    }

    #[test]
    fn blur_was_once_on_or_off() {
        let blur = |text: &str| Config::parse(&format!("[window]\nblur = {text}")).map(|c| c.window.blur);
        assert_eq!(blur("true").unwrap(), Config::default().window.blur);
        assert_eq!(blur("false").unwrap(), 0.0);
        assert_eq!(blur("0.25").unwrap(), 0.25);
        assert_eq!(blur("1").unwrap(), 1.0);
        assert_eq!(blur("20").unwrap(), 1.0);
        assert!(blur("\"much\"").unwrap_err().to_string().contains("a number from 0 to 1"));
    }

    #[test]
    fn colours_are_kept_for_each_theme() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let (red, blue) = (Color::new(255, 0, 0), Color::new(0, 0, 255));
        save(&path, &["colors", "Rain Blue", "background"], red.to_string().into()).unwrap();
        save(&path, &["colors", "Rain Blue", "bright_red"], blue.to_string().into()).unwrap();
        save(&path, &["colors", "Nord", "accent"], blue.to_string().into()).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let added = "\n[colors.\"Rain Blue\"]\nbackground = \"#ff0000\"\nbright_red = \"#0000ff\"\n\n\
            [colors.Nord]\naccent = \"#0000ff\"\n";
        assert_eq!(text, format!("{TEMPLATE}{added}"));

        let mut expected = Config::default();
        expected.set_color("Rain Blue", Part::Background, Some(red));
        expected.set_color("Rain Blue", Part::Ansi(9), Some(blue));
        expected.set_color("Nord", Part::Accent, Some(blue));
        let config = Config::load(&path).unwrap();
        assert_eq!(config, expected);
        assert_eq!(config.changes_to("rain blue").unwrap().0, "Rain Blue");
        assert!(config.changes_to("Rain").is_none());

        remove(&path, &["colors", "Rain Blue", "background"]).unwrap();
        remove(&path, &["colors", "Dracula", "background"]).unwrap();
        expected.set_color("Rain Blue", Part::Background, None);
        assert_eq!(Config::load(&path).unwrap(), expected);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(TEMPLATE) && !text.contains("background = \"#ff0000\""), "{text}");

        let error = Config::parse("[colors.Nord]\naccent = \"teal\"").unwrap_err().to_string();
        assert!(error.contains("\"teal\" is not a colour"), "{error}");
    }

    #[test]
    fn a_missing_file_means_defaults() {
        assert_eq!(Config::load(Path::new("/nonexistent/config.toml")).unwrap(), Config::default());
    }
}
