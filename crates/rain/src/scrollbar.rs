//! The scroll bar beside a pane's output: where it is, and what dragging it
//! means. Scrolling counts from the end, so 0 is at the newest output.

use gpui::{Bounds, Pixels, Point, point, px, size};

/// How much of the right edge belongs to the bar. The text ends before it,
/// unless there is no margin.
const LANE: f32 = 12.0;
/// Long output would make the thumb too small to grab.
const SHORTEST: f32 = 28.0;
/// Between the thumb and the ends of the lane.
const GAP: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scrollbar {
    pub lane: Bounds<Pixels>,
    /// As wide as the lane. What is drawn is narrower.
    pub thumb: Bounds<Pixels>,
    /// As far from the end as it goes.
    limit: Pixels,
}

impl Scrollbar {
    /// There is none if everything fits.
    pub fn new(bounds: Bounds<Pixels>, total: Pixels, scroll: Pixels) -> Option<Self> {
        let limit = total - bounds.size.height;
        if limit <= px(0.5) {
            return None;
        }
        let lane = Bounds::new(
            point(bounds.right() - px(LANE), bounds.top() + px(GAP)),
            size(px(LANE), bounds.size.height - px(GAP * 2.0)),
        );
        let tall = lane.size.height;
        let height = (tall * (bounds.size.height / total)).max(px(SHORTEST)).min(tall);
        let up = (scroll / limit).clamp(0.0, 1.0);
        let top = lane.top() + (tall - height) * (1.0 - up);
        let thumb = Bounds::new(point(lane.left(), top), size(px(LANE), height));
        Some(Self { lane, thumb, limit })
    }

    pub fn contains(&self, at: Point<Pixels>) -> bool {
        self.lane.contains(&at)
    }

    /// Where on the thumb a press takes hold. One beside the thumb brings its
    /// middle there.
    pub fn grip(&self, at: Point<Pixels>) -> Pixels {
        if self.thumb.contains(&at) { at.y - self.thumb.top() } else { self.thumb.size.height / 2.0 }
    }

    /// How far to scroll for the thumb to be at the pointer.
    pub fn scroll_at(&self, y: Pixels, grip: Pixels) -> Pixels {
        let travel = self.lane.size.height - self.thumb.size.height;
        if travel <= px(0.0) {
            return px(0.0);
        }
        let down = ((y - grip - self.lane.top()) / travel).clamp(0.0, 1.0);
        self.limit * (1.0 - down)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Bounds<Pixels> {
        Bounds::new(point(px(10.0), px(50.0)), size(px(600.0), px(400.0)))
    }

    #[test]
    fn it_is_only_there_when_needed() {
        assert_eq!(Scrollbar::new(area(), px(399.0), px(0.0)), None);
        assert_eq!(Scrollbar::new(area(), px(400.0), px(0.0)), None);
        assert!(Scrollbar::new(area(), px(420.0), px(0.0)).is_some());
    }

    #[test]
    fn the_thumb_is_at_the_ends_when_the_view_is() {
        let newest = Scrollbar::new(area(), px(4000.0), px(0.0)).unwrap();
        assert_eq!(newest.thumb.bottom(), newest.lane.bottom());
        let oldest = Scrollbar::new(area(), px(4000.0), px(3600.0)).unwrap();
        assert_eq!(oldest.thumb.top(), oldest.lane.top());
        // Never too small to grab, nor out of its lane.
        let long = Scrollbar::new(area(), px(4_000_000.0), px(1_000_000.0)).unwrap();
        assert_eq!(long.thumb.size.height, px(SHORTEST));
        assert!(long.thumb.top() > long.lane.top() && long.thumb.bottom() < long.lane.bottom());
    }

    #[test]
    fn dragging_undoes_what_it_shows() {
        for scroll in [0.0, 1.0, 777.0, 3600.0] {
            let bar = Scrollbar::new(area(), px(4000.0), px(scroll)).unwrap();
            let held = bar.thumb.origin + point(px(3.0), px(9.0));
            let grip = bar.grip(held);
            assert!((bar.scroll_at(held.y, grip) - px(scroll)).abs() < px(0.1), "{scroll}");
            // All the way down is exactly the end, so new output is followed.
            assert_eq!(bar.scroll_at(px(9999.0), grip), px(0.0));
            assert_eq!(bar.scroll_at(px(-9999.0), grip), px(3600.0));
        }
    }

    #[test]
    fn a_press_beside_the_thumb_brings_it_there() {
        let bar = Scrollbar::new(area(), px(4000.0), px(0.0)).unwrap();
        let at = point(bar.lane.left(), bar.lane.center().y);
        let scroll = bar.scroll_at(at.y, bar.grip(at));
        assert!((scroll - px(1800.0)).abs() < px(1.0), "{scroll:?}");
    }
}
