//! A searchable list over the window: themes, fonts, history and commands.

use std::{collections::HashMap, ops::Range};

use gpui::{
    Action, App, Context, Entity, EventEmitter, FocusHandle, Focusable, HighlightStyle, Hsla, Pixels, Role,
    ScrollStrategy, StyledText, Subscription, UniformListScrollHandle, Window, div, prelude::*, px,
    uniform_list,
};
use rain_suggest::complete::fuzzy;
use rain_theme::Theme;

use crate::{
    actions::*,
    field::{Changed, Field},
    glass::{self, Glass},
    settings::{Settings, dim_color, hover_color, hsla, selected_color},
};

const ROW: f32 = 32.0;
const ROWS: usize = 11;
/// The search field and the margins around the rows.
const AROUND_ROWS: f32 = 62.0;
/// The line below the themes.
const FOOTER: f32 = 38.0;

#[derive(Clone)]
pub enum Choice {
    Theme(String),
    Font(String),
    History(String),
    Command(std::rc::Rc<dyn Action>),
}

pub enum PaletteEvent {
    /// The selection moved, which previews a theme or font.
    Selected(Choice),
    Confirmed(Choice),
    /// The same, and to go on to change its colours.
    Customized(Choice),
    Dismissed,
}

pub struct Item {
    pub label: String,
    /// Shown on the right, such as a shortcut.
    pub detail: String,
    pub choice: Choice,
}

pub struct Palette {
    field: Entity<Field>,
    items: Vec<Item>,
    /// Items that match, with the characters that do.
    shown: Vec<(usize, Vec<u32>)>,
    selected: usize,
    list: UniformListScrollHandle,
    themes: HashMap<String, Option<Theme>>,
    glass: Option<Glass>,
    /// How tall it can be.
    pub room: Pixels,
    _changed: Subscription,
}

impl EventEmitter<PaletteEvent> for Palette {}

impl Focusable for Palette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl Palette {
    pub fn new(
        placeholder: &'static str,
        items: Vec<Item>,
        typed: &str,
        selected: usize,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| Field::new(placeholder, typed, cx));
        let changed = cx.subscribe(&field, |palette, _, _: &Changed, cx| {
            palette.filter(cx);
            palette.announce(cx);
        });
        let mut palette = Self {
            field,
            items,
            shown: Vec::new(),
            selected: 0,
            list: UniformListScrollHandle::new(),
            themes: HashMap::new(),
            glass: None,
            room: Pixels::MAX,
            _changed: changed,
        };
        palette.filter(cx);
        palette.selected = selected.min(palette.shown.len().saturating_sub(1));
        palette.list.scroll_to_item(palette.selected, ScrollStrategy::Center);
        palette
    }

    fn filter(&mut self, cx: &App) {
        let labels: Vec<&str> = self.items.iter().map(|item| item.label.as_str()).collect();
        self.shown = fuzzy(self.field.read(cx).text(), &labels);
        self.selected = 0;
        self.list.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn choice(&self) -> Option<Choice> {
        let (index, _) = self.shown.get(self.selected)?;
        Some(self.items[*index].choice.clone())
    }

    fn announce(&mut self, cx: &mut Context<Self>) {
        if let Some(choice) = self.choice() {
            cx.emit(PaletteEvent::Selected(choice));
        }
        cx.notify();
    }

    fn select(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.shown.is_empty() {
            return;
        }
        self.selected = (self.selected as isize + by).rem_euclid(self.shown.len() as isize) as usize;
        self.list.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        self.announce(cx);
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        cx.emit(self.choice().map_or(PaletteEvent::Dismissed, PaletteEvent::Confirmed));
    }

    fn has_themes(&self) -> bool {
        matches!(self.items.first(), Some(Item { choice: Choice::Theme(_), .. }))
    }

    fn customize(&mut self, cx: &mut Context<Self>) {
        if let Some(choice @ Choice::Theme(_)) = self.choice() {
            cx.emit(PaletteEvent::Customized(choice));
        }
    }

    /// Below the themes: the way to change the selected one.
    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ui = cx.global::<Settings>().ui;
        let label = "Use it and change its colours or blur";
        div().h(px(FOOTER)).px(px(7.0)).border_t_1().border_color(hsla(ui.text).opacity(0.1)).child(
            div()
                .id("customize")
                .role(Role::Button)
                .aria_label(label)
                .h_full()
                .px(px(12.0))
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(12.5))
                .text_color(dim_color(ui))
                .hover(|footer| footer.text_color(hsla(ui.text)))
                .on_click(cx.listener(|palette, _, _, cx| palette.customize(cx)))
                .child(label)
                .child("⌘⏎"),
        )
    }

    fn swatches(&mut self, name: &str, cx: &App) -> Option<impl IntoElement + use<>> {
        let theme = self
            .themes
            .entry(name.to_owned())
            .or_insert_with(|| cx.global::<Settings>().theme_named(name).ok())
            .as_ref()?;
        let dots = theme.ansi[1..7]
            .iter()
            .map(|color| div().size(px(9.0)).rounded_full().bg(hsla(*color)).into_any_element());
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .px(px(8.0))
                .h(px(20.0))
                .rounded(px(5.0))
                .bg(hsla(theme.background))
                .border_1()
                .border_color(hsla(theme.interface().border))
                .children(dots),
        )
    }

    fn render_row(&mut self, index: usize, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (item, matched) = self.shown.get(index).cloned()?;
        let ui = cx.global::<Settings>().ui;
        let item = &self.items[item];
        let (label, detail) = (item.label.clone(), item.detail.clone());
        let (theme, font) = match &item.choice {
            Choice::Theme(name) => (Some(name.clone()), None),
            // Each font shows what it looks like.
            Choice::Font(name) => (None, Some(gpui::font(name.clone()))),
            Choice::History(_) => (None, Some(cx.global::<Settings>().font())),
            Choice::Command(_) => (None, None),
        };
        let swatches = theme.and_then(|name| self.swatches(&name, cx));
        let selected = index == self.selected;
        // Commands can span lines; the list shows them on one.
        let label = label.replace('\n', " ");
        Some(
            div()
                .id(index)
                .w_full()
                .h(px(ROW))
                .px(px(12.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .rounded(px(6.0))
                .when(selected, |row| row.bg(selected_color(ui)))
                .when(!selected, |row| row.hover(|row| row.bg(hover_color(ui))))
                .on_click(cx.listener(move |palette, _, _, cx| {
                    palette.selected = index;
                    palette.confirm(cx);
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when_some(font, |label, font| label.font(font))
                        .child(highlighted(&label, &matched, hsla(ui.accent))),
                )
                .children(swatches)
                .when(!detail.is_empty(), |row| row.child(div().text_color(dim_color(ui)).child(detail))),
        )
    }
}

/// Text with the characters that matched a search picked out.
pub fn highlighted(text: &str, matched: &[u32], color: Hsla) -> StyledText {
    let style = HighlightStyle { color: Some(color), ..Default::default() };
    let mut ranges: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for (index, (at, ch)) in text.char_indices().enumerate() {
        if matched.binary_search(&(index as u32)).is_err() {
            continue;
        }
        let end = at + ch.len_utf8();
        match ranges.last_mut() {
            Some((range, _)) if range.end == at => range.end = end,
            _ => ranges.push((at..end, style)),
        }
    }
    StyledText::new(text.to_owned()).with_highlights(ranges)
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.shown.len();
        let footer = self.has_themes().then(|| self.render_footer(cx).into_any_element());
        let around = AROUND_ROWS + if footer.is_some() { FOOTER } else { 0.0 };
        let rows = ((self.room - px(around)) / px(ROW)).clamp(2.0, ROWS as f32) as usize;
        let list = uniform_list(
            "palette",
            count,
            cx.processor(|palette: &mut Self, range: Range<usize>, _, cx| {
                range.filter_map(|index| palette.render_row(index, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.list)
        .h(px(ROW) * count.min(rows) as f32);

        let backing = Glass::sync(&mut self.glass, 16.0, window, cx);
        let settings = cx.global::<Settings>();
        let ui = settings.ui;
        glass::panel(backing, 16.0, settings)
            .w(px(620.0).min(window.viewport_size().width - px(40.0)))
            .shadow_xl()
            .text_size(px(13.5))
            .text_color(hsla(ui.text))
            .key_context("Palette")
            .on_action(cx.listener(|p, _: &SelectNext, _, cx| p.select(1, cx)))
            .on_action(cx.listener(|p, _: &SelectPrevious, _, cx| p.select(-1, cx)))
            .on_action(cx.listener(|p, _: &Confirm, _, cx| p.confirm(cx)))
            .on_action(cx.listener(|p, _: &Customize, _, cx| p.customize(cx)))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(PaletteEvent::Dismissed)))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(48.0))
                            .px(px(19.0))
                            .flex()
                            .items_center()
                            .border_b_1()
                            .border_color(hsla(ui.text).opacity(0.1))
                            .text_size(px(15.0))
                            .child(self.field.clone()),
                    )
                    .child(div().p(px(7.0)).child(if count == 0 {
                        div()
                            .px(px(12.0))
                            .py(px(8.0))
                            .text_color(dim_color(ui))
                            .child("Nothing matches")
                            .into_any_element()
                    } else {
                        list.into_any_element()
                    }))
                    .children(footer),
            )
    }
}
