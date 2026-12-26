//! Draws terminal rows.

use std::sync::Arc;

use gpui::{
    App, Bounds, Hsla, PathBuilder, Pixels, Point, SharedString, StrikethroughStyle, TextAlign, TextRun,
    UnderlineStyle, Window, fill, point, px, size,
};
use rain_term::{Underline, screen::Row};

use crate::{
    settings::{Metrics, rgb_hsla},
    sprites::{self, Shape},
};

/// Draws a row's cell backgrounds. Done for all rows before any text, so tall
/// glyphs aren't cut off by the row below.
pub fn fills(row: &Row, origin: Point<Pixels>, metrics: &Metrics, window: &mut Window) {
    for run in &row.fills {
        let from = point(origin.x + metrics.cell * f32::from(run.col), origin.y);
        let area = size(metrics.cell * f32::from(run.cells), metrics.line);
        window.paint_quad(fill(Bounds::new(from, area), rgb_hsla(run.color)));
    }
}

pub fn text(row: &Arc<Row>, origin: Point<Pixels>, metrics: &Metrics, window: &mut Window, cx: &mut App) {
    for sprite in &row.sprites {
        let from = point(origin.x + metrics.cell * f32::from(sprite.col), origin.y);
        self::sprite(sprite.ch, from, rgb_hsla(sprite.color), metrics, window);
    }
    for run in &row.text {
        let color = rgb_hsla(run.style.color);
        let mut font = metrics.font.clone();
        if run.style.bold {
            font = font.bold();
        }
        if run.style.italic {
            font = font.italic();
        }
        let underline_color = run.style.underline_color.map_or(color, rgb_hsla);
        let style = TextRun {
            len: run.text.len(),
            font,
            color,
            background_color: None,
            underline: run.style.underline.map(|kind| UnderlineStyle {
                thickness: px(1.0),
                color: Some(underline_color),
                wavy: kind == Underline::Curly,
            }),
            strikethrough: run
                .style
                .strikethrough
                .then_some(StrikethroughStyle { thickness: px(1.0), color: Some(color) }),
        };
        let from = point(origin.x + metrics.cell * f32::from(run.col), origin.y);
        let single = run.text.chars().count() == usize::from(run.cells);
        line(SharedString::from(run.text.clone()), &[style], single, from, metrics, window, cx);
        if run.style.underline == Some(Underline::Double) {
            let below = point(from.x, from.y + metrics.line - px(1.0));
            let style = UnderlineStyle { thickness: px(1.0), color: Some(underline_color), wavy: false };
            window.paint_underline(below, metrics.cell * f32::from(run.cells), &style);
        }
    }
}

/// Draws one line of text. `grid` keeps every character in its own cell.
pub fn line(
    text: SharedString,
    runs: &[TextRun],
    grid: bool,
    origin: Point<Pixels>,
    metrics: &Metrics,
    window: &mut Window,
    cx: &mut App,
) -> Pixels {
    let shaped = window.text_system().shape_line(text, metrics.font_size, runs, grid.then_some(metrics.cell));
    if let Err(error) = shaped.paint(origin, metrics.line, TextAlign::Left, None, window, cx) {
        log::error!("could not draw text: {error}");
    }
    shaped.width()
}

fn sprite(ch: char, origin: Point<Pixels>, color: Hsla, metrics: &Metrics, window: &mut Window) {
    let scale = metrics.scale;
    // Cells aren't a whole number of pixels wide. Rounding both edges the way
    // the neighbours do leaves neither gaps nor overlaps.
    let left = (f32::from(origin.x) * scale).round();
    let right = (f32::from(origin.x + metrics.cell) * scale).round();
    let top = (f32::from(origin.y) * scale).round();
    let height = f32::from(metrics.line) * scale;
    let at = |(x, y): (f32, f32)| point(px((left + x) / scale), px((top + y) / scale));
    for shape in sprites::shapes(ch, right - left, height) {
        match shape {
            Shape::Rect(x, y, w, h, alpha) => {
                let bounds = Bounds::new(at((x, y)), size(px(w / scale), px(h / scale)));
                window.paint_quad(fill(bounds, color.opacity(alpha)));
            }
            Shape::Triangle([a, b, c]) => {
                let mut path = PathBuilder::fill();
                path.move_to(at(a));
                path.line_to(at(b));
                path.line_to(at(c));
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
            Shape::Line([a, b, c], thickness) => {
                let mut path = PathBuilder::stroke(px(thickness / scale));
                path.move_to(at(a));
                path.line_to(at(b));
                path.line_to(at(c));
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
            Shape::Arc([a, corner, b], thickness) => {
                let radius = (corner.0 - b.0).abs().min((corner.1 - a.1).abs());
                let towards = |from: f32, to: f32| from + (to - from).signum() * radius;
                let mut path = PathBuilder::stroke(px(thickness / scale));
                path.move_to(at(a));
                path.line_to(at((corner.0, towards(corner.1, a.1))));
                path.curve_to(at((towards(corner.0, b.0), corner.1)), at(corner));
                path.line_to(at(b));
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        }
    }
}
