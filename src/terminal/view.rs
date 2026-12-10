use alacritty_terminal::index::Side;
use alacritty_terminal::term::TermMode;
use gpui::{
    App, ClipboardItem, Context, FocusHandle, Focusable, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, ScrollDelta, ScrollWheelEvent, Window,
    actions, div, prelude::*, px,
};

use super::element::TerminalElement;
use super::{GridSize, Notice, Terminal, keys};
use crate::ssh::{PtySize, Writer};

actions!(terminal, [Copy, Paste, ScrollPageUp, ScrollPageDown]);

pub const PADDING: Pixels = px(10.);

#[derive(Clone, Copy)]
pub struct CellLayout {
    pub origin: Point<Pixels>,
    pub cell_width: Pixels,
    pub line_height: Pixels,
}

pub enum TerminalEvent {
    /// A right-click that the remote program didn't ask for.
    ContextMenu(Point<Pixels>),
}

impl gpui::EventEmitter<TerminalEvent> for TerminalView {}

/// An open search in the terminal.
pub struct Search {
    pub query: String,
    pub case_sensitive: bool,
    pub regex: bool,
    pub matches: Vec<super::search::Match>,
    /// The match that is picked, counted from the last one so it stays put as new
    /// output arrives.
    from_end: Option<usize>,
    pub error: Option<String>,
    /// Output arrived since the matches were found.
    dirty: bool,
}

impl Search {
    pub fn current(&self) -> Option<usize> {
        let from_end = self.from_end?;
        self.matches.len().checked_sub(from_end + 1)
    }
}

pub struct TerminalView {
    pub terminal: Terminal,
    pub search: Option<Search>,
    pub(super) focus: FocusHandle,
    writer: Option<Writer>,
    pub(super) layout: Option<CellLayout>,
    pty_size: Option<PtySize>,
    selecting: bool,
    scroll_remainder: f32,
    pub font_size: Pixels,
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            search: None,
            terminal: Terminal::new(GridSize {
                cols: 100,
                rows: 30,
            }),
            focus: cx.focus_handle(),
            writer: None,
            layout: None,
            pty_size: None,
            selecting: false,
            scroll_remainder: 0.,
            font_size: px(13.5),
        }
    }

    /// The size last measured from the window, if the view has been laid out.
    pub fn pty_size(&self) -> Option<PtySize> {
        self.pty_size
    }

    pub fn attach(&mut self, writer: Writer) {
        if let Some(size) = self.pty_size {
            writer.resize(size);
        }
        self.writer = Some(writer);
    }

    pub fn detach(&mut self) {
        self.writer = None;
    }

    pub fn is_attached(&self) -> bool {
        self.writer.is_some()
    }

    pub fn feed(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.terminal.feed(bytes);
        if let Some(search) = &mut self.search {
            search.dirty = true;
        }
        for notice in self.terminal.take_notices() {
            match notice {
                Notice::Reply(bytes) => self.write(bytes),
                Notice::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Notice::Bell => {}
            }
        }
    }

    fn write(&self, bytes: Vec<u8>) {
        if let Some(writer) = &self.writer {
            writer.input(bytes);
        }
    }

    pub(super) fn apply_size(&mut self, size: GridSize, cell: (Pixels, Pixels)) {
        let pty = PtySize {
            cols: size.cols as u16,
            rows: size.rows as u16,
            width: (f32::from(cell.0) * size.cols as f32) as u16,
            height: (f32::from(cell.1) * size.rows as f32) as u16,
        };
        if self.pty_size == Some(pty) {
            return;
        }
        self.terminal
            .resize(size, (f32::from(cell.0) as u16, f32::from(cell.1) as u16));
        self.pty_size = Some(pty);
        if let Some(writer) = &self.writer {
            writer.resize(pty);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(bytes) = keys::encode(&event.keystroke, self.terminal.mode()) else {
            return;
        };
        if !self.is_attached() {
            return;
        }
        self.terminal.scroll_to_bottom();
        self.terminal.select_clear();
        self.write(bytes);
        cx.stop_propagation();
        cx.notify();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        self.copy_selection(cx);
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        self.paste_clipboard(cx);
    }

    pub fn has_selection(&self) -> bool {
        self.terminal.selection_text().is_some()
    }

    pub fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.terminal.selection_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, cx);
        }
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.terminal.select_all();
        cx.notify();
    }

    pub fn clear_scrollback(&mut self, cx: &mut Context<Self>) {
        self.terminal.clear_scrollback();
        cx.notify();
    }

    /// Searches the scrollback, picking the match nearest the bottom.
    pub fn set_search(&mut self, query: &str, case_sensitive: bool, regex: bool, cx: &mut Context<Self>) {
        let (matches, error) = match self.terminal.find(query, case_sensitive, regex) {
            Ok(matches) => (matches, None),
            Err(err) => (Vec::new(), Some(err)),
        };
        let from_end = (!matches.is_empty()).then_some(0);
        self.search = Some(Search {
            query: query.to_string(),
            case_sensitive,
            regex,
            matches,
            from_end,
            error,
            dirty: false,
        });
        self.reveal_current();
        cx.notify();
    }

    /// Moves to the next match down (or up), wrapping around.
    pub fn search_step(&mut self, down: bool, cx: &mut Context<Self>) {
        self.refresh_search();
        let Some(search) = &mut self.search else { return };
        let count = search.matches.len();
        if count == 0 {
            return;
        }
        let from_end = search.from_end.unwrap_or(0);
        search.from_end = Some(if down {
            (from_end + count - 1) % count
        } else {
            (from_end + 1) % count
        });
        self.reveal_current();
        cx.notify();
    }

    pub fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search = None;
        cx.notify();
    }

    /// Finds the matches again if output arrived since.
    pub fn refresh_search(&mut self) {
        let Some(search) = &self.search else { return };
        if !search.dirty {
            return;
        }
        let matches = self
            .terminal
            .find(&search.query, search.case_sensitive, search.regex)
            .unwrap_or_default();
        let search = self.search.as_mut().unwrap();
        search.from_end = match search.from_end {
            _ if matches.is_empty() => None,
            Some(n) => Some(n.min(matches.len() - 1)),
            None => Some(0),
        };
        search.matches = matches;
        search.dirty = false;
    }

    fn reveal_current(&mut self) {
        let line = self
            .search
            .as_ref()
            .and_then(|s| s.current().map(|i| s.matches[i].start().line));
        if let Some(line) = line {
            self.terminal.reveal_line(line);
        }
    }

    /// Types a command at the prompt, pasted so that nothing runs early, then presses
    /// Enter if `run` is set.
    pub fn type_command(&mut self, command: &str, run: bool, cx: &mut Context<Self>) {
        if !self.is_attached() {
            return;
        }
        let command = command.trim_end_matches(['\n', '\r']);
        self.terminal.select_clear();
        self.paste_text(command, cx);
        if run {
            self.write(b"\r".to_vec());
        }
    }

    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() || !self.is_attached() {
            return;
        }
        self.terminal.scroll_to_bottom();
        self.write(keys::paste(text, self.terminal.mode()));
        cx.notify();
    }

    fn scroll_page_up(&mut self, _: &ScrollPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.terminal.scroll_page(true);
        cx.notify();
    }

    fn scroll_page_down(&mut self, _: &ScrollPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.terminal.scroll_page(false);
        cx.notify();
    }

    fn cell_at(&self, position: Point<Pixels>) -> Option<(usize, usize, Side)> {
        let layout = self.layout?;
        let x = f32::from(position.x - layout.origin.x).max(0.);
        let y = f32::from(position.y - layout.origin.y).max(0.);
        let w = f32::from(layout.cell_width);
        let col = (x / w) as usize;
        let row = (y / f32::from(layout.line_height)) as usize;
        let side = if x - col as f32 * w < w / 2. {
            Side::Left
        } else {
            Side::Right
        };
        let size = self.terminal.size();
        Some((col.min(size.cols - 1), row.min(size.rows - 1), side))
    }

    fn mouse_reporting(&self, shift: bool) -> bool {
        !shift && self.terminal.mode().intersects(TermMode::MOUSE_MODE)
    }

    fn report_mouse(&self, button: u8, col: usize, row: usize, pressed: bool) {
        let mode = self.terminal.mode();
        let bytes = if mode.contains(TermMode::SGR_MOUSE) {
            let suffix = if pressed { 'M' } else { 'm' };
            format!("\x1b[<{button};{};{}{suffix}", col + 1, row + 1).into_bytes()
        } else {
            let button = if pressed { button } else { 3 };
            let clamp = |v: usize| (32 + 1 + v).min(255) as u8;
            vec![0x1b, b'[', b'M', 32 + button, clamp(col), clamp(row)]
        };
        self.write(bytes);
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus);
        let Some((col, row, side)) = self.cell_at(event.position) else {
            return;
        };
        if self.mouse_reporting(event.modifiers.shift) {
            let button = match event.button {
                MouseButton::Left => 0,
                MouseButton::Middle => 1,
                MouseButton::Right => 2,
                _ => return,
            };
            self.report_mouse(button, col, row, true);
            return;
        }
        match event.button {
            MouseButton::Left => {
                self.terminal
                    .select_start(col, row, side, event.click_count);
                self.selecting = true;
                cx.notify();
            }
            MouseButton::Middle => {
                if let Some(text) = cx.read_from_primary().and_then(|item| item.text()) {
                    self.paste_text(&text, cx);
                }
            }
            MouseButton::Right => cx.emit(TerminalEvent::ContextMenu(event.position)),
            _ => {}
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        if let Some((col, row, side)) = self.cell_at(event.position) {
            self.terminal.select_update(col, row, side);
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.mouse_reporting(event.modifiers.shift) {
            if let Some((col, row, _)) = self.cell_at(event.position) {
                let button = match event.button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    _ => return,
                };
                self.report_mouse(button, col, row, false);
            }
            return;
        }
        if self.selecting {
            self.selecting = false;
            if let Some(text) = self.terminal.selection_text() {
                cx.write_to_primary(ClipboardItem::new_string(text));
            }
        }
    }

    fn on_scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line_height = self.layout.map_or(16., |l| f32::from(l.line_height));
        let delta = match event.delta {
            ScrollDelta::Lines(p) => p.y * 3.,
            ScrollDelta::Pixels(p) => f32::from(p.y) / line_height,
        } + self.scroll_remainder;
        let lines = delta.trunc() as i32;
        self.scroll_remainder = delta.fract();
        if lines == 0 {
            return;
        }

        let mode = self.terminal.mode();
        if self.mouse_reporting(event.modifiers.shift) {
            if let Some((col, row, _)) = self.cell_at(event.position) {
                let button = if lines > 0 { 64 } else { 65 };
                for _ in 0..lines.unsigned_abs() {
                    self.report_mouse(button, col, row, true);
                }
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let arrow: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            self.write(arrow.repeat(lines.unsigned_abs() as usize));
        } else {
            self.terminal.scroll(lines);
            cx.notify();
        }
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_search();
        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .size_full()
            .bg(self.terminal.background())
            .cursor_text()
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::scroll_page_up))
            .on_action(cx.listener(Self::scroll_page_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .child(TerminalElement::new(cx.entity()))
    }
}
