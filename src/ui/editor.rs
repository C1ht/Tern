//! A plain-text editor for one remote file: opened from the SFTP view, saved back over
//! SFTP in place so the file keeps its owner and permissions.

use std::ops::Range;
use std::time::Instant;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, FontWeight, GlobalElementId,
    KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point,
    ScrollWheelEvent, SharedString, Style, Task, TextRun, UTF16Selection, Window, actions, div,
    fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use super::{Tone, button, button_icon, error_text, icon};
use crate::assets::Icon;
use crate::sftp::Sftp;
use crate::theme::{MONO_FONT, Palette};

actions!(
    code_editor,
    [
        Backspace,
        Delete,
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
        PageUp,
        PageDown,
        Newline,
        Indent,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Save,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let c = Some("CodeEditor");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("ctrl-left", WordLeft, c),
        KeyBinding::new("ctrl-right", WordRight, c),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, c),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, c),
        KeyBinding::new("home", LineStart, c),
        KeyBinding::new("end", LineEnd, c),
        KeyBinding::new("shift-home", SelectLineStart, c),
        KeyBinding::new("shift-end", SelectLineEnd, c),
        KeyBinding::new("ctrl-home", DocStart, c),
        KeyBinding::new("ctrl-end", DocEnd, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("enter", Newline, c),
        KeyBinding::new("tab", Indent, c),
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("ctrl-x", Cut, c),
        KeyBinding::new("ctrl-v", Paste, c),
        KeyBinding::new("ctrl-z", Undo, c),
        KeyBinding::new("ctrl-shift-z", Redo, c),
        KeyBinding::new("ctrl-y", Redo, c),
        KeyBinding::new("ctrl-s", Save, c),
    ]);
}

const LINE_HEIGHT: f32 = 22.;
const FONT_SIZE: f32 = 13.;
const TAB_WIDTH: usize = 4;

pub enum EditorEvent {
    Back,
}

#[derive(Clone)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
}

/// What the last paint measured, for mouse hits and scrolling.
#[derive(Clone, Copy)]
struct Layout {
    bounds: Bounds<Pixels>,
    text_left: Pixels,
    char_width: Pixels,
}

pub struct RemoteEditor {
    focus: FocusHandle,
    path: String,
    host: String,
    sftp: Sftp,
    text: String,
    /// What is on the server, to count changed lines and to revert to.
    saved: String,
    crlf: bool,
    indent: &'static str,
    /// Byte offset of the start of each line.
    line_starts: Vec<usize>,
    changed: Vec<bool>,
    changed_count: usize,
    cursor: usize,
    anchor: Option<usize>,
    marked: Option<Range<usize>>,
    /// The column up and down try to keep, in display columns.
    goal_column: Option<usize>,
    scroll: Point<Pixels>,
    autoscroll: bool,
    selecting: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_typed: Option<Instant>,
    layout: Option<Layout>,
    saving: bool,
    confirm_discard: bool,
    status: Option<(bool, String)>,
    _save: Option<Task<()>>,
}

impl EventEmitter<EditorEvent> for RemoteEditor {}

impl Focusable for RemoteEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The display width of a line prefix, with tabs as four columns.
fn display_columns(text: &str) -> usize {
    text.chars().map(|c| if c == '\t' { TAB_WIDTH } else { 1 }).sum()
}

/// A line as it is drawn, with tabs expanded.
fn expand_tabs(text: &str) -> String {
    text.replace('\t', &" ".repeat(TAB_WIDTH))
}

/// Lines that differ between two texts, found by trimming the common start and end.
fn changed_lines(old: &str, new: &str) -> Vec<bool> {
    let old: Vec<&str> = old.split('\n').collect();
    let new: Vec<&str> = new.split('\n').collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = vec![false; new.len()];
    for flag in &mut out[prefix..new.len() - suffix] {
        *flag = true;
    }
    // A deletion with nothing added in its place marks the line after it.
    if prefix == new.len() - suffix && old.len() > new.len() && prefix < out.len() {
        out[prefix] = true;
    }
    out
}

/// What kind of file this is, for the status bar.
fn language(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "sh" | "bash" | "zsh" => "Shell script",
        "py" => "Python",
        "rs" => "Rust",
        "js" => "JavaScript",
        "ts" => "TypeScript",
        "json" => "JSON",
        "yml" | "yaml" => "YAML",
        "toml" => "TOML",
        "ini" | "conf" | "cfg" => "Configuration",
        "md" => "Markdown",
        "html" | "htm" => "HTML",
        "css" => "CSS",
        "sql" => "SQL",
        "xml" => "XML",
        _ if name == "dockerfile" => "Dockerfile",
        _ if name == "makefile" => "Makefile",
        _ => "Plain text",
    }
}

impl RemoteEditor {
    pub fn new(path: String, host: String, text: String, sftp: Sftp, cx: &mut Context<Self>) -> Self {
        let crlf = text.contains("\r\n");
        let text = if crlf { text.replace("\r\n", "\n") } else { text };
        let indent = if text.lines().any(|l| l.starts_with('\t')) { "\t" } else { "    " };
        let mut editor = Self {
            focus: cx.focus_handle(),
            path,
            host,
            sftp,
            saved: text.clone(),
            text,
            crlf,
            indent,
            line_starts: Vec::new(),
            changed: Vec::new(),
            changed_count: 0,
            cursor: 0,
            anchor: None,
            marked: None,
            goal_column: None,
            scroll: Point::default(),
            autoscroll: false,
            selecting: false,
            undo: Vec::new(),
            redo: Vec::new(),
            last_typed: None,
            layout: None,
            saving: false,
            confirm_discard: false,
            status: None,
            _save: None,
        };
        editor.reindex();
        editor
    }

    fn dirty(&self) -> bool {
        self.text != self.saved
    }

    fn reindex(&mut self) {
        self.line_starts = std::iter::once(0)
            .chain(self.text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        self.changed = changed_lines(&self.saved, &self.text);
        self.changed_count = self.changed.iter().filter(|c| **c).count();
    }

    fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// The byte range of a line, without its newline.
    fn line_range(&self, row: usize) -> Range<usize> {
        let start = self.line_starts[row];
        let end = self
            .line_starts
            .get(row + 1)
            .map(|next| next - 1)
            .unwrap_or(self.text.len());
        start..end
    }

    fn row_of(&self, offset: usize) -> usize {
        match self.line_starts.binary_search(&offset) {
            Ok(row) => row,
            Err(next) => next - 1,
        }
    }

    fn column_of(&self, offset: usize) -> usize {
        let row = self.row_of(offset);
        display_columns(&self.text[self.line_starts[row]..offset])
    }

    /// The offset in `row` closest to display column `column`.
    fn offset_at(&self, row: usize, column: usize) -> usize {
        let range = self.line_range(row);
        let mut col = 0;
        for (i, ch) in self.text[range.clone()].char_indices() {
            let width = if ch == '\t' { TAB_WIDTH } else { 1 };
            if col + width / 2 >= column && col <= column {
                return range.start + if column > col + width / 2 { i + ch.len_utf8() } else { i };
            }
            col += width;
            if col > column {
                return range.start + i + ch.len_utf8();
            }
        }
        range.end
    }

    fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?;
        (anchor != self.cursor).then(|| anchor.min(self.cursor)..anchor.max(self.cursor))
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        }
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.text = snapshot.text;
        self.cursor = snapshot.cursor.min(self.text.len());
        self.anchor = snapshot.anchor.map(|a| a.min(self.text.len()));
        self.marked = None;
        self.reindex();
        self.autoscroll = true;
    }

    /// Replaces `range` with `new`, keeping undo history. Typing runs are undone together.
    fn edit(&mut self, range: Range<usize>, new: &str, typing: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        let joins = typing && self.last_typed.is_some_and(|t| now.duration_since(t).as_millis() < 1000);
        if !joins {
            self.undo.push(self.snapshot());
            if self.undo.len() > 500 {
                self.undo.remove(0);
            }
        }
        self.last_typed = typing.then_some(now);
        self.redo.clear();
        self.text.replace_range(range.clone(), new);
        self.cursor = range.start + new.len();
        self.anchor = None;
        self.goal_column = None;
        self.status = None;
        self.confirm_discard = false;
        self.reindex();
        self.autoscroll = true;
        cx.notify();
    }

    fn insert(&mut self, new: &str, typing: bool, cx: &mut Context<Self>) {
        let range = self.selection().unwrap_or(self.cursor..self.cursor);
        self.edit(range, new, typing, cx);
    }

    fn move_to(&mut self, offset: usize, select: bool, cx: &mut Context<Self>) {
        if select {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = offset.min(self.text.len());
        self.last_typed = None;
        self.autoscroll = true;
        cx.notify();
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.text[..offset]
            .grapheme_indices(true)
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.text[offset..]
            .graphemes(true)
            .next()
            .map(|g| offset + g.len())
            .unwrap_or(self.text.len())
    }

    fn previous_word(&self, offset: usize) -> usize {
        self.text[..offset]
            .unicode_word_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_word(&self, offset: usize) -> usize {
        self.text[offset..]
            .unicode_word_indices()
            .next()
            .map(|(i, w)| offset + i + w.len())
            .unwrap_or(self.text.len())
    }

    fn vertical(&mut self, rows: isize, select: bool, cx: &mut Context<Self>) {
        let row = self.row_of(self.cursor);
        let goal = *self.goal_column.get_or_insert(self.column_of(self.cursor));
        let target = row as isize + rows;
        let offset = if target < 0 {
            0
        } else if target as usize >= self.line_count() {
            self.text.len()
        } else {
            self.offset_at(target as usize, goal)
        };
        self.move_to(offset, select, cx);
        self.goal_column = Some(goal);
    }

    fn page_rows(&self) -> isize {
        self.layout
            .map(|l| (l.bounds.size.height / px(LINE_HEIGHT)).floor() as isize - 2)
            .unwrap_or(20)
            .max(1)
    }

    fn horizontal(&mut self, to: usize, select: bool, cx: &mut Context<Self>) {
        self.goal_column = None;
        self.move_to(to, select, cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let to = match self.selection() {
            Some(range) => range.start,
            None => self.previous_boundary(self.cursor),
        };
        self.horizontal(to, false, cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let to = match self.selection() {
            Some(range) => range.end,
            None => self.next_boundary(self.cursor),
        };
        self.horizontal(to, false, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.horizontal(self.previous_boundary(self.cursor), true, cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.horizontal(self.next_boundary(self.cursor), true, cx);
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.horizontal(self.previous_word(self.cursor), false, cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.horizontal(self.next_word(self.cursor), false, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.horizontal(self.previous_word(self.cursor), true, cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.horizontal(self.next_word(self.cursor), true, cx);
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1, false, cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1, false, cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1, true, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1, true, cx);
    }

    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-self.page_rows(), false, cx);
    }

    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(self.page_rows(), false, cx);
    }

    /// Home goes to the first non-blank character, then to the very start.
    fn smart_home(&self) -> usize {
        let range = self.line_range(self.row_of(self.cursor));
        let line = &self.text[range.clone()];
        let first = range.start + (line.len() - line.trim_start().len());
        if self.cursor == first { range.start } else { first }
    }

    fn line_start(&mut self, _: &LineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.horizontal(self.smart_home(), false, cx);
    }

    fn line_end(&mut self, _: &LineEnd, _: &mut Window, cx: &mut Context<Self>) {
        let end = self.line_range(self.row_of(self.cursor)).end;
        self.horizontal(end, false, cx);
    }

    fn select_line_start(&mut self, _: &SelectLineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.horizontal(self.smart_home(), true, cx);
    }

    fn select_line_end(&mut self, _: &SelectLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        let end = self.line_range(self.row_of(self.cursor)).end;
        self.horizontal(end, true, cx);
    }

    fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.horizontal(0, false, cx);
    }

    fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.horizontal(self.text.len(), false, cx);
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        let range = match self.selection() {
            Some(range) => range,
            None if self.cursor == 0 => return,
            None => self.previous_boundary(self.cursor)..self.cursor,
        };
        self.edit(range, "", false, cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        let range = match self.selection() {
            Some(range) => range,
            None if self.cursor == self.text.len() => return,
            None => self.cursor..self.next_boundary(self.cursor),
        };
        self.edit(range, "", false, cx);
    }

    /// Enter keeps the indentation of the current line.
    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.line_range(self.row_of(self.cursor));
        let line = &self.text[range.start..self.cursor.max(range.start)];
        let indent: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        self.insert(&format!("\n{indent}"), false, cx);
    }

    fn indent(&mut self, _: &Indent, _: &mut Window, cx: &mut Context<Self>) {
        let indent = self.indent;
        self.insert(indent, false, cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.anchor = Some(0);
        self.cursor = self.text.len();
        cx.notify();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(range) = self.selection() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text[range].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(range) = self.selection() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text[range.clone()].to_string()));
            self.edit(range, "", false, cx);
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.replace("\r\n", "\n");
            self.insert(&text, false, cx);
        }
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.undo.pop() {
            self.redo.push(self.snapshot());
            self.restore(snapshot);
            self.last_typed = None;
            cx.notify();
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.redo.pop() {
            self.undo.push(self.snapshot());
            self.restore(snapshot);
            self.last_typed = None;
            cx.notify();
        }
    }

    fn revert(&mut self, cx: &mut Context<Self>) {
        if self.dirty() {
            let saved = self.saved.clone();
            self.edit(0..self.text.len(), &saved, false, cx);
            self.cursor = self.cursor.min(self.text.len());
        }
    }

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        self.save_now(cx);
    }

    fn save_now(&mut self, cx: &mut Context<Self>) {
        if self.saving || !self.dirty() {
            return;
        }
        self.saving = true;
        self.status = None;
        let text = self.text.clone();
        let bytes = if self.crlf {
            text.replace('\n', "\r\n").into_bytes()
        } else {
            text.clone().into_bytes()
        };
        let job = cx.background_spawn(self.sftp.save(self.path.clone(), bytes));
        self._save = Some(cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.saved = text;
                        this.reindex();
                        this.status = Some((true, format!("Saved to {}", this.host)));
                    }
                    Err(err) => this.status = Some((false, format!("Couldn’t save: {err:#}"))),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if self.dirty() && !self.confirm_discard {
            self.confirm_discard = true;
            cx.notify();
            return;
        }
        cx.emit(EditorEvent::Back);
    }

    fn offset_for_point(&self, position: Point<Pixels>) -> usize {
        let Some(layout) = self.layout else { return self.cursor };
        let y = position.y - layout.bounds.top() + self.scroll.y;
        let row = (y / px(LINE_HEIGHT)).floor().max(0.) as usize;
        if row >= self.line_count() {
            return self.text.len();
        }
        let x = position.x - layout.text_left + self.scroll.x;
        let column = (x / layout.char_width).round().max(0.) as usize;
        self.offset_at(row, column)
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        let offset = self.offset_for_point(event.position);
        self.goal_column = None;
        self.last_typed = None;
        match event.click_count {
            2 => {
                let start = self.previous_word(self.next_boundary(offset).min(self.text.len()));
                let end = self.next_word(start);
                self.anchor = Some(start);
                self.cursor = end.max(start);
            }
            n if n >= 3 => {
                let range = self.line_range(self.row_of(offset));
                self.anchor = Some(range.start);
                self.cursor = (range.end + 1).min(self.text.len());
            }
            _ if event.modifiers.shift => {
                self.anchor.get_or_insert(self.cursor);
                self.cursor = offset;
            }
            _ => {
                self.anchor = Some(offset);
                self.cursor = offset;
                self.selecting = true;
            }
        }
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && event.dragging() {
            self.cursor = self.offset_for_point(event.position);
            self.autoscroll = true;
            cx.notify();
        }
    }

    fn on_scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(LINE_HEIGHT));
        self.scroll.y -= delta.y;
        self.scroll.x -= delta.x;
        self.clamp_scroll();
        cx.notify();
    }

    fn clamp_scroll(&mut self) {
        let Some(layout) = self.layout else { return };
        let content = px(LINE_HEIGHT) * self.line_count() as f32;
        let max_y = (content - layout.bounds.size.height + px(LINE_HEIGHT * 4.)).max(px(0.));
        self.scroll.y = self.scroll.y.clamp(px(0.), max_y);
        let widest = self
            .text
            .split('\n')
            .map(display_columns)
            .max()
            .unwrap_or(0) as f32;
        let text_width = layout.bounds.right() - layout.text_left;
        let max_x = (layout.char_width * widest - text_width + layout.char_width * 4.).max(px(0.));
        self.scroll.x = self.scroll.x.clamp(px(0.), max_x);
    }

    /// Scrolls so the cursor is on screen.
    fn reveal_cursor(&mut self) {
        let Some(layout) = self.layout else { return };
        let row = self.row_of(self.cursor) as f32;
        let top = px(LINE_HEIGHT) * row;
        let height = layout.bounds.size.height;
        if top < self.scroll.y {
            self.scroll.y = top;
        } else if top + px(LINE_HEIGHT * 2.) > self.scroll.y + height {
            self.scroll.y = top + px(LINE_HEIGHT * 2.) - height;
        }
        let x = layout.char_width * self.column_of(self.cursor) as f32;
        let width = layout.bounds.right() - layout.text_left - layout.char_width * 2.;
        if x < self.scroll.x {
            self.scroll.x = x;
        } else if x > self.scroll.x + width {
            self.scroll.x = x - width;
        }
        self.clamp_scroll();
    }

    // UTF-16 conversions for the platform input handler.
    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8 = 0;
        let mut utf16 = 0;
        for ch in self.text.chars() {
            if utf16 >= offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.text[..offset.min(self.text.len())].encode_utf16().count()
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let name = self.path.rsplit('/').next().unwrap_or(&self.path).to_string();
        let dirty = self.dirty();
        div()
            .h(px(52.))
            .px(px(16.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(Palette::border())
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(10.))
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(Palette::text_muted())
                            .child(format!("Editing on {}", self.host)),
                    ),
            )
            .map(|d| {
                if self.confirm_discard {
                    d.child(div().text_size(px(13.)).text_color(Palette::text_secondary()).child("Discard your changes?"))
                        .child(button("ed-keep", "Keep Editing", Tone::Secondary).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.confirm_discard = false;
                                cx.notify();
                            },
                        )))
                        .child(
                            button("ed-discard", "Discard", Tone::Primary)
                                .bg(Palette::danger())
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Back))),
                        )
                } else {
                    d.child(
                        button("ed-back", "Back to Files", Tone::Secondary)
                            .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
                    )
                    .child(
                        button("ed-revert", "Revert", Tone::Secondary)
                            .when(!dirty, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| this.revert(cx))),
                    )
                    .child(
                        button(
                            "ed-save",
                            if self.saving { "Saving…".to_string() } else { format!("Save to {}", self.host) },
                            Tone::Primary,
                        )
                        .child(button_icon(Icon::ArrowUp, Tone::Primary))
                        .when(!dirty, |d| d.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| this.save_now(cx))),
                    )
                }
            })
    }

    fn render_path_bar(&self) -> impl IntoElement + use<> {
        let parts: Vec<&str> = self.path.split('/').filter(|p| !p.is_empty()).collect();
        let last = parts.len().saturating_sub(1);
        div()
            .h(px(40.))
            .px(px(16.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .border_b_1()
            .border_color(Palette::border())
            .text_size(px(13.))
            .child(icon(Icon::Server).size(px(14.)).mr(px(4.)))
            .child(div().text_color(Palette::text_muted()).child(self.host.clone()))
            .children(parts.into_iter().enumerate().map(|(i, part)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(icon(Icon::ChevronRight).size(px(12.)).text_color(Palette::text_faint()))
                    .child(div().map(|d| {
                        if i == last {
                            d.text_color(Palette::text()).font_weight(FontWeight::MEDIUM)
                        } else {
                            d.text_color(Palette::text_muted())
                        }
                    }).child(part.to_string()))
            }))
            .when(self.changed_count > 0, |d| {
                d.child(
                    div()
                        .ml(px(12.))
                        .text_color(Palette::accent())
                        .font_weight(FontWeight::MEDIUM)
                        .child(if self.changed_count == 1 {
                            "1 line changed".to_string()
                        } else {
                            format!("{} lines changed", self.changed_count)
                        }),
                )
            })
    }

    fn render_status_bar(&self) -> impl IntoElement + use<> {
        let row = self.row_of(self.cursor);
        let column = self.text[self.line_starts[row]..self.cursor].chars().count() + 1;
        let item = |text: String| div().child(text);
        div()
            .h(px(28.))
            .px(px(14.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(14.))
            .border_t_1()
            .border_color(Palette::border())
            .bg(Palette::sidebar())
            .text_size(px(12.))
            .text_color(Palette::text_muted())
            .child(item(language(&self.path).into()))
            .child(item(format!("Line {}, column {column}", row + 1)))
            .child(item("UTF-8".into()))
            .child(item(if self.crlf { "CRLF" } else { "LF" }.into()))
            .child(div().flex_1())
            .map(|d| match &self.status {
                Some((true, text)) => d.child(div().text_color(Palette::success()).child(text.clone())),
                Some((false, text)) => d.child(error_text(text.clone())),
                None => d.child(item("Saving uploads the file and keeps its permissions".into())),
            })
    }
}

impl EntityInputHandler for RemoteEditor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual.replace(self.range_to_utf16(&range));
        Some(self.text[range].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let range = self.selection().unwrap_or(self.cursor..self.cursor);
        Some(UTF16Selection {
            range: self.range_to_utf16(&range),
            reversed: self.anchor.is_some_and(|a| a > self.cursor),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked.clone())
            .unwrap_or_else(|| self.selection().unwrap_or(self.cursor..self.cursor));
        let text: String = new_text.chars().filter(|c| !c.is_control() || *c == '\t').collect();
        self.marked = None;
        self.edit(range, &text, true, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked.clone())
            .unwrap_or_else(|| self.selection().unwrap_or(self.cursor..self.cursor));
        self.edit(range.clone(), new_text, true, cx);
        self.marked = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout?;
        let start = self.offset_from_utf16(range_utf16.start);
        let row = self.row_of(start) as f32;
        let x = layout.text_left + layout.char_width * self.column_of(start) as f32 - self.scroll.x;
        let y = layout.bounds.top() + px(LINE_HEIGHT) * row - self.scroll.y;
        Some(Bounds::new(point(x, y), size(layout.char_width, px(LINE_HEIGHT))))
    }

    fn character_index_for_point(&mut self, position: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.offset_to_utf16(self.offset_for_point(position)))
    }
}

struct EditorElement {
    editor: Entity<RemoteEditor>,
}

impl IntoElement for EditorElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let font = gpui::font(MONO_FONT);
        let run = TextRun {
            len: 1,
            font,
            color: Palette::text(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let char_width = window
            .text_system()
            .shape_line("0".into(), px(FONT_SIZE), &[run], None)
            .width;
        self.editor.update(cx, |editor, _| {
            let digits = editor.line_count().to_string().len().max(2) as f32;
            editor.layout = Some(Layout {
                bounds,
                text_left: bounds.left() + px(20.) + char_width * digits + px(16.),
                char_width,
            });
            if std::mem::take(&mut editor.autoscroll) {
                editor.reveal_cursor();
            } else {
                editor.clamp_scroll();
            }
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let editor = self.editor.read(cx);
        let Some(layout) = editor.layout else { return };
        let focus = editor.focus.clone();
        let line_height = px(LINE_HEIGHT);
        let font = gpui::font(MONO_FONT);
        let first = (editor.scroll.y / line_height).floor().max(0.) as usize;
        let visible = (bounds.size.height / line_height).ceil() as usize + 1;
        let last = (first + visible).min(editor.line_count());
        let cursor_row = editor.row_of(editor.cursor);
        let selection = editor.selection();
        let text_left = layout.text_left;
        let cw = layout.char_width;
        let scroll_y = editor.scroll.y;
        let row_top = move |row: usize| bounds.top() + line_height * row as f32 - scroll_y;

        // Lines to draw, measured before painting so the editor isn't borrowed while painting.
        struct Row {
            index: usize,
            text: String,
            comment: bool,
            changed: bool,
            selection: Option<(usize, usize)>,
        }
        let rows: Vec<Row> = (first..last)
            .map(|row| {
                let range = editor.line_range(row);
                let line = &editor.text[range.clone()];
                let trimmed = line.trim_start();
                let selection = selection.as_ref().and_then(|sel| {
                    if sel.end < range.start || sel.start > range.end {
                        return None;
                    }
                    let start = sel.start.max(range.start);
                    let end = sel.end.min(range.end);
                    let mut from = display_columns(&editor.text[range.start..start]);
                    let mut to = display_columns(&editor.text[range.start..end]);
                    // Show the newline of a selected line as one extra column.
                    if sel.end > range.end {
                        to += 1;
                    }
                    if from == to && sel.start > range.end {
                        from = to;
                    }
                    Some((from, to))
                });
                Row {
                    index: row,
                    text: expand_tabs(line),
                    comment: trimmed.starts_with('#') || trimmed.starts_with("//"),
                    changed: editor.changed.get(row).copied().unwrap_or(false),
                    selection,
                }
            })
            .collect();
        let cursor_column = editor.column_of(editor.cursor);
        let scroll_x = editor.scroll.x;
        let input_handler = ElementInputHandler::new(bounds, self.editor.clone());
        window.handle_input(&focus, input_handler, cx);

        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            if selection.is_none() {
                window.paint_quad(fill(
                    Bounds::new(point(bounds.left(), row_top(cursor_row)), size(bounds.size.width, line_height)),
                    Palette::surface_hover(),
                ));
            }
            for row in &rows {
                let top = row_top(row.index);
                if row.changed {
                    window.paint_quad(fill(
                        Bounds::new(point(bounds.left(), top), size(px(3.), line_height)),
                        Palette::accent_fill(),
                    ));
                }
                let number = SharedString::from((row.index + 1).to_string());
                let number_run = TextRun {
                    len: number.len(),
                    font: font.clone(),
                    color: if row.index == cursor_row { Palette::text_secondary() } else { Palette::text_faint() },
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = window.text_system().shape_line(number, px(FONT_SIZE), &[number_run], None);
                let x = text_left - px(16.) - shaped.width;
                let _ = shaped.paint(point(x, top), line_height, window, cx);
            }
            let text_bounds = Bounds::from_corners(point(text_left - px(2.), bounds.top()), bounds.bottom_right());
            window.with_content_mask(Some(gpui::ContentMask { bounds: text_bounds }), |window| {
                for row in &rows {
                    let top = row_top(row.index);
                    if let Some((from, to)) = row.selection {
                        let width = cw * (to.max(from) - from) as f32;
                        window.paint_quad(fill(
                            Bounds::new(point(text_left + cw * from as f32 - scroll_x, top), size(width, line_height)),
                            Palette::selection(),
                        ));
                    }
                    if row.text.is_empty() {
                        continue;
                    }
                    let run = TextRun {
                        len: row.text.len(),
                        font: font.clone(),
                        color: if row.comment { Palette::text_muted() } else { Palette::text() },
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let shaped = window
                        .text_system()
                        .shape_line(row.text.clone().into(), px(FONT_SIZE), &[run], None);
                    let _ = shaped.paint(point(text_left - scroll_x, top), line_height, window, cx);
                }
                if focus.is_focused(window) {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(text_left + cw * cursor_column as f32 - scroll_x, row_top(cursor_row) + px(3.)),
                            size(px(2.), line_height - px(6.)),
                        ),
                        Palette::accent(),
                    ));
                }
            });
        });
    }
}

impl Render for RemoteEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(Palette::app())
            .child(self.render_header(cx))
            .child(self.render_path_bar())
            .child(
                div()
                    .id("code")
                    .key_context("CodeEditor")
                    .track_focus(&self.focus)
                    .cursor(CursorStyle::IBeam)
                    .flex_1()
                    .min_h_0()
                    .pt(px(8.))
                    .font_family(MONO_FONT)
                    .on_action(cx.listener(Self::backspace))
                    .on_action(cx.listener(Self::delete))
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
                    .on_action(cx.listener(Self::page_up))
                    .on_action(cx.listener(Self::page_down))
                    .on_action(cx.listener(Self::newline))
                    .on_action(cx.listener(Self::indent))
                    .on_action(cx.listener(Self::select_all))
                    .on_action(cx.listener(Self::copy))
                    .on_action(cx.listener(Self::cut))
                    .on_action(cx.listener(Self::paste))
                    .on_action(cx.listener(Self::undo))
                    .on_action(cx.listener(Self::redo))
                    .on_action(cx.listener(Self::save))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.selecting = false))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.selecting = false))
                    .on_mouse_move(cx.listener(Self::on_mouse_move))
                    .on_scroll_wheel(cx.listener(Self::on_scroll))
                    .child(EditorElement { editor: cx.entity() }),
            )
            .child(self.render_status_bar())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_lines_are_found() {
        assert_eq!(changed_lines("a\nb\nc", "a\nb\nc"), vec![false; 3]);
        assert_eq!(changed_lines("a\nb\nc", "a\nB\nc"), vec![false, true, false]);
        assert_eq!(changed_lines("a\nc", "a\nb\nc"), vec![false, true, false]);
        assert_eq!(changed_lines("a\nb\nc", "a\nc"), vec![false, true]);
    }

    #[test]
    fn tabs_count_as_four_columns() {
        assert_eq!(display_columns("\tx"), 5);
        assert_eq!(expand_tabs("\tx"), "    x");
    }
}
