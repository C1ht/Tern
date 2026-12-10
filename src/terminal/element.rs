//! Paints the terminal grid. Every glyph run is anchored at `column * cell_width`, so
//! fallback glyphs with odd advances can never push the rest of a row out of alignment.

use alacritty_terminal::index::Point as GridPoint;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{
    App, Bounds, Element, ElementId, Entity, Font, FontFeatures, FontStyle, FontWeight,
    GlobalElementId, Hsla, InspectorElementId, IntoElement, LayoutId, Pixels, Rgba, ShapedLine,
    SharedString, StrikethroughStyle, Style, TextRun, UnderlineStyle, Window, fill, outline, point,
    px, relative, size,
};

use super::view::{CellLayout, PADDING, TerminalView};
use super::{GridSize, dim};
use crate::theme::{MONO_FONT, Palette};

pub struct TerminalElement {
    view: Entity<TerminalView>,
}

impl TerminalElement {
    pub fn new(view: Entity<TerminalView>) -> Self {
        Self { view }
    }
}

impl IntoElement for TerminalElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

#[derive(Clone, Copy, PartialEq)]
struct RunStyle {
    color: Hsla,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

struct PendingRun {
    row: usize,
    col: usize,
    text: String,
    style: RunStyle,
}

pub struct Frame {
    layout: CellLayout,
    rects: Vec<(Bounds<Pixels>, Hsla)>,
    lines: Vec<(gpui::Point<Pixels>, ShapedLine)>,
    cursor: Option<(Bounds<Pixels>, Hsla, bool)>,
}

fn font(bold: bool, italic: bool) -> Font {
    Font {
        family: SharedString::new_static(MONO_FONT),
        features: FontFeatures::disable_ligatures(),
        fallbacks: None,
        weight: if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Frame;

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
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Frame {
        let font_size = self.view.read(cx).font_size;
        let text_system = window.text_system().clone();
        let regular = font(false, false);
        let font_id = text_system.resolve_font(&regular);
        let cell_width = text_system
            .advance(font_id, font_size, 'm')
            .map(|s| s.width)
            .unwrap_or(font_size * 0.6);
        let line_height = (font_size * 1.35).round();

        let usable_w = (bounds.size.width - PADDING * 2.).max(px(0.));
        let usable_h = (bounds.size.height - PADDING * 2.).max(px(0.));
        let grid = GridSize {
            cols: ((usable_w / cell_width).floor() as usize).max(2),
            rows: ((usable_h / line_height).floor() as usize).max(1),
        };
        let focused = self.view.read(cx).focus.is_focused(window);
        self.view.update(cx, |view, _| {
            view.apply_size(grid, (cell_width, line_height))
        });

        let origin = bounds.origin + point(PADDING, PADDING);
        let layout = CellLayout {
            origin,
            cell_width,
            line_height,
        };
        let cell_bounds = |col: usize, row: usize, width: usize| {
            Bounds::new(
                point(
                    origin.x + cell_width * col as f32,
                    origin.y + line_height * row as f32,
                ),
                size(cell_width * width as f32, line_height),
            )
        };

        let view = self.view.read(cx);
        let terminal = &view.terminal;
        let default_bg: Rgba = terminal.background();
        let cursor_color: Hsla = terminal.cursor_color().into();
        let content = terminal.term().renderable_content();
        let offset = content.display_offset as i32;
        let selection = content.selection;
        // Search matches on screen, and the picked one.
        let (found, picked): (Vec<super::search::Match>, Option<super::search::Match>) = match &view.search {
            Some(search) => {
                let top = -offset;
                let bottom = top + grid.rows as i32 - 1;
                let visible = |m: &super::search::Match| m.end().line.0 >= top && m.start().line.0 <= bottom;
                (
                    search.matches.iter().filter(|m| visible(m)).cloned().collect(),
                    search.current().map(|i| search.matches[i].clone()).filter(|m| visible(m)),
                )
            }
            None => (Vec::new(), None),
        };
        let cursor = content.cursor;
        let cursor_row = cursor.point.line.0 + offset;
        let show_cursor = cursor.shape != CursorShape::Hidden
            && cursor_row >= 0
            && (cursor_row as usize) < grid.rows;
        let block_cursor = show_cursor && focused && cursor.shape == CursorShape::Block;

        let mut rects: Vec<(Bounds<Pixels>, Hsla)> = Vec::new();
        let mut runs: Vec<PendingRun> = Vec::new();
        let mut current: Option<PendingRun> = None;
        let mut bg_span: Option<(usize, usize, usize, Hsla)> = None;

        let flush_bg = |span: &mut Option<(usize, usize, usize, Hsla)>,
                        rects: &mut Vec<(Bounds<Pixels>, Hsla)>| {
            if let Some((row, col, width, color)) = span.take() {
                rects.push((cell_bounds(col, row, width), color));
            }
        };

        for indexed in content.display_iter {
            let cell = indexed.cell;
            let row = indexed.point.line.0 + offset;
            if row < 0 || row as usize >= grid.rows {
                continue;
            }
            let row = row as usize;
            let col = indexed.point.column.0;
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let width = if cell.flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };

            let mut fg = terminal.resolve(cell.fg);
            let mut bg = terminal.resolve(cell.bg);
            if cell.flags.contains(Flags::DIM) {
                fg = dim(fg);
            }
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            let selected = selection.is_some_and(|s| s.contains(indexed.point));
            let at_cursor = block_cursor
                && indexed.point == GridPoint::new(cursor.point.line, cursor.point.column);
            if at_cursor {
                fg = default_bg;
            }

            let in_current = picked.as_ref().is_some_and(|m| m.contains(&indexed.point));
            let in_found = !in_current && found.iter().any(|m| m.contains(&indexed.point));
            if in_current {
                fg = gpui::rgb(0x1b1b1d);
            }
            let bg_color: Option<Hsla> = if in_current {
                Some(gpui::rgb(0xffb340).into())
            } else if selected {
                Some(Palette::selection())
            } else if in_found {
                let mut amber: Hsla = gpui::rgb(0xffb340).into();
                amber.a = 0.32;
                Some(amber)
            } else if bg != default_bg {
                Some(bg.into())
            } else {
                None
            };
            match (&mut bg_span, bg_color) {
                (Some((r, c, w, color)), Some(new))
                    if *r == row && *c + *w == col && *color == new =>
                {
                    *w += width;
                }
                (span, Some(new)) => {
                    flush_bg(span, &mut rects);
                    *span = Some((row, col, width, new));
                }
                (span, None) => flush_bg(span, &mut rects),
            }

            let ch = cell.c;
            let style = RunStyle {
                color: fg.into(),
                bold: cell.flags.contains(Flags::BOLD),
                italic: cell.flags.contains(Flags::ITALIC),
                underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
                strike: cell.flags.contains(Flags::STRIKEOUT),
            };
            let simple = ch.is_ascii() && width == 1 && cell.zerowidth().is_none();
            let blank =
                (ch == ' ' || ch == '\t' || ch == '\0') && !style.underline && !style.strike;

            let continues = current.as_ref().is_some_and(|run| {
                run.row == row && run.style == style && run.col + run.text.len() == col
            });
            if simple && !blank && continues {
                current.as_mut().unwrap().text.push(ch);
                continue;
            }
            if simple && blank && continues {
                current.as_mut().unwrap().text.push(' ');
                continue;
            }
            if let Some(run) = current.take() {
                runs.push(run);
            }
            if blank {
                continue;
            }
            let mut text = String::from(ch);
            if let Some(extra) = cell.zerowidth() {
                text.extend(extra);
            }
            let run = PendingRun {
                row,
                col,
                text,
                style,
            };
            if simple {
                current = Some(run);
            } else {
                runs.push(run);
            }
        }
        if let Some(run) = current.take() {
            runs.push(run);
        }
        flush_bg(&mut bg_span, &mut rects);

        let cursor = show_cursor.then(|| {
            let col = cursor.point.column.0;
            let wide = terminal.term().grid()[cursor.point]
                .flags
                .contains(Flags::WIDE_CHAR);
            let full = cell_bounds(col, cursor_row as usize, if wide { 2 } else { 1 });
            match (focused, cursor.shape) {
                (true, CursorShape::Beam) => (
                    Bounds::new(full.origin, size(px(2.), full.size.height)),
                    cursor_color,
                    true,
                ),
                (true, CursorShape::Underline) => (
                    Bounds::new(
                        point(full.origin.x, full.bottom() - px(2.)),
                        size(full.size.width, px(2.)),
                    ),
                    cursor_color,
                    true,
                ),
                (true, CursorShape::Block) => (full, cursor_color, true),
                _ => (full, cursor_color, false),
            }
        });

        let lines = runs
            .into_iter()
            .map(|run| {
                let text = run.text.trim_end().to_string();
                let len = text.len();
                let shaped = text_system.shape_line(
                    text.into(),
                    font_size,
                    &[TextRun {
                        len,
                        font: font(run.style.bold, run.style.italic),
                        color: run.style.color,
                        background_color: None,
                        underline: run.style.underline.then(|| UnderlineStyle {
                            color: Some(run.style.color),
                            thickness: px(1.),
                            wavy: false,
                        }),
                        strikethrough: run.style.strike.then(|| StrikethroughStyle {
                            color: Some(run.style.color),
                            thickness: px(1.),
                        }),
                    }],
                    None,
                );
                (cell_bounds(run.col, run.row, 1).origin, shaped)
            })
            .collect();

        Frame {
            layout,
            rects,
            lines,
            cursor,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        frame: &mut Frame,
        window: &mut Window,
        cx: &mut App,
    ) {
        for (bounds, color) in frame.rects.drain(..) {
            window.paint_quad(fill(bounds, color));
        }
        if let Some((bounds, color, solid)) = frame.cursor
            && solid
        {
            window.paint_quad(fill(bounds, color));
        }
        let line_height = frame.layout.line_height;
        for (origin, line) in frame.lines.drain(..) {
            let _ = line.paint(origin, line_height, window, cx);
        }
        if let Some((bounds, color, solid)) = frame.cursor
            && !solid
        {
            window.paint_quad(outline(bounds, color, gpui::BorderStyle::Solid));
        }
        let layout = frame.layout;
        self.view.update(cx, |view, _| view.layout = Some(layout));
    }
}
