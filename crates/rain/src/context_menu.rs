//! The menu that a right-click opens in a pane.

use gpui::{
    App, Bounds, Context, EventEmitter, FocusHandle, Focusable, MouseButton, Pixels, Point, Role,
    Subscription, Window, anchored, canvas, deferred, div, prelude::*, px,
};
use rain_term::session::BlockId;

use crate::{
    actions::{Confirm, Dismiss, SelectNext, SelectPrevious},
    glass::{self, Glass},
    settings::{Settings, dim_color, faint_color, hsla, selected_color},
};

const ROW: f32 = 26.0;
const RADIUS: f32 = 11.0;
const WIDTH: f32 = 210.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    OpenLink(String),
    CopyLink(String),
    /// Whatever ⌘C copies.
    Copy,
    CopyCommand(BlockId),
    CopyOutput(BlockId),
    Cut,
    Paste,
    /// All that was printed.
    SelectOutput,
    /// All that was typed.
    SelectTyped,
}

pub enum Entry {
    Item {
        label: &'static str,
        /// Its shortcut, if there is one.
        keys: String,
        choice: Choice,
        /// Shown either way, so that things stay in their place.
        enabled: bool,
    },
    Line,
}

impl Entry {
    fn choice(&self) -> Option<&Choice> {
        match self {
            Self::Item { choice, enabled: true, .. } => Some(choice),
            _ => None,
        }
    }
}

pub enum MenuEvent {
    Chosen(Choice),
    Dismissed,
}

pub struct ContextMenu {
    focus: FocusHandle,
    at: Point<Pixels>,
    entries: Vec<Entry>,
    selected: Option<usize>,
    glass: Option<Glass>,
    /// Where it is in the window.
    pub bounds: Bounds<Pixels>,
    _blurred: Subscription,
}

impl EventEmitter<MenuEvent> for ContextMenu {}

impl Focusable for ContextMenu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ContextMenu {
    /// A menu for a click at `at`. Give it the focus: it closes without.
    pub fn new(at: Point<Pixels>, entries: Vec<Entry>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let blurred = cx.on_blur(&focus, window, |_, _, cx| cx.emit(MenuEvent::Dismissed));
        Self { focus, at, entries, selected: None, glass: None, bounds: Bounds::default(), _blurred: blurred }
    }

    fn select(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.selected = step(&self.entries, self.selected, forward);
        cx.notify();
    }

    fn choose(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        if let Some(choice) = index.and_then(|index| self.entries.get(index)?.choice()) {
            cx.emit(MenuEvent::Chosen(choice.clone()));
        }
    }

    fn render_entry(&self, index: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ui = cx.global::<Settings>().ui;
        let Entry::Item { label, keys, enabled, .. } = &self.entries[index] else {
            let line = div().h(px(1.0)).bg(hsla(ui.text).opacity(0.1));
            return div().px(px(9.0)).py(px(4.0)).child(line).into_any_element();
        };
        div()
            .id(index)
            .role(Role::MenuItem)
            .aria_label(*label)
            .h(px(ROW))
            .px(px(9.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(24.0))
            .rounded(px(6.0))
            .text_color(if *enabled { hsla(ui.text) } else { faint_color(ui) })
            .when(self.selected == Some(index), |row| row.bg(selected_color(ui)))
            // The pointer and the arrow keys move the same mark.
            .on_mouse_move(cx.listener(move |menu, _, _, cx| {
                let selected = menu.entries[index].choice().map(|_| index);
                if menu.selected != selected {
                    menu.selected = selected;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |menu, _, _, cx| menu.choose(Some(index), cx)))
            .child(*label)
            .child(
                div().text_color(if *enabled { dim_color(ui) } else { faint_color(ui) }).child(keys.clone()),
            )
            .into_any_element()
    }
}

/// The next entry that can be chosen, going round at the ends.
fn step(entries: &[Entry], from: Option<usize>, forward: bool) -> Option<usize> {
    let count = entries.len();
    let start = from.unwrap_or(if forward { count.checked_sub(1)? } else { 0 });
    let after = |by: usize| if forward { (start + by) % count } else { (start + count - by) % count };
    (1..=count).map(after).find(|index| entries[*index].choice().is_some())
}

impl Render for ContextMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entries: Vec<_> = (0..self.entries.len()).map(|index| self.render_entry(index, cx)).collect();
        let backing = Glass::sync(&mut self.glass, RADIUS, window, cx);
        let menu = cx.entity();
        let measure =
            canvas(move |bounds, _, cx| menu.update(cx, |menu, _| menu.bounds = bounds), |_, (), _, _| {});
        let panel = glass::panel(backing, RADIUS, cx.global::<Settings>())
            .id("context-menu")
            .role(Role::Menu)
            .track_focus(&self.focus)
            .key_context("ContextMenu")
            .w(px(WIDTH))
            .shadow_lg()
            .text_size(px(13.0))
            .on_action(cx.listener(|menu, _: &SelectNext, _, cx| menu.select(true, cx)))
            .on_action(cx.listener(|menu, _: &SelectPrevious, _, cx| menu.select(false, cx)))
            .on_action(cx.listener(|menu, _: &Confirm, _, cx| menu.choose(menu.selected, cx)))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(MenuEvent::Dismissed)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(MenuEvent::Dismissed)))
            // Not for the pane, which would open another menu.
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(measure.absolute().size_full())
            .child(div().relative().p(px(5.0)).children(entries));
        // Over everything, also over the panes beside this one.
        deferred(anchored().position(self.at).snap_to_window_with_margin(px(8.0)).child(panel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrow_keys_skip_what_cannot_be_chosen() {
        let item = |enabled| Entry::Item { label: "", keys: String::new(), choice: Choice::Copy, enabled };
        let entries = [item(false), item(true), Entry::Line, item(true), item(false)];
        assert_eq!(step(&entries, None, true), Some(1));
        assert_eq!(step(&entries, Some(1), true), Some(3));
        assert_eq!(step(&entries, Some(3), true), Some(1), "goes round");
        assert_eq!(step(&entries, None, false), Some(3));
        assert_eq!(step(&entries, Some(1), false), Some(3));
        assert_eq!(step(&[item(false), Entry::Line], None, true), None);
        assert_eq!(step(&[], None, true), None);
    }
}
