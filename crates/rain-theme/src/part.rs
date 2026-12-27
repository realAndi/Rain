//! The colours of a theme that can be changed one by one.

use std::collections::BTreeMap;

use anyhow::Context;
use serde::Deserialize;

use crate::theme::{Color, Theme};

/// Changes to a theme's colours.
pub type Changes = BTreeMap<Part, Color>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub enum Part {
    Background,
    Foreground,
    Accent,
    Cursor,
    Selection,
    /// One of the 16 that programs choose from.
    Ansi(u8),
}

const ANSI: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];

impl Part {
    pub const MAIN: [Self; 5] =
        [Self::Background, Self::Foreground, Self::Accent, Self::Cursor, Self::Selection];

    pub fn ansi() -> impl Iterator<Item = Self> {
        (0..16).map(Self::Ansi)
    }

    pub fn all() -> impl Iterator<Item = Self> {
        Self::MAIN.into_iter().chain(Self::ansi())
    }

    /// What it is called in the settings file.
    pub fn name(self) -> String {
        match self {
            Self::Background => "background".to_owned(),
            Self::Foreground => "foreground".to_owned(),
            Self::Accent => "accent".to_owned(),
            Self::Cursor => "cursor".to_owned(),
            Self::Selection => "selection".to_owned(),
            Self::Ansi(index @ 0..8) => ANSI[usize::from(index)].to_owned(),
            Self::Ansi(index) => format!("bright_{}", ANSI[usize::from(index % 8)]),
        }
    }

    /// What it is called on screen.
    pub fn label(self) -> String {
        if self == Self::Foreground {
            return "Text".to_owned();
        }
        let name = self.name().replace('_', " ");
        name[..1].to_uppercase() + &name[1..]
    }
}

impl Part {
    /// Where it shows, for the ones whose name doesn't say.
    pub fn purpose(self) -> &'static str {
        match self {
            Self::Background => "Behind everything",
            Self::Foreground => "What programs print",
            Self::Accent => "The prompt, buttons and highlights",
            Self::Cursor => "Where you type",
            Self::Selection => "Behind selected text",
            Self::Ansi(_) => "",
        }
    }
}

impl TryFrom<String> for Part {
    type Error = anyhow::Error;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::all().find(|part| part.name() == name).with_context(|| {
            let names: Vec<_> = Self::all().map(Self::name).collect();
            format!("a theme has no colour called {name:?}, only {}", names.join(", "))
        })
    }
}

impl Theme {
    pub fn part(&self, part: Part) -> Color {
        match part {
            Part::Background => self.background,
            Part::Foreground => self.foreground,
            Part::Accent => self.accent,
            Part::Cursor => self.cursor,
            Part::Selection => self.selection,
            Part::Ansi(index) => self.ansi[usize::from(index % 16)],
        }
    }

    pub fn with(mut self, changes: &Changes) -> Self {
        for (part, color) in changes {
            *match part {
                Part::Background => &mut self.background,
                Part::Foreground => &mut self.foreground,
                Part::Accent => &mut self.accent,
                Part::Cursor => &mut self.cursor,
                Part::Selection => &mut self.selection,
                Part::Ansi(index) => &mut self.ansi[usize::from(index % 16)],
            } = *color;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Library;

    #[test]
    fn every_part_can_be_named_and_changed() {
        let theme = Library::default_theme(true);
        let new = Color::new(1, 2, 3);
        for part in Part::all() {
            assert_eq!(Part::try_from(part.name()).unwrap(), part);
            let changed = theme.clone().with(&Changes::from([(part, new)]));
            for other in Part::all() {
                let expected = if other == part { new } else { theme.part(other) };
                assert_eq!(changed.part(other), expected, "{part:?} {other:?}");
            }
        }
        assert_eq!(Part::Ansi(1).name(), "red");
        assert_eq!(Part::Ansi(12).name(), "bright_blue");
        assert_eq!(Part::Ansi(12).label(), "Bright blue");
        assert_eq!(Part::Foreground.label(), "Text");
        assert!(Part::try_from("purple".to_owned()).unwrap_err().to_string().contains("magenta"));
    }
}
