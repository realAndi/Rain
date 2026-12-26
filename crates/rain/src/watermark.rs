//! The drop from Rain's icon, faint, in the middle of an empty terminal.

use gpui::{
    Bounds, Hsla, LineCap, LineJoin, PathBuilder, PathStyle, Pixels, Point, StrokeOptions, Window, point, px,
};

/// Smaller panes stay empty.
const SMALLEST: f32 = 170.0;
const TALLEST: f32 = 190.0;
/// The tips on a new pane, with the space above them.
pub const TIPS: f32 = 130.0;

/// How tall the drop is in a pane, or nothing if there is no room. The tips
/// need some of it.
pub fn height(pane: Bounds<Pixels>, tips: bool) -> Option<f32> {
    let room = f32::from(pane.size.height) - if tips { TIPS } else { 0.0 };
    let height = (room * 0.5).min(f32::from(pane.size.width) * 0.5).min(TALLEST);
    (room >= SMALLEST).then_some(height)
}

/// Draws it in the colour of the text, so it suits every theme.
pub fn paint(pane: Bounds<Pixels>, tips: bool, text: Hsla, window: &mut Window) {
    let Some(height) = height(pane, tips) else { return };
    let up = if tips { px(TIPS / 2.0) } else { px(0.0) };
    // Points are in hundredths of the drop's width, from the middle of its
    // round part, as in scripts/icon.swift.
    let unit = height * 0.33 / 100.0;
    let middle = pane.center() + point(px(0.0), px(height / 2.0 - 100.0 * unit) - up);
    let at = |x: f32, y: f32| middle + point(px(x * unit), px(-y * unit));

    for (x, y, length) in
        [(-150.0, 120.0, 70.0), (-108.0, -28.0, 52.0), (-64.0, 208.0, 42.0), (78.0, 196.0, 44.0)]
            .into_iter()
            .chain([(126.0, 150.0, 62.0), (154.0, 18.0, 74.0), (112.0, -62.0, 40.0), (-172.0, -6.0, 38.0)])
    {
        line(&[at(x, y), at(x, y - length)], px(6.0 * unit), text.opacity(0.05), window);
    }

    let tip = 100.0 / 0.33 - 100.0;
    // Where the curve from the tip bends, as a share of the drop's height.
    let bend = |share: f32| (100.0 / 0.33) * share - 100.0;
    // Distance of a Bézier handle that makes a quarter circle.
    let round = 55.23;
    let mut drop = PathBuilder::fill();
    drop.move_to(at(0.0, tip));
    drop.cubic_bezier_to(at(100.0, 0.0), at(22.0, bend(0.76)), at(100.0, bend(0.56)));
    drop.cubic_bezier_to(at(0.0, -100.0), at(100.0, -round), at(round, -100.0));
    drop.cubic_bezier_to(at(-100.0, 0.0), at(-round, -100.0), at(-100.0, -round));
    drop.cubic_bezier_to(at(0.0, tip), at(-100.0, bend(0.56)), at(-22.0, bend(0.76)));
    drop.close();
    if let Ok(drop) = drop.build() {
        window.paint_path(drop, text.opacity(0.055));
    }
    let width = px(16.0 * unit);
    line(&[at(-48.0, 34.0), at(-12.0, 2.0), at(-48.0, -30.0)], width, text.opacity(0.13), window);
    line(&[at(8.0, -32.0), at(50.0, -32.0)], width, text.opacity(0.13), window);
}

fn line(points: &[Point<Pixels>], width: Pixels, color: Hsla, window: &mut Window) {
    let (line_cap, line_join) = (LineCap::Round, LineJoin::Round);
    let mut path = PathBuilder::fill();
    path.style = PathStyle::Stroke(StrokeOptions {
        line_width: width.into(),
        line_cap,
        line_join,
        ..Default::default()
    });
    path.move_to(points[0]);
    for point in &points[1..] {
        path.line_to(*point);
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use gpui::size;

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
}
