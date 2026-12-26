//! A single-line text field, used by the palettes, the find bar and settings.

use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EventEmitter, FocusHandle, Focusable,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, SharedString, TextAlign, TextRun, UnderlineStyle,
    Window, canvas, div, fill, point, prelude::*, px, size,
};

use crate::{
    actions::*,
    editor::{Editor, Motion},
    settings::{Settings, faint_color, hsla},
    text_input,
};

pub struct Changed;

pub struct Field {
    focus: FocusHandle,
    editor: Editor,
    placeholder: SharedString,
    /// How far long text has moved to keep the cursor in view.
    scroll: Pixels,
    /// Where the text was last drawn, for the mouse.
    shown: Option<(gpui::ShapedLine, Bounds<Pixels>)>,
}

impl EventEmitter<Changed> for Field {}

impl Focusable for Field {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

text_input!(Field);

impl Field {
    pub fn new(placeholder: &'static str, text: &str, cx: &mut Context<Self>) -> Self {
        let mut editor = Editor::default();
        if !text.is_empty() {
            editor.set_text(text);
        }
        Self {
            focus: cx.focus_handle().tab_stop(true),
            editor,
            placeholder: placeholder.into(),
            scroll: px(0.0),
            shown: None,
        }
    }

    pub fn text(&self) -> &str {
        self.editor.text()
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.editor.set_text(text);
        cx.emit(Changed);
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.editor.select_all();
        cx.notify();
    }

    fn intercept_text(&mut self, _: &str, _: &mut Context<Self>) -> bool {
        false
    }

    fn text_changed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Changed);
        cx.notify();
    }

    fn caret_bounds(&self, offset: usize, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        let x = self.shown.as_ref().map_or(px(0.0), |(line, _)| line.x_for_index(offset) - self.scroll);
        Bounds::new(bounds.origin + point(x, px(0.0)), size(px(1.0), bounds.size.height))
    }

    fn go(&mut self, motion: Motion, extend: bool, cx: &mut Context<Self>) {
        self.editor.go(motion, extend);
        cx.notify();
    }

    fn delete(&mut self, motion: Motion, cx: &mut Context<Self>) {
        self.editor.delete(motion);
        cx.emit(Changed);
        cx.notify();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.editor.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.selection().is_some() {
            self.copy(&Copy, window, cx);
            self.delete(Motion::Right, cx);
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.editor.insert(&text.trim_end().replace(['\n', '\r'], " "));
            cx.emit(Changed);
            cx.notify();
        }
    }

    fn offset_at(&self, x: Pixels) -> usize {
        self.shown
            .as_ref()
            .map_or(0, |(line, bounds)| line.closest_index_for_x(x - bounds.left() + self.scroll))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let offset = self.offset_at(event.position.x);
        match event.click_count {
            2 => self.editor.select_word_at(offset),
            3.. => self.editor.select_all(),
            _ => self.editor.move_to(offset, event.modifiers.shift),
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button == Some(MouseButton::Left) {
            let offset = self.offset_at(event.position.x);
            self.editor.move_to(offset, true);
            cx.notify();
        }
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let handler = ElementInputHandler::new(bounds, cx.entity());
        window.handle_input(&self.focus, handler, cx);
        let settings = cx.global::<Settings>();
        let (ui, selection_color) = (settings.ui, hsla(settings.theme.selection));
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let empty = self.editor.is_empty();
        let text = if empty { self.placeholder.clone() } else { self.editor.text().to_owned().into() };
        let run = |len: usize, underline| TextRun {
            len,
            font: style.font(),
            color: if empty { faint_color(ui) } else { hsla(ui.text) },
            background_color: None,
            underline,
            strikethrough: None,
        };
        let marked = self.editor.marked().filter(|_| !empty).unwrap_or(0..0);
        let line = UnderlineStyle { thickness: px(1.0), color: None, wavy: false };
        let runs: Vec<TextRun> =
            [run(marked.start, None), run(marked.len(), Some(line)), run(text.len() - marked.end, None)]
                .into_iter()
                .filter(|run| run.len > 0)
                .collect();
        let shaped = window.text_system().shape_line(text, font_size, &runs, None);

        let caret = if empty { px(0.0) } else { shaped.x_for_index(self.editor.cursor()) };
        let room = bounds.size.width - px(2.0);
        self.scroll = self.scroll.min(caret).max(caret - room).max(px(0.0));
        let origin = bounds.origin - point(self.scroll, px(0.0));
        let tall = font_size * 1.45;
        let top = bounds.top() + (bounds.size.height - tall) / 2.0;
        let mask =
            gpui::ContentMask { bounds: bounds.extend(gpui::Edges { right: px(2.0), ..Default::default() }) };
        window.with_content_mask(Some(mask), |window| {
            if let Some(range) = self.editor.selection() {
                let (from, to) = (shaped.x_for_index(range.start), shaped.x_for_index(range.end));
                let area = Bounds::new(point(origin.x + from, top), size(to - from, tall));
                window.paint_quad(fill(area, selection_color).corner_radii(px(2.0)));
            }
            let _ = shaped.paint(origin, bounds.size.height, TextAlign::Left, None, window, cx);
            if self.focus.is_focused(window) {
                let area = Bounds::new(point(origin.x + caret, top), size(px(2.0), tall));
                window.paint_quad(fill(area, hsla(ui.accent)));
            }
        });
        self.shown = (!empty).then_some((shaped, bounds));
    }
}

impl Render for Field {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field = cx.entity();
        div()
            .w_full()
            .h(px(24.0))
            .cursor_text()
            .key_context("Field")
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_action(cx.listener(|f, _: &MoveLeft, _, cx| f.go(Motion::Left, false, cx)))
            .on_action(cx.listener(|f, _: &MoveRight, _, cx| f.go(Motion::Right, false, cx)))
            .on_action(cx.listener(|f, _: &MoveWordLeft, _, cx| f.go(Motion::WordLeft, false, cx)))
            .on_action(cx.listener(|f, _: &MoveWordRight, _, cx| f.go(Motion::WordRight, false, cx)))
            .on_action(cx.listener(|f, _: &MoveLineStart, _, cx| f.go(Motion::Start, false, cx)))
            .on_action(cx.listener(|f, _: &MoveLineEnd, _, cx| f.go(Motion::End, false, cx)))
            .on_action(cx.listener(|f, _: &MoveToStart, _, cx| f.go(Motion::Start, false, cx)))
            .on_action(cx.listener(|f, _: &MoveToEnd, _, cx| f.go(Motion::End, false, cx)))
            .on_action(cx.listener(|f, _: &SelectLeft, _, cx| f.go(Motion::Left, true, cx)))
            .on_action(cx.listener(|f, _: &SelectRight, _, cx| f.go(Motion::Right, true, cx)))
            .on_action(cx.listener(|f, _: &SelectWordLeft, _, cx| f.go(Motion::WordLeft, true, cx)))
            .on_action(cx.listener(|f, _: &SelectWordRight, _, cx| f.go(Motion::WordRight, true, cx)))
            .on_action(cx.listener(|f, _: &SelectLineStart, _, cx| f.go(Motion::Start, true, cx)))
            .on_action(cx.listener(|f, _: &SelectLineEnd, _, cx| f.go(Motion::End, true, cx)))
            .on_action(cx.listener(|f, _: &SelectAll, _, cx| f.select_all(cx)))
            .on_action(cx.listener(|f, _: &DeleteLeft, _, cx| f.delete(Motion::Left, cx)))
            .on_action(cx.listener(|f, _: &DeleteRight, _, cx| f.delete(Motion::Right, cx)))
            .on_action(cx.listener(|f, _: &DeleteWordLeft, _, cx| f.delete(Motion::WordLeft, cx)))
            .on_action(cx.listener(|f, _: &DeleteWordRight, _, cx| f.delete(Motion::WordRight, cx)))
            .on_action(cx.listener(|f, _: &DeleteToLineStart, _, cx| f.delete(Motion::Start, cx)))
            .on_action(cx.listener(|f, _: &DeleteToLineEnd, _, cx| f.delete(Motion::End, cx)))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(|f, _: &Undo, window, cx| {
                f.editor.undo();
                f.text_changed(window, cx);
            }))
            .on_action(cx.listener(|f, _: &Redo, window, cx| {
                f.editor.redo();
                f.text_changed(window, cx);
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, cx| {
                        field.update(cx, |field, cx| field.paint(bounds, window, cx))
                    },
                )
                .size_full(),
            )
    }
}
