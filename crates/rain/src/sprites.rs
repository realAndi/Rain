//! Box drawing, blocks, braille and Powerline characters as geometry.
//!
//! Fonts draw these to their own cell size, which leaves gaps as soon as the
//! line height differs. Rain works out the shapes for its exact cell instead.

/// A shape inside a cell, in device pixels from the cell's top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    /// x, y, width, height and opacity.
    Rect(f32, f32, f32, f32, f32),
    /// A filled triangle.
    Triangle([(f32, f32); 3]),
    /// An open line with this thickness.
    Line([(f32, f32); 3], f32),
    /// A quarter circle between two arms: from, corner, to, thickness.
    Arc([(f32, f32); 3], f32),
}

/// Arms of U+2500 to U+257F as up, right, down, left. 0 is none, 1 light,
/// 2 heavy, 3 double.
const ARMS: [u16; 128] = [
    0o101, 0o202, 0o1010, 0o2020, 0o101, 0o202, 0o1010, 0o2020, 0o101, 0o202, 0o1010, 0o2020, 0o110, 0o210,
    0o120, 0o220, 0o11, 0o12, 0o21, 0o22, 0o1100, 0o1200, 0o2100, 0o2200, 0o1001, 0o1002, 0o2001, 0o2002,
    0o1110, 0o1210, 0o2110, 0o1120, 0o2120, 0o2210, 0o1220, 0o2220, 0o1011, 0o1012, 0o2011, 0o1021, 0o2021,
    0o2012, 0o1022, 0o2022, 0o111, 0o112, 0o211, 0o212, 0o121, 0o122, 0o221, 0o222, 0o1101, 0o1102, 0o1201,
    0o1202, 0o2101, 0o2102, 0o2201, 0o2202, 0o1111, 0o1112, 0o1211, 0o1212, 0o2111, 0o1121, 0o2121, 0o2112,
    0o2211, 0o1122, 0o1221, 0o2212, 0o1222, 0o2122, 0o2221, 0o2222, 0o101, 0o202, 0o1010, 0o2020, 0o303,
    0o3030, 0o310, 0o130, 0o330, 0o13, 0o31, 0o33, 0o1300, 0o3100, 0o3300, 0o1003, 0o3001, 0o3003, 0o1310,
    0o3130, 0o3330, 0o1013, 0o3031, 0o3033, 0o313, 0o131, 0o333, 0o1303, 0o3101, 0o3303, 0o1313, 0o3131,
    0o3333, 0o110, 0o11, 0o1001, 0o1100, 0, 0, 0, 0o1, 0o1000, 0o100, 0o10, 0o2, 0o2000, 0o200, 0o20, 0o201,
    0o1020, 0o102, 0o2010,
];

/// Shapes for a character in a cell of `w` by `h` device pixels.
pub fn shapes(ch: char, w: f32, h: f32) -> Vec<Shape> {
    let mut out = Vec::new();
    match ch {
        '\u{2500}'..='\u{257f}' => lines(ch, w, h, &mut out),
        '\u{2580}'..='\u{259f}' => blocks(ch, w, h, &mut out),
        '\u{2800}'..='\u{28ff}' => braille(ch, w, h, &mut out),
        '\u{e0b0}' => out.push(Shape::Triangle([(0.0, 0.0), (w, h / 2.0), (0.0, h)])),
        '\u{e0b2}' => out.push(Shape::Triangle([(w, 0.0), (0.0, h / 2.0), (w, h)])),
        '\u{e0b1}' => out.push(Shape::Line([(0.0, 0.0), (w, h / 2.0), (0.0, h)], light(w))),
        '\u{e0b3}' => out.push(Shape::Line([(w, 0.0), (0.0, h / 2.0), (w, h)], light(w))),
        _ => {}
    }
    out
}

fn light(w: f32) -> f32 {
    (w / 9.0).round().max(1.0)
}

fn lines(ch: char, w: f32, h: f32, out: &mut Vec<Shape>) {
    let thin = light(w);
    let thick = thin * 2.0 + if thin > 1.0 { 0.0 } else { 1.0 };
    let (cx, cy) = (((w - thin) / 2.0).floor() + thin / 2.0, ((h - thin) / 2.0).floor() + thin / 2.0);
    if matches!(ch, '\u{2571}'..='\u{2573}') {
        if ch != '\u{2572}' {
            out.push(Shape::Line([(w, 0.0), (w / 2.0, h / 2.0), (0.0, h)], thin));
        }
        if ch != '\u{2571}' {
            out.push(Shape::Line([(0.0, 0.0), (w / 2.0, h / 2.0), (w, h)], thin));
        }
        return;
    }
    let code = ARMS[ch as usize - 0x2500];
    let arms = [code >> 9 & 7, code >> 6 & 7, code >> 3 & 7, code & 7];
    let [up, right, down, left] = arms;

    let dashes = match ch {
        '\u{2504}'..='\u{2507}' => 3,
        '\u{2508}'..='\u{250b}' => 4,
        '\u{254c}'..='\u{254f}' => 2,
        _ => 0,
    };
    if dashes > 0 {
        let horizontal = left > 0;
        let size = if left.max(up) == 2 { thick } else { thin };
        let length = if horizontal { w } else { h };
        let step = length / dashes as f32;
        for n in 0..dashes {
            let from = (n as f32 * step + step * 0.15).round();
            let long = (step * 0.7).round().max(1.0);
            out.push(if horizontal {
                Shape::Rect(from, cy - size / 2.0, long, size, 1.0)
            } else {
                Shape::Rect(cx - size / 2.0, from, size, long, 1.0)
            });
        }
        return;
    }
    if matches!(ch, '\u{256d}'..='\u{2570}') {
        let vertical = if down > 0 { (cx, h) } else { (cx, 0.0) };
        let horizontal = if right > 0 { (w, cy) } else { (0.0, cy) };
        out.push(Shape::Arc([vertical, (cx, cy), horizontal], thin));
        return;
    }

    // Each arm runs from its edge of the cell towards the centre. How far it
    // goes depends on what it meets there.
    let gap = (thin * 1.5).round().max(thin + 1.0);
    let half = |weight: u16| match weight {
        0 => 0.0,
        2 => thick / 2.0,
        3 => gap + thin / 2.0,
        _ => thin / 2.0,
    };
    // `before` and `after` are the arms to either side, `opposite` the one
    // across. Distances are from the centre: positive stops short of it.
    let reach = |side: f32, before: u16, after: u16, opposite: u16, weight: u16| -> f32 {
        let (near, far) = if side < 0.0 { (before, after) } else { (after, before) };
        if weight != 3 {
            let across = before.max(after);
            return if across == 3 && before == after && opposite == 0 {
                gap - thin / 2.0
            } else {
                -half(across)
            };
        }
        match (near, far) {
            (3, _) => gap - thin / 2.0,
            (0, 3) => -(gap + thin / 2.0),
            (0, 0) => 0.0,
            _ => -thin / 2.0,
        }
    };
    for (index, weight) in arms.into_iter().enumerate().filter(|(_, weight)| *weight > 0) {
        let opposite = arms[(index + 2) % 4];
        // For vertical arms the neighbours are left and right; for horizontal
        // ones up and down.
        let (before, after) = if index % 2 == 0 { (left, right) } else { (up, down) };
        let strokes: &[(f32, f32)] = match weight {
            3 => &[(-1.0, thin), (1.0, thin)],
            2 => &[(0.0, thick)],
            _ => &[(0.0, thin)],
        };
        for &(side, size) in strokes {
            let offset = side * gap;
            let stop = reach(side, before, after, opposite, weight);
            out.push(match index {
                0 => Shape::Rect(cx + offset - size / 2.0, 0.0, size, cy - stop, 1.0),
                1 => Shape::Rect(cx + stop, cy + offset - size / 2.0, w - cx - stop, size, 1.0),
                2 => Shape::Rect(cx + offset - size / 2.0, cy + stop, size, h - cy - stop, 1.0),
                _ => Shape::Rect(0.0, cy + offset - size / 2.0, cx - stop, size, 1.0),
            });
        }
    }
}

fn blocks(ch: char, w: f32, h: f32, out: &mut Vec<Shape>) {
    let code = ch as u32;
    let eighth = |n: u32, full: f32| (full * n as f32 / 8.0).round();
    let mut rect = |x: f32, y: f32, w: f32, h: f32, alpha: f32| out.push(Shape::Rect(x, y, w, h, alpha));
    match code {
        0x2580 => rect(0.0, 0.0, w, eighth(4, h), 1.0),
        0x2581..=0x2588 => {
            let size = eighth(code - 0x2580, h);
            rect(0.0, h - size, w, size, 1.0);
        }
        0x2589..=0x258f => rect(0.0, 0.0, eighth(0x2590 - code, w), h, 1.0),
        0x2590 => rect(eighth(4, w), 0.0, w - eighth(4, w), h, 1.0),
        0x2591..=0x2593 => rect(0.0, 0.0, w, h, (code - 0x2590) as f32 * 0.25),
        0x2594 => rect(0.0, 0.0, w, eighth(1, h), 1.0),
        0x2595 => rect(w - eighth(1, w), 0.0, eighth(1, w), h, 1.0),
        _ => {
            // Quadrants: upper left, upper right, lower left, lower right.
            let set = [0b0010, 0b0001, 0b1000, 0b1011, 0b1001, 0b1110, 0b1101, 0b0100, 0b0110, 0b0111]
                [(code - 0x2596) as usize];
            let (mx, my) = (eighth(4, w), eighth(4, h));
            for (bit, x, y, w, h) in [
                (0b1000, 0.0, 0.0, mx, my),
                (0b0100, mx, 0.0, w - mx, my),
                (0b0010, 0.0, my, mx, h - my),
                (0b0001, mx, my, w - mx, h - my),
            ] {
                if set & bit != 0 {
                    rect(x, y, w, h, 1.0);
                }
            }
        }
    }
}

fn braille(ch: char, w: f32, h: f32, out: &mut Vec<Shape>) {
    let bits = ch as u32 - 0x2800;
    let size = (w / 4.5).round().max(1.0);
    for (bit, col, row) in
        [(0, 0, 0), (1, 0, 1), (2, 0, 2), (3, 1, 0), (4, 1, 1), (5, 1, 2), (6, 0, 3), (7, 1, 3)]
    {
        if bits & (1 << bit) != 0 {
            let x = (w * (0.25 + 0.5 * col as f32) - size / 2.0).round();
            let y = (h * (0.125 + 0.25 * row as f32) - size / 2.0).round();
            out.push(Shape::Rect(x, y, size, size, 1.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paints a character into a small bitmap.
    fn raster(ch: char, w: usize, h: usize) -> Vec<Vec<bool>> {
        let mut out = vec![vec![false; w]; h];
        for shape in shapes(ch, w as f32, h as f32) {
            if let Shape::Rect(x, y, rw, rh, _) = shape {
                for (py, row) in out.iter_mut().enumerate() {
                    for (px, pixel) in row.iter_mut().enumerate() {
                        let (px, py) = (px as f32 + 0.5, py as f32 + 0.5);
                        *pixel |= px >= x && px < x + rw && py >= y && py < y + rh;
                    }
                }
            }
        }
        out
    }

    /// Which edges of the cell a character reaches: up, right, down, left.
    fn edges(ch: char) -> [usize; 4] {
        let cell = raster(ch, 16, 34);
        let column = |x: usize| cell.iter().filter(|row| row[x]).count();
        let row = |y: usize| cell[y].iter().filter(|on| **on).count();
        [row(0), column(15), row(33), column(0)]
    }

    #[test]
    fn arms_reach_the_edges_their_names_say() {
        for ch in ('\u{2500}'..='\u{257f}')
            .filter(|c| !matches!(c, '\u{2571}'..='\u{2573}' | '\u{256d}'..='\u{2570}'))
        {
            let dashed = matches!(ch, '\u{2504}'..='\u{250b}' | '\u{254c}'..='\u{254f}');
            if dashed {
                continue;
            }
            let code = ARMS[ch as usize - 0x2500];
            let weights = [code >> 9 & 7, code >> 6 & 7, code >> 3 & 7, code & 7];
            // Light is 2 pixels here, heavy 4, double two lines of 2.
            let expected = weights.map(|weight| [0, 2, 4, 4][weight as usize]);
            assert_eq!(edges(ch), expected, "{ch}");
        }
    }

    #[test]
    fn neighbouring_cells_line_up() {
        // The right edge of one character must match the left edge of the next.
        let edge =
            |ch: char, x: usize| -> Vec<bool> { raster(ch, 16, 34).iter().map(|row| row[x]).collect() };
        for (a, b) in [('─', '┐'), ('├', '─'), ('═', '╗'), ('╠', '═'), ('━', '┫'), ('█', '█')]
        {
            assert_eq!(edge(a, 15), edge(b, 0), "{a}{b}");
        }
    }

    #[test]
    fn lines_have_no_holes() {
        for ch in ['┼', '╬', '╔', '╦', '┌', '╋', '╪', '╟', '╒'] {
            let cell = raster(ch, 16, 34);
            // Every lit pixel has a lit neighbour, and the shape is one piece
            // except for the four corners of ╬.
            let mut seen = vec![vec![false; 16]; 34];
            let mut pieces = 0;
            for y in 0..34 {
                for x in 0..16 {
                    if !cell[y][x] || seen[y][x] {
                        continue;
                    }
                    pieces += 1;
                    let mut stack = vec![(x, y)];
                    while let Some((x, y)) = stack.pop() {
                        if x >= 16 || y >= 34 || seen[y][x] || !cell[y][x] {
                            continue;
                        }
                        seen[y][x] = true;
                        stack.extend([
                            (x + 1, y),
                            (x.wrapping_sub(1), y),
                            (x, y + 1),
                            (x, y.wrapping_sub(1)),
                        ]);
                    }
                }
            }
            let expected = match ch {
                '╬' => 4,
                '╦' => 3,
                '╔' => 2,
                '╟' => 2,
                _ => 1,
            };
            assert_eq!(pieces, expected, "{ch}");
        }
    }

    #[test]
    fn blocks_fill_the_right_share() {
        let share = |ch: char| {
            let cell = raster(ch, 16, 32);
            cell.iter().flatten().filter(|on| **on).count() as f32 / 512.0
        };
        assert_eq!(share('█'), 1.0);
        assert_eq!(share('▄'), 0.5);
        assert_eq!(share('▂'), 0.25);
        assert_eq!(share('▌'), 0.5);
        assert_eq!(share('▚'), 0.5);
        assert_eq!(share('▟'), 0.75);
        assert!(raster('▘', 16, 32)[0][0]);
        assert!(raster('▗', 16, 32)[31][15]);
        assert_eq!(shapes('⣿', 16.0, 32.0).len(), 8);
        assert!(shapes('⠀', 16.0, 32.0).is_empty());
    }
}
