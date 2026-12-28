//! Draws terminal rows.

use gpui::{
    App, Bounds, Font, Hsla, PathBuilder, Pixels, Point, SharedString, StrikethroughStyle, TextAlign,
    TextRun, UnderlineStyle, Window, fill, point, px, size,
};
use rain_term::{
    Underline,
    screen::{self, Row},
};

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

/// Draws a row's text and the characters that Rain draws itself. All rows go
/// into one layer, so GPUI doesn't look for a place for each glyph.
pub fn text(row: &Row, origin: Point<Pixels>, metrics: &Metrics, window: &mut Window, cx: &mut App) {
    for sprite in &row.sprites {
        let from = point(origin.x + metrics.cell * f32::from(sprite.col), origin.y);
        self::sprite(sprite.ch, from, rgb_hsla(sprite.color), metrics, window);
    }
    let mut stretch: Option<Stretch> = None;
    for run in &row.text {
        if !Stretch::takes(run) {
            self::run(run, origin, metrics, window, cx);
        } else if let Some(stretch) = stretch.as_mut().filter(|stretch| stretch.joins(run, metrics.ligatures))
        {
            stretch.push(run);
        } else if let Some(done) = stretch.replace(Stretch::new(run)) {
            done.paint(origin, metrics, window);
        }
    }
    if let Some(stretch) = stretch {
        stretch.paint(origin, metrics, window);
    }
}

/// Neighbouring runs that only differ in colour. The font has no use for
/// that, and giving it a whole row takes about as long as giving it a word.
struct Stretch {
    col: u16,
    bold: bool,
    italic: bool,
    /// One byte for each cell.
    text: String,
    /// Where each colour ends.
    colors: Vec<(usize, Hsla)>,
}

impl Stretch {
    /// Other scripts can change direction or come from another font, and lines
    /// go with a run's own text.
    fn takes(run: &screen::TextRun) -> bool {
        let style = &run.style;
        style.underline.is_none()
            && !style.strikethrough
            && run.text.is_ascii()
            && run.text.len() == usize::from(run.cells)
    }

    fn new(run: &screen::TextRun) -> Self {
        let (bold, italic) = (run.style.bold, run.style.italic);
        let mut stretch = Self { col: run.col, bold, italic, text: String::new(), colors: Vec::new() };
        stretch.push(run);
        stretch
    }

    fn end(&self) -> usize {
        usize::from(self.col) + self.text.len()
    }

    /// Characters in two colours can't be drawn as one, so with ligatures a
    /// stretch only goes on after a gap.
    fn joins(&self, run: &screen::TextRun, ligatures: bool) -> bool {
        let gap = usize::from(run.col) > self.end();
        (self.bold, self.italic) == (run.style.bold, run.style.italic) && (gap || !ligatures)
    }

    fn push(&mut self, run: &screen::TextRun) {
        let gap = usize::from(run.col) - self.end();
        self.text.extend(std::iter::repeat_n(' ', gap));
        self.text.push_str(&run.text);
        self.colors.push((self.text.len(), rgb_hsla(run.style.color)));
    }

    fn paint(self, origin: Point<Pixels>, metrics: &Metrics, window: &mut Window) {
        let run = TextRun {
            len: self.text.len(),
            font: styled(&metrics.font, self.bold, self.italic),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let blank: Vec<bool> = self.text.bytes().map(|byte| byte == b' ').collect();
        let shaped = window.text_system().shape_line(self.text.into(), metrics.font_size, &[run], None);
        // The same place that GPUI gives a line of text.
        let baseline = origin.y + (metrics.line - shaped.ascent - shaped.descent) / 2.0 + shaped.ascent;
        let left = origin.x + metrics.cell * f32::from(self.col);
        let mut colors = self.colors.into_iter().peekable();
        // Several glyphs can make up a character. They keep their distance.
        let (mut at, mut from) = (usize::MAX, px(0.0));
        for run in &shaped.runs {
            for glyph in &run.glyphs {
                if glyph.index != at {
                    (at, from) = (glyph.index, glyph.position.x);
                }
                if blank[at] {
                    continue;
                }
                while colors.next_if(|(end, _)| *end <= at).is_some() {}
                let Some((_, color)) = colors.peek() else { break };
                let x = left + metrics.cell * at as f32 + (glyph.position.x - from);
                let place = point(x, baseline + glyph.position.y);
                let painted = window.paint_glyph(place, run.font_id, glyph.id, metrics.font_size, *color);
                if let Err(error) = painted {
                    log::error!("could not draw text: {error}");
                }
            }
        }
    }
}

fn styled(font: &Font, bold: bool, italic: bool) -> Font {
    let mut font = font.clone();
    if bold {
        font = font.bold();
    }
    if italic {
        font = font.italic();
    }
    font
}

/// Draws a run on its own, with the lines that go with it.
fn run(run: &screen::TextRun, origin: Point<Pixels>, metrics: &Metrics, window: &mut Window, cx: &mut App) {
    let color = rgb_hsla(run.style.color);
    let underline_color = run.style.underline_color.map_or(color, rgb_hsla);
    let style = TextRun {
        len: run.text.len(),
        font: styled(&metrics.font, run.style.bold, run.style.italic),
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

#[cfg(test)]
mod tests {
    use rain_term::{Rgb, screen::RunStyle};

    use super::*;

    fn run(col: u16, text: &str, red: u8) -> screen::TextRun {
        let style = RunStyle {
            color: Rgb { r: red, g: 0, b: 0 },
            bold: false,
            italic: false,
            underline: None,
            underline_color: None,
            strikethrough: false,
        };
        screen::TextRun { col, cells: text.chars().count() as u16, text: text.to_owned(), style }
    }

    #[test]
    fn colours_share_a_stretch() {
        let mut stretch = Stretch::new(&run(2, "let", 1));
        assert!(stretch.joins(&run(5, "=", 2), false));
        stretch.push(&run(5, "=", 2));
        stretch.push(&run(9, "x", 3));
        assert_eq!(stretch.text, "let=   x");
        let red = |red| rgb_hsla(Rgb { r: red, g: 0, b: 0 });
        assert_eq!(stretch.colors, [(3, red(1)), (4, red(2)), (8, red(3))]);
    }

    #[test]
    fn ligatures_stay_within_a_colour() {
        let stretch = Stretch::new(&run(0, "a-", 1));
        assert!(!stretch.joins(&run(2, ">", 2), true), "this would make an arrow");
        assert!(stretch.joins(&run(3, ">", 2), true));
    }

    #[test]
    fn a_stretch_has_one_font() {
        let stretch = Stretch::new(&run(0, "a", 1));
        for (bold, italic) in [(true, false), (false, true)] {
            let mut other = run(1, "b", 1);
            (other.style.bold, other.style.italic) = (bold, italic);
            assert!(!stretch.joins(&other, false));
        }
    }

    #[test]
    fn only_plain_text_goes_into_a_stretch() {
        assert!(Stretch::takes(&run(0, "a b", 1)));
        for text in ["é", "世", "→", "שלום"] {
            assert!(!Stretch::takes(&run(0, text, 1)), "{text}");
        }
        let mut lined = run(0, "a", 1);
        lined.style.underline = Some(Underline::Single);
        assert!(!Stretch::takes(&lined));
        lined.style.underline = None;
        lined.style.strikethrough = true;
        assert!(!Stretch::takes(&lined));
    }
}
