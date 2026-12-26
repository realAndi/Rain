//! The arrangement of panes in a tab: rows and columns, nested as needed.
//! Generic over what a pane is, so it can be tested without a window, and
//! saved with a directory for each pane.

use serde::{Deserialize, Serialize};

/// Which way a split divides its space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    /// Side by side.
    Horizontal,
    /// One above the other.
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Horizontal,
            Self::Up | Self::Down => Axis::Vertical,
        }
    }

    fn is_forward(self) -> bool {
        matches!(self, Self::Right | Self::Down)
    }
}

/// A part of the tab, as fractions of its size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Area {
    pub const WHOLE: Self = Self { x: 0.0, y: 0.0, width: 1.0, height: 1.0 };

    fn along(&self, axis: Axis) -> (f32, f32) {
        match axis {
            Axis::Horizontal => (self.x, self.width),
            Axis::Vertical => (self.y, self.height),
        }
    }

    fn slice(&self, axis: Axis, from: f32, share: f32) -> Self {
        match axis {
            Axis::Horizontal => Self { x: self.x + self.width * from, width: self.width * share, ..*self },
            Axis::Vertical => Self { y: self.y + self.height * from, height: self.height * share, ..*self },
        }
    }
}

/// Names a divider: the split it belongs to, as the way down to it from the
/// root, and the child before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DividerId {
    path: Vec<usize>,
    before: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Divider {
    pub id: DividerId,
    pub axis: Axis,
    /// The space of the two neighbours together.
    pub area: Area,
    /// Where the divider is in that space, from 0 to 1.
    pub at: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Node<T> {
    Leaf(T),
    /// Children with their shares, which add up to 1. Never fewer than two,
    /// and never a split along the same axis.
    Split(Axis, Vec<(f32, Self)>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Splits<T> {
    root: Node<T>,
}

/// Panes can't be dragged smaller than this share of their split.
const SMALLEST: f32 = 0.08;

impl<T: Clone + PartialEq> Splits<T> {
    pub fn new(pane: T) -> Self {
        Self { root: Node::Leaf(pane) }
    }

    /// The same arrangement of something else, made in reading order. `None`
    /// if there is nothing for one of the panes.
    pub fn try_map<U>(&self, mut with: impl FnMut(&T) -> Option<U>) -> Option<Splits<U>> {
        fn walk<T, U>(node: &Node<T>, with: &mut impl FnMut(&T) -> Option<U>) -> Option<Node<U>> {
            Some(match node {
                Node::Leaf(pane) => Node::Leaf(with(pane)?),
                Node::Split(axis, children) => {
                    let children = children.iter().map(|(share, child)| Some((*share, walk(child, with)?)));
                    Node::Split(*axis, children.collect::<Option<_>>()?)
                }
            })
        }
        Some(Splits { root: walk(&self.root, &mut with)? })
    }

    /// Whether this is something the other functions could have made. What was
    /// read from a file may not be.
    pub fn is_sound(&self) -> bool {
        fn walk<T>(node: &Node<T>, outer: Option<Axis>) -> bool {
            let Node::Split(axis, children) = node else { return true };
            let total: f32 = children.iter().map(|(share, _)| share).sum();
            children.len() > 1
                && outer != Some(*axis)
                && (total - 1.0).abs() < 0.01
                && children.iter().all(|(share, child)| *share > 0.0 && walk(child, Some(*axis)))
        }
        walk(&self.root, None)
    }

    /// Every pane and its area, in reading order.
    pub fn panes(&self) -> Vec<(T, Area)> {
        fn walk<T: Clone>(node: &Node<T>, area: Area, out: &mut Vec<(T, Area)>) {
            match node {
                Node::Leaf(pane) => out.push((pane.clone(), area)),
                Node::Split(axis, children) => {
                    let mut from = 0.0;
                    for (share, child) in children {
                        walk(child, area.slice(*axis, from, *share), out);
                        from += share;
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, Area::WHOLE, &mut out);
        out
    }

    pub fn dividers(&self) -> Vec<Divider> {
        fn walk<T>(node: &Node<T>, area: Area, path: &mut Vec<usize>, out: &mut Vec<Divider>) {
            let Node::Split(axis, children) = node else { return };
            let mut from = 0.0;
            for (index, (share, child)) in children.iter().enumerate() {
                path.push(index);
                walk(child, area.slice(*axis, from, *share), path, out);
                path.pop();
                if let Some((next, _)) = children.get(index + 1) {
                    out.push(Divider {
                        id: DividerId { path: path.clone(), before: index },
                        axis: *axis,
                        area: area.slice(*axis, from, share + next),
                        at: share / (share + next),
                    });
                }
                from += share;
            }
        }
        let mut out = Vec::new();
        walk(&self.root, Area::WHOLE, &mut Vec::new(), &mut out);
        out
    }

    /// Puts a new pane next to an existing one, sharing its space.
    pub fn split(&mut self, target: &T, new: T, axis: Axis) {
        fn walk<T: Clone + PartialEq>(node: &mut Node<T>, target: &T, new: &T, axis: Axis) -> bool {
            match node {
                Node::Leaf(pane) if pane == target => {
                    let halves = vec![(0.5, Node::Leaf(pane.clone())), (0.5, Node::Leaf(new.clone()))];
                    *node = Node::Split(axis, halves);
                    true
                }
                Node::Leaf(_) => false,
                Node::Split(own, children) => {
                    // Splitting the same way again adds a sibling, so three
                    // columns are three columns and not two in one.
                    let here = children.iter().position(|(_, child)| *child == Node::Leaf(target.clone()));
                    if let Some(index) = here.filter(|_| *own == axis) {
                        let half = children[index].0 / 2.0;
                        children[index].0 = half;
                        children.insert(index + 1, (half, Node::Leaf(new.clone())));
                        return true;
                    }
                    children.iter_mut().any(|(_, child)| walk(child, target, new, axis))
                }
            }
        }
        walk(&mut self.root, target, &new, axis);
    }

    /// Takes a pane out and gives its space to its neighbours. Returns the
    /// pane that should have the focus next, or `None` if it was the last one,
    /// which stays.
    pub fn remove(&mut self, target: &T) -> Option<T> {
        fn walk<T: Clone + PartialEq>(node: &mut Node<T>, target: &T) -> Option<T> {
            let Node::Split(axis, children) = node else { return None };
            let here = children.iter().position(|(_, child)| *child == Node::Leaf(target.clone()));
            let Some(index) = here else {
                let next = children.iter_mut().find_map(|(_, child)| walk(child, target))?;
                flatten(*axis, children);
                return Some(next);
            };
            children.remove(index);
            let total: f32 = children.iter().map(|(share, _)| share).sum();
            children.iter_mut().for_each(|(share, _)| *share /= total);
            let mut next = &children[index.saturating_sub(1)].1;
            while let Node::Split(_, inner) = next {
                next = &inner[0].1;
            }
            let Node::Leaf(next) = next else { unreachable!("descended to a leaf") };
            let next = next.clone();
            if children.len() == 1 {
                *node = children.remove(0).1;
            }
            Some(next)
        }
        /// Merges children that became splits along the same axis.
        fn flatten<T>(axis: Axis, children: &mut Vec<(f32, Node<T>)>) {
            let mut merged = Vec::with_capacity(children.len());
            for (share, child) in children.drain(..) {
                match child {
                    Node::Split(inner, nested) if inner == axis => {
                        merged.extend(nested.into_iter().map(|(part, node)| (part * share, node)));
                    }
                    other => merged.push((share, other)),
                }
            }
            *children = merged;
        }
        walk(&mut self.root, target)
    }

    /// The pane next to another one in some direction, preferring the one that
    /// shares the longest edge with it.
    pub fn neighbour(&self, from: &T, direction: Direction) -> Option<T> {
        let panes = self.panes();
        let (_, origin) = panes.iter().find(|(pane, _)| pane == from)?;
        let axis = direction.axis();
        let across = if axis == Axis::Horizontal { Axis::Vertical } else { Axis::Horizontal };
        let (start, length) = origin.along(axis);
        let (low, high) = (origin.along(across).0, origin.along(across).0 + origin.along(across).1);
        let edge = if direction.is_forward() { start + length } else { start };
        panes
            .iter()
            .filter_map(|(pane, area)| {
                let (other, size) = area.along(axis);
                let touching = if direction.is_forward() { other } else { other + size };
                let (from, span) = area.along(across);
                let shared = high.min(from + span) - low.max(from);
                ((touching - edge).abs() < 1e-3 && shared > 1e-3).then_some((shared, pane))
            })
            // The first of equals, which is the one further up or left.
            .reduce(|best, next| if next.0 > best.0 + 1e-3 { next } else { best })
            .map(|(_, pane)| pane.clone())
    }

    /// The pane after or before another in reading order, going round.
    pub fn next(&self, from: &T, forward: bool) -> Option<T> {
        let panes = self.panes();
        let index = panes.iter().position(|(pane, _)| pane == from)?;
        let step = if forward { 1 } else { panes.len() - 1 };
        Some(panes[(index + step) % panes.len()].0.clone())
    }

    fn children(&mut self, path: &[usize]) -> Option<&mut Vec<(f32, Node<T>)>> {
        let mut node = &mut self.root;
        for index in path {
            let Node::Split(_, children) = node else { return None };
            node = &mut children.get_mut(*index)?.1;
        }
        match node {
            Node::Split(_, children) => Some(children),
            Node::Leaf(_) => None,
        }
    }

    /// Moves a divider to a place between its two neighbours, from 0 to 1.
    pub fn move_divider(&mut self, id: &DividerId, at: f32) {
        let Some(children) = self.children(&id.path) else { return };
        let Some([first, second]) = children.get_mut(id.before..id.before + 2) else { return };
        let both = first.0 + second.0;
        let smallest = SMALLEST.min(both / 2.0);
        let share = (both * at).clamp(smallest, both - smallest);
        first.0 = share;
        second.0 = both - share;
    }

    /// Moves the nearest divider that can grow a pane towards `direction`, or
    /// shrink it if there is none on that side.
    pub fn resize(&mut self, target: &T, direction: Direction, by: f32) {
        let Some((_, area)) = self.panes().into_iter().find(|(pane, _)| pane == target) else { return };
        let axis = direction.axis();
        let (start, length) = area.along(axis);
        let edge_of = |divider: &Divider| {
            let (from, size) = divider.area.along(axis);
            from + size * divider.at
        };
        let dividers = self.dividers();
        let beside = |edge: f32| {
            dividers.iter().find(|divider| divider.axis == axis && (edge_of(divider) - edge).abs() < 1e-3)
        };
        let (ahead, behind) =
            if direction.is_forward() { (start + length, start) } else { (start, start + length) };
        let Some(divider) = beside(ahead).or_else(|| beside(behind)) else { return };
        let step = by / divider.area.along(axis).1;
        let at = divider.at + if direction.is_forward() { step } else { -step };
        self.move_divider(&divider.id.clone(), at);
    }

    /// Gives every pane in a split the same share.
    pub fn equalize(&mut self) {
        fn walk<T>(node: &mut Node<T>) {
            if let Node::Split(_, children) = node {
                let share = 1.0 / children.len() as f32;
                for (size, child) in children {
                    *size = share;
                    walk(child);
                }
            }
        }
        walk(&mut self.root);
    }
}

#[cfg(test)]
mod tests {
    use super::{Axis::*, Direction::*, *};

    /// a | b over c
    fn three() -> Splits<char> {
        let mut splits = Splits::new('a');
        splits.split(&'a', 'b', Horizontal);
        splits.split(&'b', 'c', Vertical);
        splits
    }

    fn areas(splits: &Splits<char>) -> Vec<(char, [i32; 4])> {
        let percent = |v: f32| (v * 100.0).round() as i32;
        let list = splits.panes().into_iter();
        list.map(|(pane, a)| (pane, [a.x, a.y, a.width, a.height].map(percent))).collect()
    }

    #[test]
    fn splitting_shares_the_space_of_one_pane() {
        assert_eq!(
            areas(&three()),
            [('a', [0, 0, 50, 100]), ('b', [50, 0, 50, 50]), ('c', [50, 50, 50, 50])]
        );
        let mut row = Splits::new('a');
        row.split(&'a', 'b', Horizontal);
        row.split(&'a', 'c', Horizontal);
        assert_eq!(areas(&row), [('a', [0, 0, 25, 100]), ('c', [25, 0, 25, 100]), ('b', [50, 0, 50, 100])]);
        assert_eq!(row.dividers().len(), 2, "one split with three children, not nested ones");
    }

    #[test]
    fn arrangements_carry_over_to_other_panes() {
        let mut splits = three();
        splits.resize(&'a', Right, 0.1);
        let numbers = splits.try_map(|pane| Some(u32::from(*pane))).unwrap();
        assert_eq!(numbers.panes().iter().map(|(pane, _)| *pane).collect::<Vec<_>>(), [97, 98, 99]);
        assert_eq!(numbers.try_map(|pane| char::from_u32(*pane)), Some(splits.clone()));
        assert_eq!(splits.try_map(|pane| (*pane != 'c').then_some(())), None);
    }

    #[test]
    fn notices_arrangements_that_make_no_sense() {
        assert!(Splits::new('a').is_sound() && three().is_sound());
        let split = |axis, children| Node::Split(axis, children);
        for root in [
            split(Horizontal, vec![]),
            split(Horizontal, vec![(1.0, Node::Leaf('a'))]),
            split(Horizontal, vec![(0.5, Node::Leaf('a')), (0.9, Node::Leaf('b'))]),
            split(Horizontal, vec![(1.5, Node::Leaf('a')), (-0.5, Node::Leaf('b'))]),
            split(Horizontal, vec![(f32::NAN, Node::Leaf('a')), (0.5, Node::Leaf('b'))]),
            split(Vertical, vec![(0.5, Node::Leaf('a')), (0.5, split(Vertical, vec![]))]),
        ] {
            assert!(!Splits { root }.is_sound());
        }
    }

    #[test]
    fn removing_gives_the_space_back() {
        let mut splits = three();
        assert_eq!(splits.remove(&'b'), Some('c'));
        assert_eq!(areas(&splits), [('a', [0, 0, 50, 100]), ('c', [50, 0, 50, 100])]);
        assert_eq!(splits.remove(&'a'), Some('c'));
        assert_eq!(splits, Splits::new('c'));
        assert_eq!(splits.remove(&'c'), None, "the last pane stays");
        assert_eq!(splits.remove(&'x'), None);
    }

    #[test]
    fn removing_merges_splits_along_the_same_axis() {
        // a | (b over (c | d)); without b the columns belong together.
        let mut splits = three();
        splits.split(&'c', 'd', Horizontal);
        splits.remove(&'b');
        assert_eq!(
            areas(&splits),
            [('a', [0, 0, 50, 100]), ('c', [50, 0, 25, 100]), ('d', [75, 0, 25, 100])]
        );
        assert_eq!(splits.dividers().len(), 2);
        splits.equalize();
        assert_eq!(areas(&splits)[1], ('c', [33, 0, 33, 100]));
    }

    #[test]
    fn focus_moves_to_the_pane_on_that_side() {
        let splits = three();
        assert_eq!(splits.neighbour(&'a', Right), Some('b'));
        assert_eq!(splits.neighbour(&'c', Left), Some('a'));
        assert_eq!(splits.neighbour(&'b', Down), Some('c'));
        assert_eq!(splits.neighbour(&'b', Up), None);
        assert_eq!(splits.neighbour(&'a', Left), None);
        let mut uneven = three();
        let divider = uneven.dividers().into_iter().find(|d| d.axis == Vertical).unwrap();
        uneven.move_divider(&divider.id, 0.2);
        assert_eq!(uneven.neighbour(&'a', Right), Some('c'), "it shares the longer edge");
        assert_eq!(splits.next(&'c', true), Some('a'));
        assert_eq!(splits.next(&'a', false), Some('c'));
    }

    #[test]
    fn dividers_move_within_limits() {
        let mut splits = three();
        let divider = splits.dividers().into_iter().find(|d| d.axis == Horizontal).unwrap();
        assert_eq!((divider.at, divider.area), (0.5, Area::WHOLE));
        splits.move_divider(&divider.id, 0.7);
        assert_eq!(areas(&splits)[0], ('a', [0, 0, 70, 100]));
        splits.move_divider(&divider.id, -4.0);
        assert_eq!(areas(&splits)[0], ('a', [0, 0, 8, 100]));
    }

    #[test]
    fn keys_resize_towards_a_side() {
        let mut splits = three();
        splits.resize(&'a', Right, 0.1);
        assert_eq!(areas(&splits)[0], ('a', [0, 0, 60, 100]));
        // Nothing is to the right of c, so its left edge moves instead.
        splits.resize(&'c', Right, 0.1);
        assert_eq!(areas(&splits)[2], ('c', [70, 50, 30, 50]));
        splits.resize(&'c', Up, 0.1);
        assert_eq!(areas(&splits)[2], ('c', [70, 40, 30, 60]));
    }
}
