//! Searching the output of a pane's blocks.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use gpui::{Context, Entity, Focusable, Subscription, Task, Window, div, prelude::*, px};
use rain_term::{screen::Position, session::BlockId};

use crate::{
    actions::*,
    field::{Changed, Field},
    glass::{self, Glass},
    pane::{Pane, let_others_run},
    settings::{Settings, dim_color, hover_color, hsla},
};

type Match = (Position, Position);

/// Output that keeps coming is searched again at most this often.
const PAUSE: Duration = Duration::from_millis(250);

pub struct Find {
    pub field: Entity<Field>,
    /// Only this block is searched, if set.
    scope: Option<BlockId>,
    /// Matches in each block, with the version of its text they are from.
    results: HashMap<BlockId, (u64, Vec<Match>)>,
    current: Option<(BlockId, usize)>,
    /// Go to the newest match as soon as one turns up.
    jump: bool,
    task: Option<Task<()>>,
    _changed: Subscription,
}

impl Find {
    /// Matches of a block between two rows, and which of them is current.
    pub fn in_rows(&self, block: BlockId, from: usize, to: usize) -> impl Iterator<Item = (Match, bool)> {
        let all = self.results.get(&block).map_or(&[][..], |(_, matches)| matches);
        let start = all.partition_point(|(_, end)| end.row < from);
        let current = self.current.filter(|(id, _)| *id == block).map(|(_, index)| index);
        all[start..]
            .iter()
            .enumerate()
            .take_while(move |(_, (begin, _))| begin.row < to)
            .map(move |(at, found)| (*found, current == Some(start + at)))
    }
}

/// Finds the match before or after another one, going round at the ends.
/// `counts` has the number of matches of each block, oldest first.
fn step(
    counts: &[(BlockId, usize)],
    current: Option<(BlockId, usize)>,
    older: bool,
) -> Option<(BlockId, usize)> {
    let total: usize = counts.iter().map(|(_, count)| count).sum();
    if total == 0 {
        return None;
    }
    let mut index = match current.and_then(|current| place(counts, current)) {
        Some(index) if older => (index + total - 1) % total,
        Some(index) => (index + 1) % total,
        None => total - 1,
    };
    for (id, count) in counts {
        if index < *count {
            return Some((*id, index));
        }
        index -= count;
    }
    None
}

/// Position of a match among all of them.
fn place(counts: &[(BlockId, usize)], (block, index): (BlockId, usize)) -> Option<usize> {
    let at = counts.iter().position(|(id, count)| *id == block && index < *count)?;
    Some(counts[..at].iter().map(|(_, count)| count).sum::<usize>() + index)
}

impl Pane {
    pub fn open_find(&mut self, _: &FindInOutput, window: &mut Window, cx: &mut Context<Self>) {
        // Start from selected text, as long as it could be a search.
        let selected = self.selected_text().filter(|text| !text.trim().is_empty() && !text.contains('\n'));
        let scope = self.selected_block;
        if self.find.is_none() {
            let field = cx.new(|cx| Field::new("Search output", "", cx));
            let changed = cx.subscribe(&field, |pane, _, _: &Changed, cx| pane.restart_find(cx));
            self.find = Some(Find {
                field,
                scope,
                results: HashMap::new(),
                current: None,
                jump: false,
                task: None,
                _changed: changed,
            });
        }
        let Some(find) = &mut self.find else { return };
        find.scope = scope;
        let field = find.field.clone();
        window.focus(&field.focus_handle(cx), cx);
        field.update(cx, |field, cx| {
            if let Some(text) = selected {
                field.set_text(&text, cx);
            }
            field.select_all(cx);
        });
        self.restart_find(cx);
    }

    pub fn close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn restart_find(&mut self, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find {
            find.results.clear();
            find.current = None;
            find.jump = true;
            find.task = None;
            self.refresh_find(Duration::ZERO, cx);
        }
    }

    /// Searches blocks whose text has changed, a little at a time.
    fn refresh_find(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|find| find.task.is_none()) else { return };
        find.task = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            while this.update(cx, Self::find_some).unwrap_or(false) {
                let_others_run().await;
            }
            let _ = this.update(cx, |pane, _| pane.find.as_mut().map(|find| find.task = None));
        }));
    }

    /// Called when output arrives or blocks change width.
    pub fn output_changed(&mut self, cx: &mut Context<Self>) {
        self.refresh_find(PAUSE, cx);
    }

    /// Returns whether there is more to do.
    fn find_some(&mut self, cx: &mut Context<Self>) -> bool {
        let started = Instant::now();
        let Some(find) = &mut self.find else { return false };
        let query = find.field.read(cx).text().to_owned();
        let ids: Vec<BlockId> = self.session.shown().iter().map(|block| block.id).collect();
        find.results.retain(|id, _| ids.contains(id));
        let mut more = false;
        // Newest first, because that is where the search starts.
        for id in ids.into_iter().rev().filter(|id| find.scope.is_none_or(|scope| scope == *id)) {
            let Some(block) = self.session.find_mut(id) else { continue };
            let version = block.screen.version();
            if find.results.get(&id).is_some_and(|(seen, _)| *seen == version) {
                continue;
            }
            if started.elapsed() > Duration::from_millis(5) {
                more = true;
                break;
            }
            let matches = block.screen.find(&query).unwrap_or_else(|error| {
                log::error!("could not search a block: {error:#}");
                Vec::new()
            });
            let any = !matches.is_empty();
            find.results.insert(id, (version, matches));
            if any && find.jump {
                break;
            }
        }
        // The match that was current may be gone.
        let counts = self.match_counts();
        if let Some(find) = &mut self.find {
            find.current = find.current.filter(|current| place(&counts, *current).is_some());
            if find.jump && !counts.iter().all(|(_, count)| *count == 0) {
                find.jump = false;
                more = true;
                self.go_to_match(true, cx);
            }
        }
        cx.notify();
        more
    }

    fn match_counts(&self) -> Vec<(BlockId, usize)> {
        let Some(find) = &self.find else { return Vec::new() };
        let count = |id: &BlockId| find.results.get(id).map_or(0, |(_, matches)| matches.len());
        self.session.shown().iter().map(|block| (block.id, count(&block.id))).collect()
    }

    pub fn go_to_match(&mut self, older: bool, cx: &mut Context<Self>) {
        let counts = self.match_counts();
        let Some(find) = &mut self.find else { return };
        find.current = step(&counts, find.current, older);
        if let Some((id, index)) = find.current
            && let Some((from, _)) =
                find.results.get(&id).and_then(|(_, matches)| matches.get(index)).copied()
        {
            self.reveal_row(id, from.row);
        }
        cx.notify();
    }

    pub fn render_find(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let counts = self.match_counts();
        let find = self.find.as_ref()?;
        let total: usize = counts.iter().map(|(_, count)| count).sum();
        let (field, scoped) = (find.field.clone(), find.scope.is_some());
        let status = match find.current.and_then(|current| place(&counts, current)) {
            _ if field.read(cx).text().is_empty() => if scoped { "in this block" } else { "" }.to_owned(),
            Some(index) => format!("{} of {total}", index + 1),
            None if find.task.is_some() => "…".to_owned(),
            None => "no matches".to_owned(),
        };
        let nothing = status == "no matches";
        let backing = Glass::sync(&mut self.find_glass, 11.0, window, cx);
        let settings = cx.global::<Settings>();
        let ui = settings.ui;
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .size(px(24.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .text_color(dim_color(ui))
                .hover(|button| button.bg(hover_color(ui)).text_color(hsla(ui.text)))
                .child(label)
        };
        let width = px(360.0).min(self.blocks.bounds.size.width - px(24.0));
        Some(
            glass::panel(backing, 11.0, settings)
                .absolute()
                .top(px(8.0))
                .right(px(12.0))
                .w(width)
                .h(px(40.0))
                .shadow_lg()
                .key_context("Find")
                .on_action(cx.listener(Self::close_find))
                .on_action(cx.listener(|pane, _: &FindOlder, _, cx| pane.go_to_match(true, cx)))
                .on_action(cx.listener(|pane, _: &FindNewer, _, cx| pane.go_to_match(false, cx)))
                .child(
                    div()
                        .size_full()
                        .relative()
                        .pl(px(13.0))
                        .pr(px(7.0))
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .text_size(px(13.0))
                        .child(div().flex_1().min_w_0().pr(px(8.0)).child(field))
                        .child(
                            div()
                                .flex_none()
                                .pr(px(4.0))
                                .text_size(px(12.0))
                                .text_color(if nothing { hsla(ui.error) } else { dim_color(ui) })
                                .child(status),
                        )
                        .child(
                            button("older", "↑").on_click(cx.listener(|p, _, _, cx| p.go_to_match(true, cx))),
                        )
                        .child(
                            button("newer", "↓")
                                .on_click(cx.listener(|p, _, _, cx| p.go_to_match(false, cx))),
                        )
                        .child(button("close", "×").on_click(
                            cx.listener(|pane, _, window, cx| pane.close_find(&CloseFind, window, cx)),
                        )),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: BlockId = BlockId(1);
    const B: BlockId = BlockId(2);
    const C: BlockId = BlockId(3);

    #[test]
    fn matches_are_visited_from_the_newest_up() {
        let counts = [(A, 2), (B, 0), (C, 1)];
        let first = step(&counts, None, true);
        assert_eq!(first, Some((C, 0)));
        assert_eq!(step(&counts, first, true), Some((A, 1)));
        assert_eq!(step(&counts, Some((A, 0)), true), Some((C, 0)), "goes round");
        assert_eq!(step(&counts, Some((C, 0)), false), Some((A, 0)));
        assert_eq!(step(&[(A, 0)], None, true), None);
        assert_eq!(place(&counts, (C, 0)), Some(2));
        // A match that no longer exists starts over.
        assert_eq!(step(&counts, Some((B, 4)), true), Some((C, 0)));
    }
}
