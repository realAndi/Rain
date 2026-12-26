//! Remembers how large the last window was and where, for the next one.

use std::{fs, path::PathBuf};

use anyhow::Result;
use gpui::{App, Bounds, DisplayId, Pixels, Window, point, px, size};

use crate::settings::Settings;

/// How far a second window is from the one before it.
const STEP: f32 = 24.0;

#[derive(Debug, Clone, PartialEq)]
struct Placement {
    /// The settings it replaces. Once they change, they count again.
    columns: u16,
    rows: u16,
    /// Relative to the display.
    bounds: Bounds<Pixels>,
    display: String,
}

impl Placement {
    fn parse(text: &str) -> Option<Self> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let [columns, rows, x, y, width, height, display] = words[..] else { return None };
        let number = |word: &str| word.parse::<f32>().ok().filter(|number| number.is_finite()).map(px);
        Some(Self {
            columns: columns.parse().ok()?,
            rows: rows.parse().ok()?,
            bounds: Bounds::new(point(number(x)?, number(y)?), size(number(width)?, number(height)?)),
            display: display.to_owned(),
        })
    }

    fn write(&self) -> String {
        let Bounds { origin, size } = self.bounds;
        let [x, y, width, height] = [origin.x, origin.y, size.width, size.height].map(f32::from);
        format!("{} {} {x} {y} {width} {height} {}", self.columns, self.rows, self.display)
    }
}

fn file(cx: &App) -> PathBuf {
    cx.global::<Settings>().paths.data.join("window")
}

/// Moves and shrinks a window so that all of it is in `area`.
fn fit(window: Bounds<Pixels>, area: Bounds<Pixels>) -> Bounds<Pixels> {
    let size = window.size.min(&area.size);
    let furthest = area.bottom_right() - point(size.width, size.height);
    let x = window.origin.x.min(furthest.x).max(area.origin.x);
    let y = window.origin.y.min(furthest.y).max(area.origin.y);
    Bounds::new(point(x, y), size)
}

/// Where to open a window: at a place it had before, or else near the one that
/// was last moved or resized.
pub fn load(place: Option<&str>, cx: &App) -> Option<(Bounds<Pixels>, DisplayId)> {
    let placement = match place {
        Some(place) => Placement::parse(place)?,
        None => Placement::parse(&fs::read_to_string(file(cx)).ok()?)?,
    };
    let config = &cx.global::<Settings>().config.window;
    if (placement.columns, placement.rows) != (config.columns, config.rows) {
        return None;
    }
    let mut bounds = placement.bounds;
    let known = |display: &std::rc::Rc<dyn gpui::PlatformDisplay>| {
        display.uuid().is_ok_and(|id| id.to_string() == placement.display)
    };
    let display = match cx.displays().into_iter().find(known) {
        Some(display) => display,
        // It was on a screen that isn't there now.
        None => {
            let display = cx.primary_display()?;
            bounds = Bounds::centered_at(display.visible_bounds().center(), bounds.size);
            display
        }
    };
    if place.is_none() && !cx.windows().is_empty() {
        bounds.origin += point(px(STEP), px(STEP));
    }
    Some((fit(bounds, display.visible_bounds()), display.id()))
}

/// A window's size and place, in the form that `load` takes.
pub fn of(window: &Window, cx: &App) -> Option<String> {
    let config = &cx.global::<Settings>().config.window;
    let placement = Placement {
        columns: config.columns,
        rows: config.rows,
        // In full screen, this is the size to go back to.
        bounds: window.window_bounds().get_bounds(),
        display: window.display(cx)?.uuid().ok()?.to_string(),
    };
    Some(placement.write())
}

/// Remembers a place for windows that have none of their own.
pub fn save(place: &str, cx: &App) -> Result<()> {
    let file = file(cx);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(fs::write(file, format!("{place}\n"))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    #[test]
    fn placements_read_back_the_same() {
        let placement = Placement {
            columns: 110,
            rows: 34,
            bounds: bounds(-20.0, 31.5, 1880.0, 1040.0),
            display: "37D8832A-2D66".into(),
        };
        assert_eq!(Placement::parse(&placement.write()), Some(placement));
        for broken in ["", "110 34", "110 34 0 0 NaN 5 x", "a b c d e f g"] {
            assert_eq!(Placement::parse(broken), None, "{broken:?}");
        }
    }

    #[test]
    fn windows_stay_on_the_screen() {
        let screen = bounds(0.0, 30.0, 1000.0, 700.0);
        let inside = bounds(100.0, 100.0, 500.0, 300.0);
        assert_eq!(fit(inside, screen), inside);
        assert_eq!(fit(bounds(900.0, 650.0, 500.0, 300.0), screen), bounds(500.0, 430.0, 500.0, 300.0));
        assert_eq!(fit(bounds(-50.0, 0.0, 500.0, 300.0), screen), bounds(0.0, 30.0, 500.0, 300.0));
        assert_eq!(fit(bounds(10.0, 40.0, 1880.0, 1040.0), screen), screen);
    }
}
