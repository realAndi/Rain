//! Draws the command editor: text with highlighting, selection, cursor and
//! the suggestion that follows it.

use gpui::{
    App, Bounds, Element, ElementId, ElementInputHandler, Entity, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, Point, SharedString, Style, TextRun, UnderlineStyle, Window, fill, outline, point, px,
    relative, size,
};
use rain_suggest::lex::{self, Highlight};
use rain_theme::config::CursorShape;

use crate::{
    editor::Flow,
    paint,
    pane::Pane,
    settings::{Metrics, Settings, dim_color, faint_color, hsla},
};

/// Cells the prompt symbol takes at the start of every row.
pub const INDENT: usize = 2;

#[derive(Debug, Clone, Default)]
pub struct InputLayout {
    pub bounds: Bounds<Pixels>,
    pub cell: Pixels,
    pub line: Pixels,
    pub cols: usize,
}

impl InputLayout {
    pub fn point_of(&self, flow: &Flow, offset: usize) -> Point<Pixels> {
        let (row, col) = flow.position(offset);
        self.bounds.origin + point(self.cell * (col + INDENT) as f32, self.line * row as f32)
    }

    pub fn offset_at(&self, flow: &Flow, at: Point<Pixels>) -> usize {
        let row = ((at.y - self.bounds.top()) / self.line).max(0.0) as usize;
        let col = ((at.x - self.bounds.left()) / self.cell - INDENT as f32 + 0.5).max(0.0) as usize;
        flow.offset(row, col)
    }
}

pub struct InputElement {
    pub pane: Entity<Pane>,
}

impl Element for InputElement {
    type RequestLayoutState = Metrics;
    type PrepaintState = Flow;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Metrics) {
        let metrics = Metrics::new(window, cx);
        // The width isn't known yet, but it rarely changes between frames.
        let pane = self.pane.read(cx);
        let rows = Flow::new(&pane.shown_text(), pane.input_layout.cols.max(20)).rows.len();
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = (metrics.line * rows as f32).into();
        (window.request_layout(style, [], cx), metrics)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        metrics: &mut Metrics,
        window: &mut Window,
        cx: &mut App,
    ) -> Flow {
        let cols = ((bounds.size.width / metrics.cell) as usize).saturating_sub(INDENT).max(4);
        self.pane.update(cx, |pane, cx| {
            if pane.input_layout.cols != cols {
                // The height was worked out for another width.
                window.request_animation_frame();
                cx.notify();
            }
            pane.input_layout = InputLayout { bounds, cell: metrics.cell, line: metrics.line, cols };
            Flow::new(&pane.shown_text(), cols)
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        metrics: &mut Metrics,
        flow: &mut Flow,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.pane.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.pane.clone()), cx);
        let focused = focus.is_focused(window) && window.is_window_active();

        let settings = cx.global::<Settings>();
        let (ui, theme) = (settings.ui, settings.theme.clone());
        let (shape, highlighting) = (settings.config.terminal.cursor, settings.config.input.highlight);
        let pane = self.pane.read(cx);
        let layout = pane.input_layout.clone();
        let shown = pane.shown_text();
        let typed = pane.editor.text().len();
        let (cursor, blink) = (pane.editor.cursor(), pane.cursor_visible(cx));
        let (selection, marked) = (pane.editor.selection(), pane.editor.marked());
        let failed = pane.last_failed();
        let highlights = if highlighting {
            lex::highlight(pane.editor.text(), |word| pane.is_command(word))
        } else {
            Vec::new()
        };

        let run = |len: usize, color, underline: Option<UnderlineStyle>| TextRun {
            len,
            font: metrics.font.clone(),
            color,
            background_color: None,
            underline,
            strikethrough: None,
        };
        let prompt = "❯";
        let color = hsla(if failed { ui.error } else { ui.accent });
        paint::line(
            prompt.into(),
            &[run(prompt.len(), color, None)],
            true,
            bounds.origin,
            metrics,
            window,
            cx,
        );

        if let Some(range) = selection {
            for (index, row) in flow.rows.iter().enumerate() {
                let (from, to) = (range.start.max(row.start), range.end.min(row.end));
                if from > to || range.end <= row.start || range.start > row.end {
                    continue;
                }
                let col = |offset| flow.rows[index].cells.iter().find(|c| c.byte >= offset).map(|c| c.col);
                let end = row.cells.last().map_or(0, |c| c.col + c.width);
                let (left, right) = (col(from).unwrap_or(end), col(to).unwrap_or(end).max(1));
                let origin =
                    bounds.origin + point(metrics.cell * (left + INDENT) as f32, metrics.line * index as f32);
                let area = size(metrics.cell * right.saturating_sub(left) as f32, metrics.line);
                window.paint_quad(fill(Bounds::new(origin, area), hsla(theme.selection)));
            }
        }

        let style_of = |offset: usize| {
            if offset >= typed {
                return (faint_color(ui), None);
            }
            if marked.as_ref().is_some_and(|range| range.contains(&offset)) {
                let line = UnderlineStyle { thickness: px(1.0), color: None, wavy: false };
                return (hsla(ui.text), Some(line));
            }
            let kind = highlights.iter().find(|(range, _)| range.contains(&offset)).map(|(_, kind)| *kind);
            let color = match kind {
                Some(Highlight::Command) => ui.command,
                Some(Highlight::UnknownCommand) => {
                    let line = UnderlineStyle { thickness: px(1.0), color: Some(hsla(ui.error)), wavy: true };
                    return (hsla(ui.text), Some(line));
                }
                Some(Highlight::Option) => ui.option,
                Some(Highlight::Quoted) => ui.quoted,
                Some(Highlight::Variable) => ui.variable,
                Some(Highlight::Operator | Highlight::Comment) => return (dim_color(ui), None),
                Some(Highlight::Text) | None => ui.text,
            };
            (hsla(color), None)
        };
        for (index, row) in flow.rows.iter().enumerate() {
            let y = bounds.top() + metrics.line * index as f32;
            let mut cells = row.cells.iter().peekable();
            while let Some(first) = cells.next() {
                let style = style_of(first.byte);
                let mut text = shown[first.byte..first.byte + first.len].to_owned();
                // Clusters of several characters are placed one at a time.
                let simple = |cell: &crate::editor::Cell| {
                    cell.width == 1 && shown[cell.byte..cell.byte + cell.len].chars().nth(1).is_none()
                };
                let grid = simple(first);
                while grid
                    && let Some(next) = cells.next_if(|next| simple(next) && style_of(next.byte) == style)
                {
                    text.push_str(&shown[next.byte..next.byte + next.len]);
                }
                if text == "\t" {
                    continue;
                }
                let x = bounds.left() + metrics.cell * (first.col + INDENT) as f32;
                let runs = [run(text.len(), style.0, style.1)];
                paint::line(SharedString::from(text), &runs, grid, point(x, y), metrics, window, cx);
            }
        }

        let at = layout.point_of(flow, cursor);
        let color = hsla(theme.cursor);
        if !focused {
            let area = Bounds::new(at, size(metrics.cell, metrics.line));
            window.paint_quad(outline(area, color.opacity(0.5), gpui::BorderStyle::Solid));
        } else if blink {
            paint_cursor(shape, at, metrics, 1, color, window);
        }
    }
}

pub fn paint_cursor(
    shape: CursorShape,
    at: Point<Pixels>,
    metrics: &Metrics,
    cells: u16,
    color: gpui::Hsla,
    window: &mut Window,
) {
    let width = metrics.cell * f32::from(cells);
    let bounds = match shape {
        CursorShape::Bar => Bounds::new(at - point(px(1.0), px(0.0)), size(px(2.0), metrics.line)),
        CursorShape::Block => Bounds::new(at, size(width, metrics.line)),
        CursorShape::Underline => {
            Bounds::new(at + point(px(0.0), metrics.line - px(2.0)), size(width, px(2.0)))
        }
    };
    let color = if shape == CursorShape::Block { color.opacity(0.55) } else { color };
    window.paint_quad(fill(bounds, color));
}
