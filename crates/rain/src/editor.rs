//! The command editor's text, cursor and undo history. Drawing lives in
//! `input.rs`; nothing here knows about the window.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edit {
    Typing,
    Deleting,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    text: String,
    cursor: usize,
}

#[derive(Debug, Default)]
pub struct Editor {
    text: String,
    cursor: usize,
    /// The other end of the selection.
    anchor: Option<usize>,
    /// Text an input method is still composing.
    marked: Option<Range<usize>>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_edit: Option<Edit>,
    /// Column that moving up and down aims for.
    goal: Option<usize>,
    /// Text removed by Ctrl-U, Ctrl-K and Ctrl-W, for Ctrl-Y.
    killed: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    Start,
    End,
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

impl Editor {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn at_end(&self) -> bool {
        self.cursor == self.text.len() && self.selection().is_none()
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?;
        (anchor != self.cursor).then(|| anchor.min(self.cursor)..anchor.max(self.cursor))
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.selection().map(|range| &self.text[range])
    }

    fn remember(&mut self, edit: Edit) {
        // A run of typing or deleting undoes as one step.
        if edit == Edit::Other || self.last_edit != Some(edit) {
            self.undo.push(Snapshot { text: self.text.clone(), cursor: self.cursor });
        }
        self.redo.clear();
        self.last_edit = Some(edit);
        self.goal = None;
    }

    /// Replaces everything, as when a history entry is chosen.
    pub fn set_text(&mut self, text: &str) {
        self.remember(Edit::Other);
        self.text = text.to_owned();
        self.cursor = text.len();
        self.anchor = None;
        self.marked = None;
    }

    /// Empties the editor and forgets its undo history.
    pub fn reset(&mut self) -> String {
        let killed = std::mem::take(&mut self.killed);
        let text = std::mem::take(self).text;
        self.killed = killed;
        text
    }

    fn splice(&mut self, range: Range<usize>, new: &str) {
        self.text.replace_range(range.clone(), new);
        self.cursor = range.start + new.len();
        self.anchor = None;
        self.marked = None;
    }

    pub fn insert(&mut self, new: &str) {
        let range = self.marked.clone().or_else(|| self.selection()).unwrap_or(self.cursor..self.cursor);
        let typing = range.is_empty() && new.chars().count() == 1 && !new.starts_with(char::is_whitespace);
        self.remember(if typing { Edit::Typing } else { Edit::Other });
        self.splice(range, new);
    }

    pub fn replace(&mut self, range: Range<usize>, new: &str) {
        let range = self.clamp(range.start)..self.clamp(range.end);
        self.remember(Edit::Other);
        self.splice(range, new);
    }

    /// Shows text an input method is composing, in place of what it showed
    /// before.
    pub fn compose(&mut self, range: Option<Range<usize>>, new: &str, selected: Option<Range<usize>>) {
        let range = range
            .or_else(|| self.marked.clone())
            .or_else(|| self.selection())
            .unwrap_or(self.cursor..self.cursor);
        let range = self.clamp(range.start)..self.clamp(range.end);
        if self.marked.is_none() {
            self.remember(Edit::Other);
        }
        self.splice(range.clone(), new);
        if !new.is_empty() {
            self.marked = Some(range.start..range.start + new.len());
        }
        if let Some(selected) = selected {
            self.cursor = self.clamp(range.start + selected.end);
            let start = self.clamp(range.start + selected.start);
            self.anchor = (start != self.cursor).then_some(start);
        }
    }

    pub fn unmark(&mut self) {
        self.marked = None;
    }

    fn clamp(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    fn target(&self, motion: Motion) -> usize {
        let (before, after) = self.text.split_at(self.cursor);
        match motion {
            Motion::Left => before.grapheme_indices(true).next_back().map_or(0, |(at, _)| at),
            Motion::Right => after.graphemes(true).next().map_or(self.cursor, |g| self.cursor + g.len()),
            Motion::WordLeft => {
                let trimmed = before.trim_end_matches(|c| !is_word(c));
                let word = trimmed.trim_end_matches(is_word);
                if trimmed.is_empty() { 0 } else { word.len() }
            }
            Motion::WordRight => {
                let rest = after.trim_start_matches(|c| !is_word(c)).trim_start_matches(is_word);
                self.text.len() - rest.len()
            }
            Motion::LineStart => before.rfind('\n').map_or(0, |at| at + 1),
            Motion::LineEnd => after.find('\n').map_or(self.text.len(), |at| self.cursor + at),
            Motion::Start => 0,
            Motion::End => self.text.len(),
        }
    }

    pub fn move_to(&mut self, at: usize, extend: bool) {
        self.anchor = if extend { self.anchor.or(Some(self.cursor)) } else { None };
        self.cursor = self.clamp(at);
        self.last_edit = None;
        self.goal = None;
    }

    pub fn go(&mut self, motion: Motion, extend: bool) {
        // Without Shift, an arrow first collapses the selection.
        let collapsed = self.selection().filter(|_| !extend).and_then(|range| match motion {
            Motion::Left => Some(range.start),
            Motion::Right => Some(range.end),
            _ => None,
        });
        let at = collapsed.unwrap_or_else(|| self.target(motion));
        self.move_to(at, extend);
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.text.len();
    }

    pub fn select_word_at(&mut self, at: usize) {
        self.move_to(at, false);
        let (before, after) = self.text.split_at(self.cursor);
        let start = before.trim_end_matches(is_word).len();
        let end = self.text.len() - after.trim_start_matches(is_word).len();
        if start < end {
            self.anchor = Some(start);
            self.cursor = end;
        }
    }

    /// Deletes the selection, or up to where `motion` leads.
    pub fn delete(&mut self, motion: Motion) {
        let range = self.selection().unwrap_or_else(|| {
            let mut at = self.target(motion);
            // At a line's edge, join it with its neighbour.
            if at == self.cursor {
                at = match motion {
                    Motion::LineStart => self.target(Motion::Left),
                    Motion::LineEnd => self.target(Motion::Right),
                    _ => at,
                };
            }
            at.min(self.cursor)..at.max(self.cursor)
        });
        if range.is_empty() {
            return;
        }
        let single = matches!(motion, Motion::Left | Motion::Right) && self.selection().is_none();
        self.remember(if single { Edit::Deleting } else { Edit::Other });
        if !single {
            self.killed = self.text[range.clone()].to_owned();
        }
        self.splice(range, "");
    }

    pub fn yank(&mut self) {
        let killed = self.killed.clone();
        self.insert(&killed);
    }

    pub fn undo(&mut self) {
        if let Some(previous) = self.undo.pop() {
            self.redo.push(Snapshot { text: self.text.clone(), cursor: self.cursor });
            self.restore(previous);
        }
    }

    pub fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(Snapshot { text: self.text.clone(), cursor: self.cursor });
            self.restore(next);
        }
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.text = snapshot.text;
        self.cursor = snapshot.cursor;
        self.anchor = None;
        self.marked = None;
        self.last_edit = None;
        self.goal = None;
    }

    /// Moves between rows as drawn at `cols` wide. Returns false at the edge,
    /// so the caller can go to history instead.
    pub fn go_vertical(&mut self, down: bool, extend: bool, cols: usize) -> bool {
        let flow = Flow::new(&self.text, cols);
        let (row, col) = flow.position(self.cursor);
        let goal = self.goal.unwrap_or(col);
        let next = if down { row + 1 } else { row.wrapping_sub(1) };
        if next >= flow.rows.len() {
            return false;
        }
        self.move_to(flow.offset(next, goal), extend);
        self.goal = Some(goal);
        true
    }

    pub fn utf16_to_byte(&self, offset: usize) -> usize {
        let mut units = 0;
        for (at, ch) in self.text.char_indices() {
            if units >= offset {
                return at;
            }
            units += ch.len_utf16();
        }
        self.text.len()
    }

    pub fn byte_to_utf16(&self, offset: usize) -> usize {
        self.text[..self.clamp(offset)].encode_utf16().count()
    }
}

/// The part of a suggestion that one press of Option-Right takes: a word with
/// the space or punctuation before it.
pub fn next_word(suggestion: &str) -> &str {
    let rest = suggestion.trim_start_matches(char::is_whitespace);
    let stop = |c: char| c.is_whitespace() || matches!(c, '/' | '=' | ':' | '|' | ';');
    let end = rest
        .char_indices()
        .skip(1)
        .find(|(_, c)| stop(*c))
        // A separator inside a word stays with what came before it.
        .map_or(rest.len(), |(at, c)| if c.is_whitespace() { at } else { at + c.len_utf8() });
    &suggestion[..suggestion.len() - rest.len() + end]
}

/// One cluster of characters and where it is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub byte: usize,
    pub len: usize,
    pub col: usize,
    pub width: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlowRow {
    pub cells: Vec<Cell>,
    /// Byte the row starts at, and where the cursor goes at its end.
    pub start: usize,
    pub end: usize,
}

/// Text laid out on a grid of cells, wrapped at `cols`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flow {
    pub rows: Vec<FlowRow>,
    cols: usize,
}

impl Flow {
    pub fn new(text: &str, cols: usize) -> Self {
        let cols = cols.max(4);
        let mut rows = Vec::new();
        let mut row = FlowRow::default();
        let mut col = 0;
        for (byte, cluster) in text.grapheme_indices(true) {
            if matches!(cluster, "\n" | "\r\n") {
                row.end = byte;
                rows.push(std::mem::take(&mut row));
                row.start = byte + cluster.len();
                col = 0;
                continue;
            }
            let width = if cluster == "\t" { 4 - col % 4 } else { cluster.width().clamp(1, 2) };
            if col + width > cols {
                row.end = byte;
                rows.push(std::mem::take(&mut row));
                row.start = byte;
                col = 0;
            }
            row.cells.push(Cell { byte, len: cluster.len(), col, width });
            col += width;
        }
        row.end = text.len();
        rows.push(row);
        // A full last row leaves no cell for the cursor.
        if col >= cols {
            rows.push(FlowRow { cells: Vec::new(), start: text.len(), end: text.len() });
        }
        Self { rows, cols }
    }

    /// Row and column of a byte offset.
    pub fn position(&self, offset: usize) -> (usize, usize) {
        let row = self.rows.iter().rposition(|row| row.start <= offset).unwrap_or(0);
        let cells = &self.rows[row].cells;
        let col = match cells.iter().find(|cell| cell.byte >= offset) {
            Some(cell) => cell.col,
            None => cells.last().map_or(0, |cell| cell.col + cell.width),
        };
        (row, col.min(self.cols))
    }

    /// Byte offset nearest to a row and column.
    pub fn offset(&self, row: usize, col: usize) -> usize {
        let row = &self.rows[row.min(self.rows.len() - 1)];
        row.cells.iter().find(|cell| cell.col + cell.width > col).map_or(row.end, |cell| cell.byte)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(text: &str) -> Editor {
        let mut editor = Editor::default();
        editor.set_text(text);
        editor
    }

    #[test]
    fn typing_undoes_in_runs() {
        let mut e = Editor::default();
        for ch in ["l", "s", " ", "-", "l"] {
            e.insert(ch);
        }
        assert_eq!(e.text(), "ls -l");
        e.undo();
        assert_eq!(e.text(), "ls ");
        e.undo();
        e.undo();
        assert_eq!(e.text(), "");
        e.redo();
        e.redo();
        e.redo();
        assert_eq!((e.text(), e.cursor()), ("ls -l", 5));
    }

    #[test]
    fn moves_by_word_and_line() {
        let mut e = editor("git commit -m 'x'\nsecond line");
        e.go(Motion::LineStart, false);
        assert_eq!(e.cursor(), 18);
        e.go(Motion::Start, false);
        e.go(Motion::WordRight, false);
        assert_eq!(e.cursor(), 3);
        e.go(Motion::WordRight, true);
        assert_eq!(e.selected_text(), Some(" commit"));
        e.go(Motion::Left, false);
        assert_eq!((e.cursor(), e.selection()), (3, None));
        e.go(Motion::LineEnd, false);
        e.go(Motion::WordLeft, false);
        assert_eq!(e.cursor(), 15);
    }

    #[test]
    fn deletes_and_yanks() {
        let mut e = editor("echo one two");
        e.delete(Motion::WordLeft);
        assert_eq!(e.text(), "echo one ");
        e.delete(Motion::LineStart);
        assert_eq!(e.text(), "");
        e.yank();
        assert_eq!(e.text(), "echo one ");
        let mut e = editor("a\nb");
        e.go(Motion::LineStart, false);
        e.delete(Motion::LineStart);
        assert_eq!(e.text(), "ab", "deleting at a line's start joins lines");
    }

    #[test]
    fn respects_clusters() {
        let mut e = editor("a👨‍👩‍👧é");
        e.go(Motion::Left, false);
        e.go(Motion::Left, false);
        assert_eq!(e.cursor(), 1);
        e.delete(Motion::Right);
        assert_eq!(e.text(), "aé");
    }

    #[test]
    fn typing_replaces_the_selection() {
        let mut e = editor("one two");
        e.select_word_at(1);
        assert_eq!(e.selected_text(), Some("one"));
        e.insert("x");
        assert_eq!((e.text(), e.cursor()), ("x two", 1));
    }

    #[test]
    fn composes_with_an_input_method() {
        let mut e = editor("ab");
        e.move_to(1, false);
        e.compose(None, "ni", Some(2..2));
        assert_eq!((e.text(), e.marked(), e.cursor()), ("anib", Some(1..3), 3));
        e.compose(None, "你", None);
        assert_eq!(e.text(), "a你b");
        e.insert("你");
        assert_eq!((e.text(), e.marked()), ("a你b", None));
        e.undo();
        e.undo();
        assert_eq!(e.text(), "ab");
    }

    #[test]
    fn converts_utf16_offsets() {
        let e = editor("a🙂é");
        assert_eq!(e.utf16_to_byte(3), 5);
        assert_eq!(e.byte_to_utf16(5), 3);
        assert_eq!(e.utf16_to_byte(99), 7);
    }

    #[test]
    fn wraps_text_into_cells() {
        let flow = Flow::new("abcdef\n世界x", 4);
        let starts: Vec<_> = flow.rows.iter().map(|row| (row.start, row.end)).collect();
        assert_eq!(starts, [(0, 4), (4, 6), (7, 13), (13, 14)]);
        assert_eq!(flow.position(5), (1, 1));
        assert_eq!(flow.position(10), (2, 2));
        assert_eq!(flow.offset(2, 1), 7, "the middle of a wide character is its start");
        assert_eq!(flow.offset(1, 99), 6);
        assert_eq!(Flow::new("", 4).rows.len(), 1);
        assert_eq!(Flow::new("abcd", 4).position(4), (1, 0));
    }

    #[test]
    fn moves_between_rows() {
        let mut e = editor("long line\nab\nlong line");
        assert!(!e.go_vertical(true, false, 80));
        assert!(e.go_vertical(false, false, 80));
        assert_eq!(e.cursor(), 12);
        // The column is remembered across the short line.
        assert!(e.go_vertical(false, false, 80));
        assert_eq!(e.cursor(), 9);
        assert!(!e.go_vertical(false, false, 80));
    }

    #[test]
    fn suggestions_are_taken_word_by_word() {
        assert_eq!(next_word("mmit -m 'x'"), "mmit");
        assert_eq!(next_word(" -m 'x'"), " -m");
        assert_eq!(next_word("src/main.rs"), "src/");
        assert_eq!(next_word("--color=auto x"), "--color=");
        assert_eq!(next_word("end"), "end");
        assert_eq!(next_word(""), "");
    }
}
