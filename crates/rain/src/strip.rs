//! How the row of tabs moves: tabs grow in, shrink away, and the mark on the
//! current one slides over. Nothing here draws or knows about the window.
//!
//! Places are shares of the row, from 0 to 1, so they fit any width.

use std::time::{Duration, Instant};

const TIME: Duration = Duration::from_millis(220);

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Place {
    pub left: f32,
    pub width: f32,
}

impl Place {
    pub fn right(self) -> f32 {
        self.left + self.width
    }

    fn towards(self, other: Self, share: f32) -> Self {
        let mix = |from: f32, to: f32| from + (to - from) * share;
        Self { left: mix(self.left, other.left), width: mix(self.width, other.width) }
    }
}

#[derive(Debug)]
struct Slot {
    id: u64,
    /// How much of a full tab it was when it last began to change.
    from: f32,
    since: Instant,
    /// Set once the tab is closed. Only its title is left, while it shrinks.
    closed: Option<String>,
}

impl Slot {
    fn weight(&self, now: Instant) -> f32 {
        let to = if self.closed.is_some() { 0.0 } else { 1.0 };
        self.from + (to - self.from) * progress(self.since, now)
    }
}

/// Goes from 0 to 1, fast at first and then settling.
fn progress(since: Instant, now: Instant) -> f32 {
    let share = (now.saturating_duration_since(since).as_secs_f32() / TIME.as_secs_f32()).min(1.0);
    1.0 - (1.0 - share).powi(3)
}

/// A tab as it is drawn right now.
#[derive(Debug, PartialEq)]
pub struct Shown {
    pub place: Place,
    /// How far it has grown, from 0 to 1.
    pub grown: f32,
    pub kind: Kind,
}

#[derive(Debug, PartialEq)]
pub enum Kind {
    /// Its position among the open tabs.
    Open(usize),
    Closed(String),
}

#[derive(Debug, Default)]
pub struct Layout {
    pub tabs: Vec<Shown>,
    /// The mark on the current tab.
    pub mark: Place,
    /// Whether there is more movement to come.
    pub moving: bool,
}

#[derive(Debug, Default)]
pub struct Strip {
    slots: Vec<Slot>,
    next_id: u64,
    /// The tab the mark is on or going to, and where it came from.
    marked: Option<(u64, Place, Instant)>,
    mark: Place,
    /// No movement, for people who asked macOS for less of it.
    still: bool,
}

impl Strip {
    pub fn new(still: bool) -> Self {
        Self { still, ..Self::default() }
    }

    /// Where the open tab at `index` is among all slots.
    fn slot(&self, index: usize) -> usize {
        let open = self.slots.iter().enumerate().filter(|(_, slot)| slot.closed.is_none());
        open.map(|(at, _)| at).nth(index).unwrap_or(self.slots.len())
    }

    /// Call after a tab was added at `index`.
    pub fn opened(&mut self, index: usize, now: Instant) {
        // The first tab is simply there.
        let from = if self.slots.is_empty() || self.still { 1.0 } else { 0.0 };
        let at = self.slot(index);
        self.slots.insert(at, Slot { id: self.next_id, from, since: now, closed: None });
        self.next_id += 1;
    }

    /// Call after the tab at `index` was removed.
    pub fn closed(&mut self, index: usize, title: String, now: Instant) {
        let at = self.slot(index);
        if self.still {
            self.slots.remove(at);
        } else if let Some(slot) = self.slots.get_mut(at) {
            (slot.from, slot.since, slot.closed) = (slot.weight(now), now, Some(title));
        }
    }

    /// Whether the row has anything to show besides a single tab.
    pub fn is_needed(&self, now: Instant) -> bool {
        self.slots.iter().filter(|slot| slot.closed.is_none() || slot.weight(now) > 0.0).count() > 1
    }

    /// Where everything is at the moment. `active` is the current open tab.
    pub fn layout(&mut self, active: usize, now: Instant) -> Layout {
        self.slots.retain(|slot| slot.closed.is_none() || slot.weight(now) > 0.0);
        let total: f32 = self.slots.iter().map(|slot| slot.weight(now)).sum();
        let mut moving = self.slots.iter().any(|slot| progress(slot.since, now) < 1.0 && slot.from != 1.0)
            || self.slots.iter().any(|slot| slot.closed.is_some());

        let (mut left, mut open) = (0.0, 0);
        let mut tabs = Vec::with_capacity(self.slots.len());
        for slot in &self.slots {
            let grown = slot.weight(now);
            let place = Place { left, width: grown / total.max(f32::EPSILON) };
            left = place.right();
            let kind = match &slot.closed {
                Some(title) => Kind::Closed(title.clone()),
                None => {
                    open += 1;
                    Kind::Open(open - 1)
                }
            };
            tabs.push(Shown { place, grown, kind });
        }

        let at = self.slot(active);
        if let (Some(slot), Some(tab)) = (self.slots.get(at), tabs.get(at)) {
            let marked = match self.marked {
                Some(marked) if marked.0 == slot.id => marked,
                Some(_) if !self.still => (slot.id, self.mark, now),
                // Nowhere to come from.
                _ => (slot.id, tab.place, now.checked_sub(TIME).unwrap_or(now)),
            };
            let (_, from, since) = marked;
            self.marked = Some(marked);
            let share = if self.still { 1.0 } else { progress(since, now) };
            // The tab itself may be moving too, so aim for where it is now.
            self.mark = from.towards(tab.place, share);
            moving |= share < 1.0;
        }
        Layout { tabs, mark: self.mark, moving }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LATER: Duration = Duration::from_secs(1);
    const HALFWAY: Duration = Duration::from_millis(60);

    fn close_to(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.001
    }

    fn strip(tabs: usize, now: Instant) -> Strip {
        let mut strip = Strip::default();
        for index in 0..tabs {
            strip.opened(index, now);
        }
        strip.layout(0, now + LATER);
        strip
    }

    /// The row is always full, without gaps or overlaps.
    fn check(layout: &Layout) {
        let mut left = 0.0;
        for tab in &layout.tabs {
            assert!(close_to(tab.place.left, left), "{layout:?}");
            left = tab.place.right();
        }
        assert!(close_to(left, 1.0), "{layout:?}");
        assert!(layout.mark.left > -0.001 && layout.mark.right() < 1.001, "{layout:?}");
    }

    #[test]
    fn resting_tabs_have_equal_shares() {
        let now = Instant::now();
        let layout = strip(4, now).layout(2, now + LATER * 2);
        check(&layout);
        assert!(layout.tabs.iter().all(|tab| close_to(tab.place.width, 0.25)));
        assert_eq!(layout.tabs[2].kind, Kind::Open(2));
    }

    #[test]
    fn a_new_tab_grows_in() {
        let now = Instant::now();
        let mut strip = strip(1, now);
        let now = now + LATER;
        assert!(!strip.is_needed(now));
        strip.opened(1, now);
        assert!(strip.is_needed(now));
        let layout = strip.layout(1, now);
        check(&layout);
        assert!(layout.moving && close_to(layout.tabs[1].place.width, 0.0));
        let layout = strip.layout(1, now + HALFWAY);
        check(&layout);
        assert!((0.1..0.5).contains(&layout.tabs[1].place.width), "{layout:?}");
        let layout = strip.layout(1, now + LATER);
        assert!(!layout.moving && close_to(layout.tabs[1].place.width, 0.5));
        assert_eq!(layout.mark, layout.tabs[1].place);
    }

    #[test]
    fn a_closed_tab_shrinks_away() {
        let now = Instant::now();
        let mut strip = strip(2, now);
        let now = now + LATER;
        strip.closed(0, "gone".into(), now);
        let layout = strip.layout(0, now + HALFWAY);
        check(&layout);
        assert_eq!(layout.tabs[0].kind, Kind::Closed("gone".into()));
        assert_eq!(layout.tabs[1].kind, Kind::Open(0));
        assert!(layout.moving && strip.is_needed(now + HALFWAY));
        let layout = strip.layout(0, now + LATER);
        assert_eq!(layout.tabs.len(), 1);
        assert!(!layout.moving && !strip.is_needed(now + LATER));
    }

    #[test]
    fn the_mark_slides_and_can_turn_around() {
        let now = Instant::now();
        let mut strip = strip(4, now);
        let now = now + LATER;
        assert!(close_to(strip.layout(0, now).mark.left, 0.0));
        strip.layout(3, now);
        let there = strip.layout(3, now + HALFWAY).mark.left;
        assert!((0.1..0.75).contains(&there), "{there}");
        // It goes back from where it is, without a jump.
        let back = strip.layout(0, now + HALFWAY).mark.left;
        assert!(close_to(there, back), "{there} {back}");
        let layout = strip.layout(0, now + LATER);
        assert!(!layout.moving && close_to(layout.mark.left, 0.0));
    }

    #[test]
    fn tabs_can_come_and_go_at_once() {
        let mut now = Instant::now();
        let mut strip = strip(3, now);
        for step in 0..40 {
            now += Duration::from_millis(30);
            match step % 4 {
                0 => strip.opened(step % 3, now),
                2 => strip.closed(step % 2, String::new(), now),
                _ => {}
            }
            check(&strip.layout(step % 2, now));
        }
        // Everything comes to rest in the end.
        strip.layout(0, now);
        let layout = strip.layout(0, now + LATER);
        assert!(!layout.moving);
        assert_eq!((layout.tabs.len(), layout.mark), (3, layout.tabs[0].place));
    }

    #[test]
    fn nothing_moves_if_that_is_unwanted() {
        let now = Instant::now();
        let mut strip = Strip::new(true);
        for index in 0..3 {
            strip.opened(index, now);
        }
        let layout = strip.layout(2, now);
        assert!(!layout.moving && close_to(layout.mark.left, 2.0 / 3.0));
        strip.closed(0, String::new(), now);
        let layout = strip.layout(0, now);
        assert!(!layout.moving && layout.tabs.len() == 2 && close_to(layout.mark.left, 0.0));
    }
}
