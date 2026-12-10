pub mod element;
pub mod keys;
pub mod view;

use std::cell::RefCell;
use std::rc::Rc;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::color::COUNT;
use alacritty_terminal::index::Direction;
pub use alacritty_terminal::term::search;
use alacritty_terminal::term::{self, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Rgb};
use gpui::Rgba;

use crate::theme::term_colors;

#[derive(Clone, Default)]
struct Listener(Rc<RefCell<Vec<Event>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        self.0.borrow_mut().push(event);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GridSize {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// The most matches a search collects.
pub const MAX_MATCHES: usize = 5000;

/// Escapes the characters a regular expression treats specially.
fn escape_regex(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for c in text.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub enum Notice {
    Reply(Vec<u8>),
    Copy(String),
    Bell,
}

pub struct Terminal {
    term: Term<Listener>,
    parser: Processor,
    listener: Listener,
    cell_px: (u16, u16),
}

impl Terminal {
    pub fn new(size: GridSize) -> Self {
        let listener = Listener::default();
        let config = term::Config {
            scrolling_history: 10_000,
            // A remote host must never be able to read the local clipboard.
            osc52: Osc52::OnlyCopy,
            ..Default::default()
        };
        Self {
            term: Term::new(config, &size, listener.clone()),
            parser: Processor::new(),
            listener,
            cell_px: (8, 16),
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    pub fn take_notices(&mut self) -> Vec<Notice> {
        let events = std::mem::take(&mut *self.listener.0.borrow_mut());
        events
            .into_iter()
            .filter_map(|event| match event {
                Event::PtyWrite(text) => Some(Notice::Reply(text.into_bytes())),
                Event::ClipboardStore(_, text) => Some(Notice::Copy(text)),
                Event::ColorRequest(index, format) => {
                    let c = self.color_at(index);
                    let rgb = Rgb {
                        r: (c.r * 255.) as u8,
                        g: (c.g * 255.) as u8,
                        b: (c.b * 255.) as u8,
                    };
                    Some(Notice::Reply(format(rgb).into_bytes()))
                }
                Event::TextAreaSizeRequest(format) => {
                    let size = self.window_size();
                    Some(Notice::Reply(format(size).into_bytes()))
                }
                Event::Bell => Some(Notice::Bell),
                _ => None,
            })
            .collect()
    }

    pub fn size(&self) -> GridSize {
        GridSize {
            cols: self.term.columns(),
            rows: self.term.screen_lines(),
        }
    }

    pub fn resize(&mut self, size: GridSize, cell_px: (u16, u16)) {
        self.cell_px = cell_px;
        if size != self.size() {
            self.term.resize(size);
        }
    }

    fn window_size(&self) -> WindowSize {
        let size = self.size();
        WindowSize {
            num_lines: size.rows as u16,
            num_cols: size.cols as u16,
            cell_width: self.cell_px.0,
            cell_height: self.cell_px.1,
        }
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn term(&self) -> &Term<impl EventListener> {
        &self.term
    }

    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_page(&mut self, up: bool) {
        self.term
            .scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Converts a viewport cell into a grid point, accounting for scrollback.
    pub fn grid_point(&self, col: usize, row: usize) -> Point {
        let size = self.size();
        let col = col.min(size.cols.saturating_sub(1));
        let row = row.min(size.rows.saturating_sub(1));
        Point::new(Line(row as i32 - self.display_offset() as i32), Column(col))
    }

    pub fn select_start(&mut self, col: usize, row: usize, side: Side, clicks: usize) {
        let kind = match clicks {
            2 => SelectionType::Semantic,
            n if n >= 3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        let point = self.grid_point(col, row);
        self.term.selection = Some(Selection::new(kind, point, side));
    }

    pub fn select_update(&mut self, col: usize, row: usize, side: Side) {
        let point = self.grid_point(col, row);
        if let Some(selection) = self.term.selection.as_mut() {
            selection.update(point, side);
        }
    }

    pub fn select_clear(&mut self) {
        self.term.selection = None;
    }

    /// Selects everything, scrollback included.
    pub fn select_all(&mut self) {
        let mut selection = Selection::new(
            SelectionType::Simple,
            Point::new(self.term.topmost_line(), Column(0)),
            Side::Left,
        );
        selection.update(
            Point::new(self.term.bottommost_line(), self.term.last_column()),
            Side::Right,
        );
        self.term.selection = Some(selection);
    }

    /// Forgets the lines that scrolled off the top; the screen stays as it is.
    pub fn clear_scrollback(&mut self) {
        self.term.selection = None;
        self.term.grid_mut().clear_history();
    }

    /// Every place `query` appears in the scrollback and on screen, top to bottom.
    /// Without `regex`, the query is matched literally.
    pub fn find(&self, query: &str, case_sensitive: bool, regex: bool) -> Result<Vec<search::Match>, String> {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let body = if regex { query.to_string() } else { escape_regex(query) };
        let pattern = format!("{}{body}", if case_sensitive { "(?-i)" } else { "(?i)" });
        let mut search = search::RegexSearch::new(&pattern).map_err(|_| "Not a valid regular expression".to_string())?;
        let start = Point::new(self.term.topmost_line(), Column(0));
        let end = Point::new(self.term.bottommost_line(), self.term.last_column());
        Ok(search::RegexIter::new(start, end, Direction::Right, &self.term, &mut search)
            .filter(|m| m.start() <= m.end())
            .take(MAX_MATCHES)
            .collect())
    }

    /// Scrolls so that `line` is on screen, a third of the way down if it had to move.
    pub fn reveal_line(&mut self, line: Line) {
        let rows = self.size().rows as i32;
        let offset = self.display_offset() as i32;
        let row = line.0 + offset;
        if (0..rows).contains(&row) {
            return;
        }
        let history = self.term.grid().history_size() as i32;
        let wanted = (rows / 3 - line.0).clamp(0, history);
        self.term.scroll_display(Scroll::Delta(wanted - offset));
    }

    /// The whole scrollback and screen as text, without trailing blank lines.
    pub fn all_text(&self) -> String {
        let text = self.term.bounds_to_string(
            Point::new(self.term.topmost_line(), Column(0)),
            Point::new(self.term.bottommost_line(), self.term.last_column()),
        );
        let mut out: String = text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
        out.truncate(out.trim_end().len());
        out.push('\n');
        out
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string().filter(|s| !s.is_empty())
    }

    pub fn background(&self) -> Rgba {
        self.resolve(Color::Named(NamedColor::Background))
    }

    pub fn cursor_color(&self) -> Rgba {
        self.resolve(Color::Named(NamedColor::Cursor))
    }

    pub fn resolve(&self, color: Color) -> Rgba {
        match color {
            Color::Spec(rgb) => to_rgba(rgb),
            Color::Indexed(index) => self.color_at(index as usize),
            Color::Named(named) => self.color_at(named as usize),
        }
    }

    fn color_at(&self, index: usize) -> Rgba {
        if let Some(rgb) = (index < COUNT).then(|| self.term.colors()[index]).flatten() {
            return to_rgba(rgb);
        }
        let p = term_colors();
        match index {
            0..=15 => p.ansi[index],
            16..=231 => {
                let i = index - 16;
                let level = |v: usize| if v == 0 { 0 } else { 55 + v as u8 * 40 };
                to_rgba(Rgb {
                    r: level(i / 36),
                    g: level((i / 6) % 6),
                    b: level(i % 6),
                })
            }
            232..=255 => {
                let v = 8 + (index - 232) as u8 * 10;
                to_rgba(Rgb { r: v, g: v, b: v })
            }
            i if i == NamedColor::Foreground as usize => p.foreground,
            i if i == NamedColor::Background as usize => p.background,
            i if i == NamedColor::Cursor as usize => p.cursor,
            i if i == NamedColor::BrightForeground as usize => p.ansi[15],
            i if i == NamedColor::DimForeground as usize => dim(p.foreground),
            i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => {
                dim(p.ansi[i - NamedColor::DimBlack as usize])
            }
            _ => p.foreground,
        }
    }
}

fn to_rgba(rgb: Rgb) -> Rgba {
    Rgba {
        r: rgb.r as f32 / 255.,
        g: rgb.g as f32 / 255.,
        b: rgb.b as f32 / 255.,
        a: 1.,
    }
}

pub fn dim(c: Rgba) -> Rgba {
    Rgba {
        r: c.r * 0.66,
        g: c.g * 0.66,
        b: c.b * 0.66,
        a: c.a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::term::cell::Flags;

    fn row_text(t: &Terminal, row: i32) -> String {
        let grid = t.term().grid();
        let size = t.size();
        (0..size.cols)
            .map(|c| grid[Point::new(Line(row), Column(c))].c)
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn prints_and_wraps() {
        let mut t = Terminal::new(GridSize { cols: 10, rows: 3 });
        t.feed(b"hello\r\nworld 1234567");
        assert_eq!(row_text(&t, 0), "hello");
        assert_eq!(row_text(&t, 1), "world 1234");
        assert_eq!(row_text(&t, 2), "567");
    }

    #[test]
    fn sgr_colors_and_bold() {
        let mut t = Terminal::new(GridSize { cols: 10, rows: 2 });
        t.feed(b"\x1b[1;31mX\x1b[0m\x1b[38;2;1;2;3mY");
        let grid = t.term().grid();
        let x = &grid[Point::new(Line(0), Column(0))];
        assert!(x.flags.contains(Flags::BOLD));
        assert_eq!(x.fg, Color::Named(NamedColor::Red));
        let y = &grid[Point::new(Line(0), Column(1))];
        assert_eq!(y.fg, Color::Spec(Rgb { r: 1, g: 2, b: 3 }));
    }

    #[test]
    fn device_status_report_is_answered() {
        let mut t = Terminal::new(GridSize { cols: 10, rows: 2 });
        t.feed(b"ab\x1b[6n");
        let replies: Vec<Vec<u8>> = t
            .take_notices()
            .into_iter()
            .filter_map(|n| match n {
                Notice::Reply(b) => Some(b),
                _ => None,
            })
            .collect();
        assert_eq!(replies, vec![b"\x1b[1;3R".to_vec()]);
    }

    #[test]
    fn device_attributes_are_answered() {
        let mut t = Terminal::new(GridSize { cols: 10, rows: 2 });
        t.feed(b"\x1b[c");
        assert!(
            t.take_notices()
                .iter()
                .any(|n| matches!(n, Notice::Reply(b) if b.starts_with(b"\x1b[?")))
        );
    }

    #[test]
    fn clipboard_read_requests_are_ignored() {
        let mut t = Terminal::new(GridSize { cols: 10, rows: 2 });
        t.feed(b"\x1b]52;c;?\x07");
        assert!(t.take_notices().is_empty());
    }

    #[test]
    fn alt_screen_mode() {
        let mut t = Terminal::new(GridSize { cols: 10, rows: 2 });
        t.feed(b"\x1b]0;deploy@web\x07\x1b[?1049h");
        assert!(t.mode().contains(TermMode::ALT_SCREEN));
    }

    #[test]
    fn find_searches_scrollback() {
        let mut t = Terminal::new(GridSize { cols: 20, rows: 3 });
        t.feed(b"nginx start\r\nother\r\nNGINX.service\r\nmore\r\nlast nginx\r\n");
        // Five lines on a three-line screen: the first ones are in the scrollback.
        assert!(t.term().grid().history_size() > 0);
        let all = t.find("nginx", false, false).unwrap();
        assert_eq!(all.len(), 3);
        assert!(all[0].start().line.0 < 0);
        assert_eq!(t.find("nginx", true, false).unwrap().len(), 2);
        // Literal by default: the dot is a dot.
        assert_eq!(t.find("x.s", false, false).unwrap().len(), 1);
        assert_eq!(t.find("x.s", false, true).unwrap().len(), 2); // also "x s" in "nginx start"
        assert_eq!(t.find("n.inx", false, false).unwrap().len(), 0);
        assert_eq!(t.find("n.inx", false, true).unwrap().len(), 3);
        assert!(t.find("(", false, true).is_err());
        t.reveal_line(all[0].start().line);
        assert!(t.display_offset() > 0);
    }

    #[test]
    fn resize_reflows() {
        let mut t = Terminal::new(GridSize { cols: 10, rows: 3 });
        t.resize(GridSize { cols: 20, rows: 5 }, (8, 16));
        assert_eq!(t.size(), GridSize { cols: 20, rows: 5 });
    }
}
