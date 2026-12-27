//! The drop from Rain's icon, drawn in characters, faint, in the middle of an
//! empty terminal.

use gpui::{App, Bounds, FontFeatures, Hsla, Pixels, TextAlign, TextRun, Window, point, px};

use crate::settings::Metrics;

/// Smaller panes stay empty.
const SMALLEST: f32 = 170.0;
const TALLEST: f32 = 190.0;
/// The tips on a new pane, with the space above them.
pub const TIPS: f32 = 130.0;

/// How tall a row of characters is. Small, so that enough of them fit to shade
/// the drop, whatever size the terminal's own text has.
const ROW: f32 = 9.0;

/// How tall the drop is in a pane, or nothing if there is no room. The tips
/// need some of it.
pub fn height(pane: Bounds<Pixels>, tips: bool) -> Option<f32> {
    let room = f32::from(pane.size.height) - if tips { TIPS } else { 0.0 };
    let height = (room * 0.5).min(f32::from(pane.size.width) * 0.5).min(TALLEST);
    (room >= SMALLEST).then_some(height)
}

/// Draws it in the colour of the text, so it suits every theme.
pub fn paint(
    pane: Bounds<Pixels>,
    tips: bool,
    text: Hsla,
    metrics: &Metrics,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(height) = height(pane, tips) else { return };
    let up = if tips { px(TIPS / 2.0) } else { px(0.0) };
    let size = px(ROW / 1.2);
    let cell = metrics.cell * (size / metrics.font_size);
    // Joined up, `==` and `--` would no longer be shades.
    let mut font = metrics.font.clone();
    font.features = FontFeatures::disable_ligatures();

    let art = art(height, f32::from(cell), text.l > 0.5);
    let columns = art.first().map_or(0, Vec::len);
    let corner = pane.center() - point(cell * (columns as f32 / 2.0), px(ROW * art.len() as f32 / 2.0) + up);
    for (row, line) in art.iter().enumerate() {
        let runs: Vec<_> = line
            .chunk_by(|a, b| a.face == b.face)
            .map(|part| TextRun {
                len: part.len(),
                font: font.clone(),
                color: text.opacity(if part[0].face { 0.55 } else { 0.24 }),
                background_color: None,
                underline: None,
                strikethrough: None,
            })
            .collect();
        let line: String = line.iter().map(|mark| mark.char).collect();
        let shaped = window.text_system().shape_line(line.into(), size, &runs, Some(cell));
        let at = corner + point(px(0.0), px(ROW * row as f32));
        let _ = shaped.paint(at, px(ROW), TextAlign::Left, None, window, cx);
    }
}

/// One character, which is always ASCII.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Mark {
    char: char,
    /// Part of the prompt in the drop, rather than of the drop.
    face: bool,
}

const NOTHING: Mark = Mark { char: ' ', face: false };

/// From least ink to most.
const RAMP: &[u8] = b".:-=+*#%@";

/// Where the drop is widest, from 0 at the tip to 1 at the bottom, and half its
/// width there as a share of its height. Both as in scripts/icon.swift.
const WIDEST: f32 = 0.67;
const RADIUS: f32 = 0.33;

/// Half the width of the drop, from 0 to 1: a ball, and above it a curve that
/// narrows to a point.
fn outline(down: f32) -> f32 {
    if down <= 0.0 || down >= 1.0 {
        0.0
    } else if down < WIDEST {
        (down / WIDEST * std::f32::consts::FRAC_PI_2).sin().powf(1.35)
    } else {
        (1.0 - ((down - WIDEST) / (1.0 - WIDEST)).powi(2)).sqrt()
    }
}

/// The drop in rows of characters, all as long as each other. `cell` is how wide
/// a character is. `light` text on a dark theme makes a dense character a bright
/// one, and the other way around, so the shading depends on it.
fn art(height: f32, cell: f32, light: bool) -> Vec<Vec<Mark>> {
    let radius = height * RADIUS;
    let rows = (height / ROW).round() as usize;
    // An odd number, so that the tip has a column to itself.
    let columns = (radius / cell).ceil() as usize * 2 + 1;
    let height = rows as f32 * ROW;
    // From the middle of the drop.
    let across = |column: f32| (column - columns as f32 / 2.0) * cell / radius;

    let mut art = vec![vec![NOTHING; columns]; rows];
    for (row, line) in art.iter_mut().enumerate() {
        let down = |part: f32| (row as f32 + part) * ROW / height;
        let middle = down(0.5);
        let half = outline(middle).max(0.01);
        // The outline turned about its axis: how far the surface faces up or down.
        let slope = (outline(middle + 0.01) - outline(middle - 0.01)) / 0.02 * RADIUS;
        let scale = 1.0 / slope.hypot(1.0);
        for (column, mark) in line.iter_mut().enumerate() {
            let samples = [0.125, 0.375, 0.625, 0.875].into_iter().flat_map(|part| {
                let edge = outline(down(part));
                [0.17, 0.5, 0.83].map(|part| across(column as f32 + part).abs() < edge)
            });
            let cover = samples.filter(|inside| *inside).count() as f32 / 12.0;
            if cover < 0.2 {
                continue;
            }
            let x = (across(column as f32 + 0.5) / half).clamp(-0.98, 0.98);
            let (x, y, z) = (x * scale, -slope * scale, (1.0 - x * x).sqrt() * scale);
            // Lit from the upper left. Water lets some of that light out again on
            // the far side, which is what makes it look wet.
            let lit = (-0.5 * x - 0.52 * y + 0.69 * z).max(0.0);
            let shine = (-0.52 * x - 0.42 * y + 0.74 * z).max(0.0).powi(26);
            let through = (0.58 * x + 0.62 * y + 0.53 * z).max(0.0).powi(5);
            let tone = 0.16 + 0.46 * lit + 0.5 * shine + 0.4 * through;
            let ink = if light { tone.min(1.0) } else { 1.06 - tone * 0.86 } * (0.45 + 0.55 * cover);
            let step = (ink.max(0.0) * RAMP.len() as f32) as usize;
            mark.char = RAMP[step.min(RAMP.len() - 1)].into();
        }
    }
    prompt(&mut art, height, cell);
    art
}

/// Cuts the prompt out of the drop, and writes it in the hole.
fn prompt(art: &mut [Vec<Mark>], height: f32, cell: f32) {
    let radius = height * RADIUS;
    let count = |share: f32, least: usize| ((radius * share / cell).round() as usize).max(least);
    let (thick, cursor) = (count(0.21, 2), count(0.5, 3));
    let deep = ((radius * 0.36 / ROW).round() as usize).max(1);
    // The arms lean 45 degrees, whatever shape the characters are.
    let lean = ((ROW / cell).round() as usize).max(1);
    let arm = deep * lean + thick;

    let middle = (height * WIDEST / ROW).round() as usize;
    let Some(left) = art[0].len().checked_sub(arm + 1 + cursor).map(|space| space / 2) else { return };
    let mut write = |row: usize, column: usize, char: char, count: usize| {
        let Some(line) = art.get_mut(row) else { return };
        for (at, mark) in line.iter_mut().enumerate() {
            if (column..column + count).contains(&at) {
                *mark = Mark { char, face: true };
            } else if at + 1 == column || at == column + count {
                *mark = NOTHING;
            }
        }
    };
    for row in 0..=deep * 2 {
        let char = match row.cmp(&deep) {
            std::cmp::Ordering::Less => '\\',
            std::cmp::Ordering::Equal => '>',
            std::cmp::Ordering::Greater => '/',
        };
        write((middle + row).saturating_sub(deep), left + (deep - row.abs_diff(deep)) * lean, char, thick);
    }
    write(middle + deep, left + arm + 1, '_', cursor);
}

#[cfg(test)]
mod tests {
    use gpui::size;

    fn lines(art: &[Vec<Mark>]) -> Vec<String> {
        art.iter().map(|line| line.iter().map(|mark| mark.char).collect()).collect()
    }

    use super::*;

    #[test]
    fn small_panes_stay_empty() {
        let pane =
            |width: f32, height: f32| Bounds::new(point(px(0.0), px(0.0)), size(px(width), px(height)));
        assert_eq!(height(pane(800.0, 160.0), false), None);
        assert_eq!(height(pane(800.0, 250.0), true), None);
        assert_eq!(height(pane(800.0, 250.0), false), Some(125.0));
        assert_eq!(height(pane(200.0, 900.0), false), Some(100.0));
        assert_eq!(height(pane(1800.0, 900.0), true), Some(TALLEST));
    }

    #[test]
    fn the_drop_has_a_tip_and_a_prompt() {
        for height in [SMALLEST / 2.0, 125.0, TALLEST] {
            let art = art(height, 4.5, true);
            let lines = lines(&art);
            assert!(art.iter().all(|line| line.len() == art[0].len()), "{lines:#?}");
            let widths: Vec<_> = lines.iter().map(|line| line.trim().len()).collect();
            let widest = widths.iter().max().unwrap();
            assert!(widths[0] <= 3 && widths[0] > 0, "{lines:#?}");
            assert!(*widest > art.len(), "{lines:#?}");
            let face: String = art.iter().flatten().filter(|mark| mark.face).map(|mark| mark.char).collect();
            assert!(face.contains(">>") && face.contains("___"), "{lines:#?}");
        }
    }

    #[test]
    fn dark_text_shades_the_other_way() {
        // Near the tip on the left, where the light falls.
        let at = |light| {
            let art = art(TALLEST, 4.5, light);
            let line = &art[art.len() / 3];
            let first = line.iter().position(|mark| *mark != NOTHING).unwrap();
            RAMP.iter().position(|step| char::from(*step) == line[first + 3].char).unwrap()
        };
        assert!(at(true) > at(false));
    }
}
