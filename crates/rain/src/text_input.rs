//! Connects an [`Editor`](crate::editor::Editor) to the system's text input,
//! so typing, dead keys and input methods all work. Follows the text input
//! example that comes with GPUI (Apache-2.0).

/// Implements `EntityInputHandler` for a view with an `editor` field.
///
/// The view provides `intercept_text`, which may take typed text for itself,
/// `text_changed`, which runs after every edit, and `caret_bounds`, where the
/// input method shows its window.
#[macro_export]
macro_rules! text_input {
    ($view:ty) => {
        impl gpui::EntityInputHandler for $view {
            fn text_for_range(
                &mut self,
                range: std::ops::Range<usize>,
                actual: &mut Option<std::ops::Range<usize>>,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> Option<String> {
                let bytes = self.editor.utf16_to_byte(range.start)..self.editor.utf16_to_byte(range.end);
                *actual = Some(self.editor.byte_to_utf16(bytes.start)..self.editor.byte_to_utf16(bytes.end));
                Some(self.editor.text()[bytes].to_owned())
            }

            fn selected_text_range(
                &mut self,
                _: bool,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> Option<gpui::UTF16Selection> {
                let cursor = self.editor.cursor();
                let range = self.editor.selection().unwrap_or(cursor..cursor);
                Some(gpui::UTF16Selection {
                    reversed: !range.is_empty() && range.start == cursor,
                    range: self.editor.byte_to_utf16(range.start)..self.editor.byte_to_utf16(range.end),
                })
            }

            fn marked_text_range(
                &self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> Option<std::ops::Range<usize>> {
                let range = self.editor.marked()?;
                Some(self.editor.byte_to_utf16(range.start)..self.editor.byte_to_utf16(range.end))
            }

            fn unmark_text(&mut self, _: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
                self.editor.unmark();
                cx.notify();
            }

            fn replace_text_in_range(
                &mut self,
                range: Option<std::ops::Range<usize>>,
                text: &str,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) {
                if self.intercept_text(text, cx) {
                    self.editor.reset();
                    return;
                }
                match range {
                    Some(range) => {
                        let start = self.editor.utf16_to_byte(range.start);
                        let end = self.editor.utf16_to_byte(range.end);
                        self.editor.replace(start..end, text);
                    }
                    None => self.editor.insert(text),
                }
                self.text_changed(window, cx);
            }

            fn replace_and_mark_text_in_range(
                &mut self,
                range: Option<std::ops::Range<usize>>,
                text: &str,
                selected: Option<std::ops::Range<usize>>,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) {
                let range =
                    range.map(|r| self.editor.utf16_to_byte(r.start)..self.editor.utf16_to_byte(r.end));
                // The selection counts UTF-16 units of the new text.
                let to_byte = |offset: usize| {
                    let mut units = 0;
                    text.char_indices()
                        .find(|(_, ch)| {
                            let found = units >= offset;
                            units += ch.len_utf16();
                            found
                        })
                        .map_or(text.len(), |(at, _)| at)
                };
                let selected = selected.map(|r| to_byte(r.start)..to_byte(r.end));
                self.editor.compose(range, text, selected);
                self.text_changed(window, cx);
            }

            fn bounds_for_range(
                &mut self,
                range: std::ops::Range<usize>,
                bounds: gpui::Bounds<gpui::Pixels>,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> Option<gpui::Bounds<gpui::Pixels>> {
                let offset = self.editor.utf16_to_byte(range.start);
                Some(self.caret_bounds(offset, bounds))
            }

            fn character_index_for_point(
                &mut self,
                _: gpui::Point<gpui::Pixels>,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> Option<usize> {
                None
            }
        }
    };
}
