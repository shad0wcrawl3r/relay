//! A multi-line markdown editor (design/README.md §2, the Dev.to editor's
//! body): wrapped lines, line numbers in a pale gutter, the active line
//! tinted, light markdown highlighting, IME, selection, clipboard, undo.
//! Its input handling follows `input.rs`, which follows GPUI's
//! `examples/input.rs` (Copyright Zed Industries, Apache-2.0).

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font, FontWeight, GlobalElementId, Hsla, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ScrollHandle,
    SharedString, Size, Style, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, actions, div, fill,
    font, point, prelude::*, px, relative, rgb, rgba, size,
};
use unicode_segmentation::*;

use crate::theme as t;

actions!(
    text_editor,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteToLineStart,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        LineStart,
        LineEnd,
        SelectLineStart,
        SelectLineEnd,
        DocStart,
        DocEnd,
        SelectDocStart,
        SelectDocEnd,
        SelectAll,
        Newline,
        Indent,
        Paste,
        Cut,
        Copy,
        Undo,
        Redo,
        Cancel,
        ShowCharacterPalette,
    ]
);

pub const FONT_FAMILY: &str = "Menlo";
const FONT_SIZE: f32 = 14.;
const LINE_HEIGHT: f32 = 22.;
const GUTTER: f32 = 52.;
/// Typing within this long undoes as one step.
const COALESCE: Duration = Duration::from_millis(1000);
const HISTORY: usize = 500;

/// What the editor tells its owner.
pub enum EditorEvent {
    Changed,
    /// Escape.
    Cancel,
}

#[derive(Clone)]
struct Snapshot {
    text: String,
    selection: Range<usize>,
}

pub struct TextEditor {
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    is_selecting: bool,
    /// Where up and down aim, kept across a run of them.
    goal_x: Option<Pixels>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// When the last typed character went in, to group typing for undo.
    typed_at: Option<Instant>,
    layout: Option<Layout>,
    scroll: ScrollHandle,
    /// Bring the cursor into view at the next paint.
    autoscroll: bool,
}

/// The last painted text, for hit-testing and the IME.
struct Layout {
    lines: Vec<LaidLine>,
    /// Window position of the text's top left (after the gutter).
    origin: Point<Pixels>,
}

struct LaidLine {
    /// Byte offset of the line in the text.
    start: usize,
    /// Offset of the line's top from the text's top.
    y: Pixels,
    line: WrappedLine,
    /// Its visual rows: (byte index in the line, x where the row starts).
    rows: Vec<(usize, Pixels)>,
}

impl LaidLine {
    fn height(&self) -> Pixels {
        px(LINE_HEIGHT) * self.rows.len() as f32
    }

    fn end(&self) -> usize {
        self.start + self.line.len()
    }

    /// The row an index (in the line) is drawn on. An index on a wrap
    /// boundary starts the next row.
    fn row_of(&self, i: usize) -> usize {
        self.rows.iter().rposition(|(s, _)| *s <= i).unwrap_or(0)
    }

    /// Where an index (in the line) is drawn, from the line's top left.
    fn position(&self, i: usize) -> Point<Pixels> {
        let r = self.row_of(i);
        let x = self.line.unwrapped_layout.x_for_index(i) - self.rows[r].1;
        point(x, px(LINE_HEIGHT) * r as f32)
    }

    /// The index nearest a point given from the line's top left.
    fn index_at(&self, p: Point<Pixels>) -> usize {
        let r = ((p.y / px(LINE_HEIGHT)).floor().max(0.) as usize).min(self.rows.len() - 1);
        let (start, start_x) = self.rows[r];
        let end = self.rows.get(r + 1).map_or(self.line.len(), |(s, _)| *s);
        let i = self.line.unwrapped_layout.closest_index_for_x(p.x.max(px(0.)) + start_x);
        // Clicking past a wrapped row's end lands before its last character,
        // so the cursor stays on that row.
        let last = if r + 1 < self.rows.len() { prev_char(&self.line.text, end).max(start) } else { end };
        i.clamp(start, last)
    }
}

fn prev_char(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map_or(0, |(j, _)| j)
}

fn rows_of(line: &WrappedLine) -> Vec<(usize, Pixels)> {
    let mut rows = vec![(0, px(0.))];
    for b in line.wrap_boundaries.iter() {
        let g = &line.unwrapped_layout.runs[b.run_ix].glyphs[b.glyph_ix];
        rows.push((g.index, g.position.x));
    }
    rows
}

impl TextEditor {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            is_selecting: false,
            goal_x: None,
            undo: vec![],
            redo: vec![],
            typed_at: None,
            layout: None,
            scroll: ScrollHandle::new(),
            autoscroll: false,
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Replaces the text (another post opened): cursor at the start, no
    /// undo history, no Changed.
    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.content = text.into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.undo.clear();
        self.redo.clear();
        self.typed_at = None;
        self.goal_x = None;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// Inserts text at the cursor, replacing the selection, as typing would
    /// (the toolbar and the image dialog use it).
    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.typed_at = None;
        self.replace_text_in_range(None, text, window, cx);
    }

    /// Wraps the selection in `before` and `after` (Bold, Italic, Link), or
    /// inserts both with the cursor between them.
    pub fn wrap(&mut self, before: &str, after: &str, window: &mut Window, cx: &mut Context<Self>) {
        let r = self.selected_range.clone();
        let inner = self.content[r.clone()].to_string();
        self.insert(&format!("{before}{inner}{after}"), window, cx);
        let start = r.start + before.len();
        self.selected_range = start..start + inner.len();
        cx.notify();
    }

    /// Puts `prefix` at the start of the cursor's line (Heading, Quote, lists).
    pub fn prefix_line(&mut self, prefix: &str, window: &mut Window, cx: &mut Context<Self>) {
        let start = line_start(&self.content, self.cursor_offset());
        let sel = self.selected_range.clone();
        self.selected_range = start..start;
        self.insert(prefix, window, cx);
        self.selected_range = sel.start + prefix.len()..sel.end + prefix.len();
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed { self.selected_range.start } else { self.selected_range.end }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.after_move(window, cx);
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.after_move(window, cx);
    }

    fn after_move(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.typed_at = None;
        self.autoscroll = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content.grapheme_indices(true).rev().find_map(|(i, _)| (i < offset).then_some(i)).unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content.grapheme_indices(true).find_map(|(i, _)| (i > offset).then_some(i)).unwrap_or(self.content.len())
    }

    // Movement.

    fn left(&mut self, _: &Left, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        let to = if self.selected_range.is_empty() { self.previous_boundary(self.cursor_offset()) } else { self.selected_range.start };
        self.move_to(to, w, cx);
    }

    fn right(&mut self, _: &Right, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        let to = if self.selected_range.is_empty() { self.next_boundary(self.cursor_offset()) } else { self.selected_range.end };
        self.move_to(to, w, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(self.previous_boundary(self.cursor_offset()), w, cx);
    }

    fn select_right(&mut self, _: &SelectRight, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(self.next_boundary(self.cursor_offset()), w, cx);
    }

    fn word_left(&mut self, _: &WordLeft, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(word_left(&self.content, self.cursor_offset()), w, cx);
    }

    fn word_right(&mut self, _: &WordRight, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(word_right(&self.content, self.cursor_offset()), w, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(word_left(&self.content, self.cursor_offset()), w, cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(word_right(&self.content, self.cursor_offset()), w, cx);
    }

    fn line_start(&mut self, _: &LineStart, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(line_start(&self.content, self.cursor_offset()), w, cx);
    }

    fn line_end(&mut self, _: &LineEnd, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(line_end(&self.content, self.cursor_offset()), w, cx);
    }

    fn select_line_start(&mut self, _: &SelectLineStart, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(line_start(&self.content, self.cursor_offset()), w, cx);
    }

    fn select_line_end(&mut self, _: &SelectLineEnd, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(line_end(&self.content, self.cursor_offset()), w, cx);
    }

    fn doc_start(&mut self, _: &DocStart, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(0, w, cx);
    }

    fn doc_end(&mut self, _: &DocEnd, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.content.len(), w, cx);
    }

    fn select_doc_start(&mut self, _: &SelectDocStart, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(0, w, cx);
    }

    fn select_doc_end(&mut self, _: &SelectDocEnd, w: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(self.content.len(), w, cx);
    }

    fn select_all(&mut self, _: &SelectAll, w: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        self.after_move(w, cx);
    }

    /// The offset a row up (-1) or down (+1) from the cursor, keeping the
    /// column; the text's start or end past the first or last row.
    fn vertical(&mut self, dir: i32) -> usize {
        let cur = self.cursor_offset();
        let Some(l) = &self.layout else { return cur };
        let Some(pos) = l.position(cur) else { return cur };
        let x = *self.goal_x.get_or_insert(pos.x);
        let y = pos.y + px(LINE_HEIGHT) * dir as f32 + px(LINE_HEIGHT / 2.);
        if y < px(0.) {
            return 0;
        }
        if l.lines.last().is_some_and(|last| y >= last.y + last.height()) {
            return self.content.len();
        }
        l.index_at(point(x, y))
    }

    fn up(&mut self, _: &Up, w: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(-1);
        let goal = self.goal_x;
        self.move_to(to, w, cx);
        self.goal_x = goal;
    }

    fn down(&mut self, _: &Down, w: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(1);
        let goal = self.goal_x;
        self.move_to(to, w, cx);
        self.goal_x = goal;
    }

    fn select_up(&mut self, _: &SelectUp, w: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(-1);
        let goal = self.goal_x;
        self.select_to(to, w, cx);
        self.goal_x = goal;
    }

    fn select_down(&mut self, _: &SelectDown, w: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(1);
        let goal = self.goal_x;
        self.select_to(to, w, cx);
        self.goal_x = goal;
    }

    // Editing.

    fn backspace(&mut self, _: &Backspace, w: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if prev == self.cursor_offset() {
                return;
            }
            self.select_to(prev, w, cx)
        }
        self.typed_at = None;
        self.replace_text_in_range(None, "", w, cx)
    }

    fn delete(&mut self, _: &Delete, w: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if next == self.cursor_offset() {
                return;
            }
            self.select_to(next, w, cx)
        }
        self.typed_at = None;
        self.replace_text_in_range(None, "", w, cx)
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, w: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(word_left(&self.content, self.cursor_offset()), w, cx);
        }
        self.typed_at = None;
        self.replace_text_in_range(None, "", w, cx)
    }

    fn delete_to_line_start(&mut self, _: &DeleteToLineStart, w: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(line_start(&self.content, self.cursor_offset()), w, cx);
        }
        self.typed_at = None;
        self.replace_text_in_range(None, "", w, cx)
    }

    /// Enter: a new line that carries on a list or quote; Enter on an empty
    /// list item ends the list.
    fn newline(&mut self, _: &Newline, w: &mut Window, cx: &mut Context<Self>) {
        let cur = self.cursor_offset();
        let start = line_start(&self.content, cur);
        let line = &self.content[start..line_end(&self.content, cur)];
        self.typed_at = None;
        if self.selected_range.is_empty() {
            match continue_line(line) {
                Some(Continue::End) => {
                    self.selected_range = start..line_end(&self.content, cur);
                    self.replace_text_in_range(None, "", w, cx);
                    return;
                }
                Some(Continue::With(prefix)) => {
                    self.replace_text_in_range(None, &format!("\n{prefix}"), w, cx);
                    return;
                }
                None => {}
            }
        }
        self.replace_text_in_range(None, "\n", w, cx)
    }

    fn indent(&mut self, _: &Indent, w: &mut Window, cx: &mut Context<Self>) {
        self.typed_at = None;
        self.replace_text_in_range(None, "  ", w, cx)
    }

    fn paste(&mut self, _: &Paste, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.typed_at = None;
            self.replace_text_in_range(None, &text.replace("\r\n", "\n"), w, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, w: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
            self.typed_at = None;
            self.replace_text_in_range(None, "", w, cx)
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { text: self.content.clone(), selection: self.selected_range.clone() }
    }

    fn restore(&mut self, s: Snapshot, w: &mut Window, cx: &mut Context<Self>) {
        self.content = s.text;
        self.selected_range = s.selection;
        self.selection_reversed = false;
        self.marked_range = None;
        self.typed_at = None;
        self.autoscroll = true;
        w.notify_text_input_changed(&self.focus_handle);
        cx.emit(EditorEvent::Changed);
        cx.notify();
    }

    fn undo(&mut self, _: &Undo, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.undo.pop() {
            self.redo.push(self.snapshot());
            self.restore(s, w, cx);
        }
    }

    fn redo(&mut self, _: &Redo, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.redo.pop() {
            self.undo.push(self.snapshot());
            self.restore(s, w, cx);
        }
    }

    /// Records the text before an edit. Typing a run of characters makes one step.
    fn record(&mut self, typing: bool) {
        let now = Instant::now();
        let joins = typing && self.typed_at.is_some_and(|at| now - at < COALESCE);
        if !joins {
            self.undo.push(self.snapshot());
            if self.undo.len() > HISTORY {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.typed_at = typing.then_some(now);
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = true;
        self.goal_x = None;
        let i = self.index_for_point(ev.position);
        if ev.modifiers.shift {
            self.select_to(i, w, cx);
        } else if ev.click_count == 2 {
            let (a, b) = word_at(&self.content, i);
            self.selected_range = a..b;
            self.selection_reversed = false;
            self.after_move(w, cx);
        } else if ev.click_count >= 3 {
            self.selected_range = line_start(&self.content, i)..line_end(&self.content, i);
            self.selection_reversed = false;
            self.after_move(w, cx);
        } else {
            self.move_to(i, w, cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            let i = self.index_for_point(ev.position);
            self.select_to(i, w, cx);
        }
    }

    fn index_for_point(&self, p: Point<Pixels>) -> usize {
        let Some(l) = &self.layout else { return 0 };
        l.index_at(p - l.origin)
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8 = 0;
        let mut utf16 = 0;
        for ch in self.content.chars() {
            if utf16 >= offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16 = 0;
        let mut utf8 = 0;
        for ch in self.content.chars() {
            if utf8 >= offset {
                break;
            }
            utf8 += ch.len_utf8();
            utf16 += ch.len_utf16();
        }
        utf16
    }

    fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(r.start)..self.offset_to_utf16(r.end)
    }

    fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(r.start)..self.offset_from_utf16(r.end)
    }
}

impl Layout {
    fn line_for(&self, offset: usize) -> Option<&LaidLine> {
        let i = self.lines.partition_point(|l| l.start <= offset);
        self.lines.get(i.checked_sub(1)?)
    }

    /// Where an offset is drawn, from the text's top left.
    fn position(&self, offset: usize) -> Option<Point<Pixels>> {
        let l = self.line_for(offset)?;
        let p = l.position(offset.min(l.end()) - l.start);
        Some(point(p.x, p.y + l.y))
    }

    /// The offset nearest a point given from the text's top left.
    fn index_at(&self, p: Point<Pixels>) -> usize {
        let Some(first) = self.lines.first() else { return 0 };
        if p.y < px(0.) {
            return first.start;
        }
        let l = self.lines.iter().find(|l| p.y < l.y + l.height()).unwrap_or_else(|| self.lines.last().unwrap());
        if p.y >= l.y + l.height() {
            return l.end();
        }
        l.start + l.index_at(point(p.x, p.y - l.y))
    }
}

impl EntityInputHandler for TextEditor {
    fn text_for_range(&mut self, r: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let range = self.range_from_utf16(&r);
        actual.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&self.selected_range), reversed: self.selection_reversed })
    }

    fn set_selected_text_range(&mut self, r: Range<usize>, w: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = self.range_from_utf16(&r);
        self.selection_reversed = false;
        w.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        w.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(&mut self, r: Option<Range<usize>>, new_text: &str, w: &mut Window, cx: &mut Context<Self>) {
        let range = r
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        // One typed character (not a newline, not over a selection) joins the
        // typing before it; anything else is its own undo step. Committing
        // IME text was recorded when composing started.
        if self.marked_range.is_none() {
            let typing = range.is_empty() && new_text.chars().count() == 1 && new_text != "\n";
            self.record(typing);
        }
        self.content.replace_range(range.clone(), new_text);
        let at = range.start + new_text.len();
        self.selected_range = at..at;
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_x = None;
        self.autoscroll = true;
        w.notify_text_input_changed(&self.focus_handle);
        cx.emit(EditorEvent::Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        new_text: &str,
        new_selected: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = r
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        if self.marked_range.is_none() {
            self.record(false);
        }
        self.content.replace_range(range.clone(), new_text);
        self.marked_range = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        let start16 = self.offset_to_utf16(range.start);
        let len16 = new_text.encode_utf16().count();
        self.selected_range = new_selected
            .map(|s| self.range_from_utf16(&(start16 + s.start.min(len16)..start16 + s.end.min(len16))))
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        self.autoscroll = true;
        w.notify_text_input_changed(&self.focus_handle);
        cx.emit(EditorEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(&mut self, r: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let l = self.layout.as_ref()?;
        let range = self.range_from_utf16(&r);
        let a = l.position(range.start)?;
        Some(Bounds::new(l.origin + a, size(px(2.), px(LINE_HEIGHT))))
    }

    fn character_index_for_point(&mut self, p: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let i = self.index_for_point(p);
        Some(self.offset_to_utf16(i))
    }
}

// Text helpers, kept free of GPUI so they can be tested.

pub fn line_start(s: &str, i: usize) -> usize {
    s[..i].rfind('\n').map_or(0, |j| j + 1)
}

pub fn line_end(s: &str, i: usize) -> usize {
    s[i..].find('\n').map_or(s.len(), |j| i + j)
}

fn is_word(w: &str) -> bool {
    w.chars().any(|c| c.is_alphanumeric() || c == '_')
}

/// The start of the word before `i` (skipping the gap before it).
pub fn word_left(s: &str, i: usize) -> usize {
    s[..i].split_word_bound_indices().rev().find(|(_, w)| is_word(w)).map_or(0, |(j, _)| j)
}

/// The end of the word after `i`.
pub fn word_right(s: &str, i: usize) -> usize {
    s[i..].split_word_bound_indices().find(|(_, w)| is_word(w)).map_or(s.len(), |(j, w)| i + j + w.len())
}

/// The word under `i` (double-click), or the gap there.
fn word_at(s: &str, i: usize) -> (usize, usize) {
    s.split_word_bound_indices()
        .find(|(j, w)| *j <= i && i < j + w.len())
        .map_or((i, i), |(j, w)| (j, j + w.len()))
}

#[derive(Debug, PartialEq)]
pub enum Continue {
    /// Start the next line with this.
    With(String),
    /// The item was empty: clear it and end the list.
    End,
}

/// What Enter carries on from a line: list markers (numbered ones counting
/// up), task boxes and quotes, at the same indent.
pub fn continue_line(line: &str) -> Option<Continue> {
    let body = line.trim_start_matches(' ');
    let indent = &line[..line.len() - body.len()];
    let (marker, rest) = if let Some(r) = body.strip_prefix("> ") {
        ("> ".to_string(), r)
    } else if let Some(r) = ["- [ ] ", "- [x] ", "* [ ] ", "* [x] "].iter().find_map(|m| body.strip_prefix(m)) {
        (format!("{} [ ] ", &body[..1]), r)
    } else if let Some(r) = ["- ", "* ", "+ "].iter().find_map(|m| body.strip_prefix(m)) {
        (body[..2].to_string(), r)
    } else {
        let digits = body.chars().take_while(char::is_ascii_digit).count();
        let r = body[digits..].strip_prefix(". ").filter(|_| digits > 0 && digits < 10)?;
        (format!("{}. ", body[..digits].parse::<u64>().ok()? + 1), r)
    };
    if rest.trim().is_empty() {
        Some(Continue::End)
    } else {
        Some(Continue::With(format!("{indent}{marker}")))
    }
}

/// What a span of markdown is drawn as.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Plain,
    /// Markup punctuation: `#`, `**`, `[]()`, list markers.
    Punct,
    Heading,
    Strong,
    Emphasis,
    Code,
    Link,
    /// `<INSERT IMAGE HERE: …>`, still to be swapped on Dev.to.
    Placeholder,
}

pub const PLACEHOLDER_OPEN: &str = "<INSERT IMAGE HERE:";

/// Spans covering one line (byte ranges within it). `fenced` says whether
/// the line is inside a code fence, and is updated past fence lines.
pub fn highlight_line(line: &str, fenced: &mut bool) -> Vec<(Range<usize>, Kind)> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        *fenced = !*fenced;
        return vec![(0..line.len(), Kind::Punct)];
    }
    if *fenced {
        return vec![(0..line.len(), Kind::Code)];
    }
    let mut out = vec![];
    let indent = line.len() - trimmed.len();
    // Block markers.
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
        out.push((0..indent + hashes + 1, Kind::Punct));
        inline(line, indent + hashes + 1, Kind::Heading, &mut out);
        return out;
    }
    let marker = ["> ", "- [ ] ", "- [x] ", "- ", "* ", "+ "]
        .iter()
        .find(|m| trimmed.starts_with(**m))
        .map(|m| m.len())
        .or_else(|| {
            let d = trimmed.chars().take_while(char::is_ascii_digit).count();
            (d > 0 && trimmed[d..].starts_with(". ")).then_some(d + 2)
        })
        .unwrap_or(0);
    if marker > 0 {
        out.push((0..indent + marker, Kind::Punct));
    }
    inline(line, if marker > 0 { indent + marker } else { 0 }, Kind::Plain, &mut out);
    out
}

/// Inline spans from `from` to the line's end: code, placeholders, links,
/// strong and emphasis, the rest as `base`.
fn inline(line: &str, from: usize, base: Kind, out: &mut Vec<(Range<usize>, Kind)>) {
    let b = line.as_bytes();
    let mut plain = from;
    let mut i = from;
    let push = |out: &mut Vec<(Range<usize>, Kind)>, plain: &mut usize, start: usize, spans: &[(Range<usize>, Kind)]| {
        if *plain < start {
            out.push((*plain..start, base));
        }
        out.extend(spans.iter().cloned());
        *plain = spans.last().map_or(start, |s| s.0.end);
    };
    while i < b.len() {
        let rest = &line[i..];
        if b[i] == b'`' {
            if let Some(end) = rest[1..].find('`') {
                let e = i + 1 + end;
                push(out, &mut plain, i, &[(i..i + 1, Kind::Punct), (i + 1..e, Kind::Code), (e..e + 1, Kind::Punct)]);
                i = e + 1;
                continue;
            }
        } else if rest.starts_with(PLACEHOLDER_OPEN) {
            if let Some(end) = rest.find('>') {
                push(out, &mut plain, i, &[(i..i + end + 1, Kind::Placeholder)]);
                i += end + 1;
                continue;
            }
        } else if b[i] == b'[' || (b[i] == b'!' && rest[1..].starts_with('[')) {
            let open = if b[i] == b'!' { 2 } else { 1 };
            if let Some(close) = rest.find("](")
                && let Some(end) = rest[close..].find(')')
                && close >= open
            {
                let (c, e) = (i + close, i + close + end);
                push(
                    out,
                    &mut plain,
                    i,
                    &[(i..i + open, Kind::Punct), (i + open..c, base), (c..c + 2, Kind::Punct), (c + 2..e, Kind::Link), (e..e + 1, Kind::Punct)],
                );
                i = e + 1;
                continue;
            }
        } else if rest.starts_with("**") || rest.starts_with("__") {
            let m = &rest[..2];
            if let Some(end) = rest[2..].find(m).filter(|e| *e > 0) {
                let e = i + 2 + end;
                push(out, &mut plain, i, &[(i..i + 2, Kind::Punct), (i + 2..e, Kind::Strong), (e..e + 2, Kind::Punct)]);
                i = e + 2;
                continue;
            }
        } else if (b[i] == b'*' || b[i] == b'_') && rest.len() > 1 && !rest[1..].starts_with(' ') {
            let m = &rest[..1];
            // `_` inside a word (snake_case) isn't emphasis.
            let word_before = i > 0 && (b[i - 1] as char).is_alphanumeric();
            if !(m == "_" && word_before)
                && let Some(end) = rest[1..].find(m).filter(|e| *e > 0)
            {
                let e = i + 1 + end;
                push(out, &mut plain, i, &[(i..i + 1, Kind::Punct), (i + 1..e, Kind::Emphasis), (e..e + 1, Kind::Punct)]);
                i = e + 1;
                continue;
            }
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    if plain < line.len() {
        out.push((plain..line.len(), base));
    }
}

fn mono() -> Font {
    font(FONT_FAMILY)
}

fn run_for(kind: Kind, len: usize) -> TextRun {
    let (color, weight, bg): (u32, FontWeight, Option<Hsla>) = match kind {
        Kind::Plain => (t::TEXT, FontWeight::NORMAL, None),
        Kind::Punct => (0x52525b, FontWeight::NORMAL, None),
        Kind::Heading | Kind::Strong => (t::TEXT_STRONG, FontWeight::BOLD, None),
        Kind::Emphasis => (t::TEXT_STRONG, FontWeight::NORMAL, None),
        Kind::Code => (t::TEXT_MUTED, FontWeight::NORMAL, None),
        Kind::Link => (0x60a5fa, FontWeight::NORMAL, None),
        Kind::Placeholder => (t::WARN, FontWeight::NORMAL, Some(rgba(0xf59e0b1f).into())),
    };
    let mut f = mono();
    f.weight = weight;
    if kind == Kind::Emphasis {
        f.style = gpui::FontStyle::Italic;
    }
    TextRun { len, font: f, color: rgb(color).into(), background_color: bg, underline: None, strikethrough: None }
}

/// Shapes every line at a wrap width, with its highlighting and the IME's
/// marked text underlined.
fn shape(content: &str, marked: Option<&Range<usize>>, wrap: Pixels, window: &mut Window) -> Vec<LaidLine> {
    let mut fenced = false;
    let mut out = vec![];
    let mut y = px(0.);
    let mut start = 0;
    for text in content.split('\n') {
        let mut runs: Vec<TextRun> = highlight_line(text, &mut fenced).into_iter().map(|(r, k)| run_for(k, r.len())).collect();
        if let Some(m) = marked {
            underline(&mut runs, m.start.saturating_sub(start)..m.end.saturating_sub(start).min(text.len()));
        }
        if runs.is_empty() {
            runs.push(run_for(Kind::Plain, 0));
        }
        let shaped = window
            .text_system()
            .shape_text(SharedString::from(text.to_string()), px(FONT_SIZE), &runs, Some(wrap), None)
            .ok()
            .and_then(|mut v| (!v.is_empty()).then(|| v.remove(0)))
            .unwrap_or_default();
        let rows = rows_of(&shaped);
        let laid = LaidLine { start, y, line: shaped, rows };
        y += laid.height();
        start += text.len() + 1;
        out.push(laid);
    }
    out
}

/// Underlines a range of runs (marked IME text), splitting runs at its ends.
fn underline(runs: &mut Vec<TextRun>, range: Range<usize>) {
    if range.is_empty() {
        return;
    }
    let mut out = vec![];
    let mut at = 0;
    for r in runs.drain(..) {
        let (a, b) = (at, at + r.len);
        at = b;
        let cuts = [a, range.start.clamp(a, b), range.end.clamp(a, b), b];
        for w in cuts.windows(2) {
            if w[1] > w[0] {
                let mut piece = r.clone();
                piece.len = w[1] - w[0];
                if w[0] >= range.start && w[1] <= range.end {
                    piece.underline = Some(UnderlineStyle { color: Some(r.color), thickness: px(1.), wavy: false });
                }
                out.push(piece);
            }
        }
    }
    *runs = out;
}

struct EditorElement {
    editor: Entity<TextEditor>,
}

struct Prepaint {
    lines: Vec<LaidLine>,
    origin: Point<Pixels>,
    selection: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
    active: Option<PaintQuad>,
    numbers: Vec<(Point<Pixels>, gpui::ShapedLine)>,
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, window: &mut Window, _cx: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let editor = self.editor.clone();
        let id = window.request_measured_layout(style, move |known, available, window, cx| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(w) => w,
                _ => px(600.),
            });
            let e = editor.read(cx);
            let content = e.content.clone();
            let lines = shape(&content, None, (width - px(GUTTER)).max(px(40.)), window);
            let height = lines.last().map_or(px(LINE_HEIGHT), |l| l.y + l.height());
            Size { width, height }
        });
        (id, ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Prepaint {
        let e = self.editor.read(cx);
        let origin = point(bounds.left() + px(GUTTER), bounds.top());
        let wrap = (bounds.size.width - px(GUTTER)).max(px(40.));
        let content = e.content.clone();
        let marked = e.marked_range.clone();
        let sel = e.selected_range.clone();
        let cursor_at = e.cursor_offset();
        let focused = e.focus_handle.is_focused(window);
        let lines = shape(&content, marked.as_ref(), wrap, window);
        let lh = px(LINE_HEIGHT);

        let mut selection = vec![];
        if !sel.is_empty() {
            for l in &lines {
                if l.end() < sel.start || l.start > sel.end {
                    continue;
                }
                for (r, (rs, _)) in l.rows.iter().enumerate() {
                    let re = l.rows.get(r + 1).map_or(l.line.len(), |(s, _)| *s);
                    let (a, b) = (sel.start.saturating_sub(l.start).max(*rs), (sel.end - l.start.min(sel.end)).min(re));
                    if a > b || (a == b && !(sel.end > l.start + re && r + 1 == l.rows.len())) {
                        continue;
                    }
                    let x0 = l.position(a).x;
                    // A selection running on past this row fills to its end
                    // (and a little past a line's end, for the newline).
                    let x1 = if sel.end > l.start + re { l.position(re.max(a)).x + px(7.) } else { l.position(b).x };
                    let y = origin.y + l.y + lh * r as f32;
                    selection.push(fill(Bounds::from_corners(point(origin.x + x0, y), point(origin.x + x1.max(x0 + px(2.)), y + lh)), rgba(0x3b82f640)));
                }
            }
        }

        let active_line = lines.iter().rposition(|l| l.start <= cursor_at);
        let cursor = (focused && sel.is_empty())
            .then(|| {
                let l = &lines[active_line?];
                let p = l.position(cursor_at - l.start);
                Some(fill(Bounds::new(point(origin.x + p.x, origin.y + l.y + p.y + px(2.)), size(px(2.), lh - px(4.))), rgb(t::TEXT_STRONG)))
            })
            .flatten();
        let active = active_line.filter(|_| focused).map(|i| {
            let l = &lines[i];
            fill(Bounds::new(point(bounds.left(), origin.y + l.y), size(bounds.size.width, l.height())), rgba(0xffffff06))
        });

        // Line numbers, right-aligned in the gutter.
        let mut numbers = vec![];
        let vis = e.scroll.bounds();
        for (n, l) in lines.iter().enumerate() {
            let top = origin.y + l.y;
            if vis.size.height > px(0.) && (top + l.height() < vis.top() || top > vis.bottom()) {
                continue;
            }
            let color = if Some(n) == active_line && focused { t::TEXT_DIM } else { t::BORDER_STRONG };
            let text = SharedString::from((n + 1).to_string());
            let run = TextRun { len: text.len(), font: mono(), color: rgb(color).into(), background_color: None, underline: None, strikethrough: None };
            let shaped = window.text_system().shape_line(text, px(12.), &[run], None);
            numbers.push((point(bounds.left() + px(GUTTER - 16.) - shaped.width, top), shaped));
        }

        // Keep the cursor in view after it moved.
        if e.autoscroll && vis.size.height > px(0.) {
            if let Some(i) = active_line {
                let l = &lines[i];
                let top = origin.y + l.y + l.position(cursor_at - l.start).y;
                let mut off = e.scroll.offset();
                if top < vis.top() {
                    off.y += vis.top() - top + px(8.);
                } else if top + lh > vis.bottom() {
                    off.y -= top + lh - vis.bottom() + px(8.);
                }
                if off != e.scroll.offset() {
                    e.scroll.set_offset(off);
                    window.refresh();
                }
            }
        }
        let _ = (sel, cx);
        Prepaint { lines, origin, selection, cursor, active, numbers }
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), p: &mut Prepaint, window: &mut Window, cx: &mut App) {
        let focus = self.editor.read(cx).focus_handle.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.editor.clone()), cx);
        if let Some(a) = p.active.take() {
            window.paint_quad(a);
        }
        for q in p.selection.drain(..) {
            window.paint_quad(q);
        }
        let lh = px(LINE_HEIGHT);
        for (at, n) in &p.numbers {
            let _ = n.paint(*at + point(px(0.), px(1.)), lh, gpui::TextAlign::Left, None, window, cx);
        }
        for l in &p.lines {
            let at = point(p.origin.x, p.origin.y + l.y);
            let _ = l.line.paint_background(at, lh, gpui::TextAlign::Left, None, window, cx);
            let _ = l.line.paint(at, lh, gpui::TextAlign::Left, None, window, cx);
        }
        if let Some(c) = p.cursor.take() {
            window.paint_quad(c);
        }
        let lines = std::mem::take(&mut p.lines);
        let origin = p.origin;
        self.editor.update(cx, |e, _| {
            e.layout = Some(Layout { lines, origin });
            e.autoscroll = false;
        });
    }
}

impl Render for TextEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.content.is_empty();
        div()
            .id("text-editor")
            .key_context("TextEditor")
            .track_focus(&self.focus_handle(cx))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::line_start))
            .on_action(cx.listener(Self::line_end))
            .on_action(cx.listener(Self::select_line_start))
            .on_action(cx.listener(Self::select_line_end))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::select_doc_start))
            .on_action(cx.listener(Self::select_doc_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::indent))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(EditorEvent::Cancel)))
            .on_action(cx.listener(|_, _: &ShowCharacterPalette, w, _| w.show_character_palette()))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .font_family(FONT_FAMILY)
            .text_size(px(FONT_SIZE))
            .line_height(px(LINE_HEIGHT))
            .child(
                div()
                    .relative()
                    .w_full()
                    .pb(px(200.))
                    .child(EditorElement { editor: cx.entity() })
                    .when(empty, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .left(px(GUTTER))
                                .text_color(rgb(t::TEXT_DIM))
                                .child(self.placeholder.clone()),
                        )
                    }),
            )
    }
}

impl Focusable for TextEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<EditorEvent> for TextEditor {}

pub fn bind_keys(cx: &mut App) {
    let c = Some("TextEditor");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("alt-backspace", DeleteWordLeft, c),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("alt-left", WordLeft, c),
        KeyBinding::new("alt-right", WordRight, c),
        KeyBinding::new("alt-shift-left", SelectWordLeft, c),
        KeyBinding::new("alt-shift-right", SelectWordRight, c),
        KeyBinding::new("home", LineStart, c),
        KeyBinding::new("end", LineEnd, c),
        KeyBinding::new("cmd-left", LineStart, c),
        KeyBinding::new("cmd-right", LineEnd, c),
        KeyBinding::new("cmd-shift-left", SelectLineStart, c),
        KeyBinding::new("cmd-shift-right", SelectLineEnd, c),
        KeyBinding::new("cmd-up", DocStart, c),
        KeyBinding::new("cmd-down", DocEnd, c),
        KeyBinding::new("cmd-shift-up", SelectDocStart, c),
        KeyBinding::new("cmd-shift-down", SelectDocEnd, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("enter", Newline, c),
        KeyBinding::new("tab", Indent, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("cmd-shift-z", Redo, c),
        KeyBinding::new("escape", Cancel, c),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, c),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(line: &str) -> Vec<(&str, Kind)> {
        let mut fenced = false;
        highlight_line(line, &mut fenced).into_iter().map(|(r, k)| (&line[r], k)).collect()
    }

    #[test]
    fn headings_and_inline_markup() {
        assert_eq!(spans("## Hello **you**"), [("## ", Kind::Punct), ("Hello ", Kind::Heading), ("**", Kind::Punct), ("you", Kind::Strong), ("**", Kind::Punct)]);
        assert_eq!(
            spans("See [the docs](https://x.dev) and `go test`."),
            [
                ("See ", Kind::Plain),
                ("[", Kind::Punct),
                ("the docs", Kind::Plain),
                ("](", Kind::Punct),
                ("https://x.dev", Kind::Link),
                (")", Kind::Punct),
                (" and ", Kind::Plain),
                ("`", Kind::Punct),
                ("go test", Kind::Code),
                ("`", Kind::Punct),
                (".", Kind::Plain),
            ]
        );
        assert_eq!(spans("- <INSERT IMAGE HERE: a diagram> done"), [("- ", Kind::Punct), ("<INSERT IMAGE HERE: a diagram>", Kind::Placeholder), (" done", Kind::Plain)]);
        assert_eq!(spans("snake_case_name and *this*")[0], ("snake_case_name and ", Kind::Plain));
        assert_eq!(spans("2 * 3 = 6"), [("2 * 3 = 6", Kind::Plain)]);
        assert_eq!(spans("#nottitle"), [("#nottitle", Kind::Plain)]);
        assert!(spans("").is_empty());
    }

    #[test]
    fn spans_cover_every_line_exactly() {
        for line in ["a **b", "[x](y", "`a", "**", "é *ü* ß", "1. [a](b) **c** `d`", "> quote _it_"] {
            let mut f = false;
            let s = highlight_line(line, &mut f);
            let mut at = 0;
            for (r, _) in &s {
                assert_eq!(r.start, at, "{line:?}: {s:?}");
                at = r.end;
            }
            assert_eq!(at, line.len(), "{line:?}: {s:?}");
        }
    }

    #[test]
    fn fences() {
        let mut f = false;
        assert_eq!(highlight_line("```rust", &mut f), [(0..7, Kind::Punct)]);
        assert_eq!(highlight_line("let **x** = 1;", &mut f), [(0..14, Kind::Code)]);
        highlight_line("```", &mut f);
        assert!(!f);
    }

    #[test]
    fn enter_carries_lists_on() {
        assert_eq!(continue_line("- one"), Some(Continue::With("- ".into())));
        assert_eq!(continue_line("  * two"), Some(Continue::With("  * ".into())));
        assert_eq!(continue_line("9. nine"), Some(Continue::With("10. ".into())));
        assert_eq!(continue_line("- [x] done"), Some(Continue::With("- [ ] ".into())));
        assert_eq!(continue_line("> quoted"), Some(Continue::With("> ".into())));
        assert_eq!(continue_line("- "), Some(Continue::End));
        assert_eq!(continue_line("plain"), None);
        assert_eq!(continue_line("2024. was a year"), Some(Continue::With("2025. ".into())));
        assert_eq!(continue_line("12345678901. x"), None);
    }

    #[test]
    fn words_and_lines() {
        let s = "hello, big world\nnext";
        assert_eq!(word_left(s, 16), 11);
        assert_eq!(word_left(s, 11), 7);
        assert_eq!(word_right(s, 5), 10);
        assert_eq!(word_right(s, 16), 21);
        assert_eq!(line_start(s, 19), 17);
        assert_eq!(line_end(s, 3), 16);
        assert_eq!(word_at(s, 8), (7, 10));
    }

    #[test]
    fn marked_text_splits_runs() {
        let mut runs = vec![run_for(Kind::Plain, 5), run_for(Kind::Strong, 5)];
        underline(&mut runs, 3..7);
        let lens: Vec<(usize, bool)> = runs.iter().map(|r| (r.len, r.underline.is_some())).collect();
        assert_eq!(lens, [(3, false), (2, true), (2, true), (3, false)]);
    }
}
