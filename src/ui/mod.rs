pub mod auth;
pub mod editor;
pub mod files;
pub mod forwards;
pub mod hosts;
pub mod input;
pub mod keychain;
pub mod known_hosts;
pub mod quick;
pub mod session;
pub mod sftp_page;
pub mod snippets;
pub mod unlock;
pub mod workspace;

use gpui::{
    AnyElement, BoxShadow, Div, ElementId, FontWeight, Hsla, SharedString, Stateful, Svg, div,
    point, prelude::*, px, svg,
};

use crate::assets::Icon;
use crate::theme::{MONO_FONT, Palette};

pub fn icon(icon: Icon) -> Svg {
    svg()
        .path(icon.path())
        .size(px(16.))
        .flex_none()
        .text_color(Palette::text_muted())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Primary,
    Secondary,
    /// Red text, for a destructive action next to others.
    Danger,
    /// Filled red, for when the destructive action is the main one on a screen.
    DangerFilled,
}

/// A 30 px button. Primary is the one filled blue action of a screen.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .h(px(30.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded(px(7.))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer();
    let base = match tone {
        Tone::Primary => base
            .bg(Palette::accent_fill())
            .text_color(Palette::accent_text())
            .hover(|s| s.bg(Palette::accent_hover())),
        Tone::Secondary => base
            .bg(Palette::field())
            .border_1()
            .border_color(Palette::border())
            .text_color(Palette::text())
            .hover(|s| s.border_color(Palette::border_strong()))
            .shadow(vec![soft_shadow(0.08)]),
        Tone::Danger => base
            .text_color(Palette::danger())
            .hover(|s| s.bg(Palette::danger_soft())),
        Tone::DangerFilled => {
            let mut pressed = Palette::danger();
            pressed.l = (pressed.l - 0.06).max(0.);
            base.bg(Palette::danger())
                .text_color(gpui::white())
                .hover(move |s| s.bg(pressed))
        }
    };
    base.child(label.into())
}

/// The icon to put in a button before its label. Coloured to match the button.
pub fn button_icon(glyph: Icon, tone: Tone) -> Svg {
    icon(glyph).size(px(14.)).text_color(match tone {
        Tone::Primary => Palette::accent_text(),
        Tone::Secondary => Palette::text(),
        Tone::Danger => Palette::danger(),
        Tone::DangerFilled => gpui::white(),
    })
}

fn soft_shadow(opacity: f32) -> BoxShadow {
    let mut color = gpui::black();
    color.a = opacity;
    BoxShadow {
        color,
        offset: point(px(0.), px(1.)),
        blur_radius: px(2.),
        spread_radius: px(0.),
    }
}

pub fn icon_button(id: impl Into<ElementId>, glyph: Icon) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(28.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(Palette::surface_hover()))
        .child(icon(glyph).size(px(15.)))
}

/// The two-column grid of a dialog form: labels on the left, controls on the right.
pub fn form() -> Div {
    div().flex().flex_col().gap(px(10.))
}

/// One line of a dialog form.
pub fn form_row(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .w(px(104.))
                .flex_none()
                .flex()
                .justify_end()
                .text_size(px(13.))
                .text_color(Palette::text_muted())
                .child(label.into()),
        )
        .child(div().flex_1().min_w_0().flex().items_center().gap(px(8.)).child(control))
}

/// A line under a form control that explains it, lined up with the controls.
pub fn form_note(content: impl IntoElement) -> Div {
    div().pl(px(116.)).child(content)
}

/// A full-width rule between groups of form rows.
pub fn form_divider() -> Div {
    div().my(px(4.)).h(px(1.)).bg(Palette::border())
}

/// A short label inside a form row, such as "Port" next to the address.
pub fn inline_label(text: &'static str) -> Div {
    div()
        .flex_none()
        .text_size(px(13.))
        .text_color(Palette::text_muted())
        .child(text)
}

pub fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(Palette::text_muted())
        .child(text.into())
}

pub fn error_text(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.5))
        .line_height(px(18.))
        .text_color(Palette::danger())
        .child(text.into())
}

pub fn success_text(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.5))
        .line_height(px(18.))
        .text_color(Palette::success())
        .child(text.into())
}

/// A modal layer over the whole window: dims everything and holds a dialog near the top.
pub fn modal(id: impl Into<ElementId>, window: &gpui::Window, content: impl IntoElement) -> impl IntoElement {
    let size = window.viewport_size();
    gpui::deferred(
        gpui::anchored().position(point(px(0.), px(0.))).child(
            div()
                .id(id)
                .occlude()
                .w(size.width)
                .h(size.height)
                .flex()
                .flex_col()
                .items_center()
                .pt(px(88.))
                .px(px(16.))
                .bg(Palette::overlay())
                .font_family(crate::theme::UI_FONT)
                .text_size(px(13.))
                .text_color(Palette::text())
                .child(content),
        ),
    )
    .with_priority(1)
}

/// The box of a dialog.
pub fn dialog(width: f32) -> Div {
    let mut ring = Palette::border();
    ring.a = (ring.a * 1.2).min(1.);
    let mut drop = gpui::black();
    drop.a = if crate::theme::is_light() { 0.18 } else { 0.5 };
    div()
        .w(px(width))
        .max_w_full()
        .flex()
        .flex_col()
        .rounded(px(14.))
        .bg(Palette::app())
        .border_1()
        .border_color(ring)
        .overflow_hidden()
        .shadow(vec![BoxShadow {
            color: drop,
            offset: point(px(0.), px(24.)),
            blur_radius: px(60.),
            spread_radius: px(0.),
        }])
}

/// The top of a dialog: an icon tile, the title and a line saying what it is for.
pub fn dialog_header(glyph: Icon, tone: Hsla, heading: impl Into<SharedString>, sub: Option<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(22.))
        .pt(px(18.))
        .pb(px(6.))
        .child(badge(glyph, tone))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(1.))
                .min_w_0()
                .child(title(heading))
                .when_some(sub, |d, sub| {
                    d.child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .text_color(Palette::text_muted())
                            .child(sub),
                    )
                }),
        )
}

/// A dialog that leads with its icon above the title, for questions and warnings.
pub fn dialog_intro(glyph: Icon, tone: Hsla, heading: impl Into<SharedString>, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .px(px(22.))
        .pt(px(22.))
        .pb(px(4.))
        .child(badge(glyph, tone).size(px(40.)))
        .child(title(heading))
        .child(body(text))
}

pub fn dialog_body() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .px(px(22.))
        .pt(px(14.))
        .pb(px(18.))
}

pub fn dialog_footer() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(22.))
        .py(px(12.))
        .border_t_1()
        .border_color(Palette::border())
        .bg(Palette::sidebar())
}

pub fn title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(Palette::text())
        .child(text.into())
}

pub fn body(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(Palette::text_muted())
        .child(text.into())
}

pub fn mono_box(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(12.))
        .py(px(10.))
        .rounded(px(8.))
        .bg(Palette::sidebar())
        .border_1()
        .border_color(Palette::border())
        .font_family(MONO_FONT)
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(Palette::text())
        .child(text.into())
}

/// A bordered box with a small label over a monospaced value, such as a fingerprint.
pub fn value_box(label: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(13.))
        .py(px(11.))
        .rounded(px(10.))
        .border_1()
        .border_color(Palette::border())
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(Palette::text_muted())
                .child(label.into()),
        )
        .child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(12.5))
                .line_height(px(18.))
                .text_color(Palette::text())
                .child(value.into()),
        )
}

/// A square icon tile on a soft tint of its colour.
pub fn badge(glyph: Icon, color: Hsla) -> Div {
    let mut soft = color;
    soft.a = if crate::theme::is_light() { 0.11 } else { 0.16 };
    div()
        .size(px(36.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(9.))
        .bg(soft)
        .child(icon(glyph).size(px(18.)).text_color(color))
}

/// A selectable row in an inline list, with a check mark when chosen.
pub fn choice_row(
    id: impl Into<ElementId>,
    leading: Icon,
    label: impl Into<SharedString>,
    detail: Option<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .min_h(px(34.))
        .px(px(9.))
        .py(px(5.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(6.))
        .cursor_pointer()
        .map(|d| {
            if selected {
                d.bg(Palette::row_selected())
            } else {
                d.hover(|s| s.bg(Palette::surface_hover()))
            }
        })
        .child(icon(leading).size(px(15.)).text_color(if selected {
            Palette::accent()
        } else {
            Palette::text_muted()
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(Palette::text())
                        .truncate()
                        .child(label.into()),
                )
                .when_some(detail, |d, detail| {
                    d.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(Palette::text_muted())
                            .truncate()
                            .child(detail),
                    )
                }),
        )
        .when(selected, |d| {
            d.child(icon(Icon::Check).size(px(14.)).text_color(Palette::accent()))
        })
}

/// A bordered box that groups choice rows.
pub fn choice_list() -> Div {
    div()
        .p(px(3.))
        .flex()
        .flex_col()
        .gap(px(1.))
        .rounded(px(8.))
        .bg(Palette::field())
        .border_1()
        .border_color(Palette::border())
}

/// The 52 px bar at the top of a page: its title, a count or summary, and its actions.
pub fn page_header(title_text: impl Into<SharedString>, detail: Option<String>) -> Div {
    div()
        .h(px(52.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .pl(px(28.))
        .pr(px(20.))
        .border_b_1()
        .border_color(Palette::border())
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(10.))
                .min_w_0()
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(Palette::text())
                        .whitespace_nowrap()
                        .child(title_text.into()),
                )
                .when_some(detail, |d, detail| {
                    d.child(
                        div()
                            .text_size(px(13.))
                            .text_color(Palette::text_muted())
                            .truncate()
                            .child(detail),
                    )
                }),
        )
        .child(div().flex_1())
}

/// The heading of a collapsible group: a chevron, the name and a count.
pub fn group_heading(id: impl Into<ElementId>, name: impl Into<SharedString>, count: usize, collapsed: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .child(
            icon(if collapsed { Icon::ChevronRight } else { Icon::ChevronDown })
                .size(px(14.))
                .text_color(Palette::text_muted()),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(Palette::text())
                .child(name.into()),
        )
        .child(
            div()
                .text_size(px(13.))
                .text_color(Palette::text_muted())
                .child(count.to_string()),
        )
}

pub fn section_label(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(Palette::text_muted())
        .child(text.into())
}

/// A table: give each column a width as a fraction of the row.
pub struct Table {
    pub widths: &'static [f32],
}

impl Table {
    fn cell(&self, index: usize) -> Div {
        let width = self.widths.get(index).copied().unwrap_or(0.2);
        div()
            .w(gpui::relative(width))
            .flex_none()
            .min_w_0()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .overflow_hidden()
            .whitespace_nowrap()
    }

    pub fn header(&self, labels: &[&'static str]) -> Div {
        div()
            .h(px(32.))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(Palette::border())
            .text_size(px(12.5))
            .text_color(Palette::text_muted())
            .children(
                labels
                    .iter()
                    .enumerate()
                    .map(|(i, label)| self.cell(i).child(*label)),
            )
    }

    /// A 40 px row. Cells go in the order of the columns.
    pub fn row(&self, id: impl Into<ElementId>, cells: Vec<AnyElement>, selected: bool) -> Stateful<Div> {
        div()
            .id(id)
            .h(px(40.))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(Palette::border())
            .text_size(px(13.))
            .text_color(Palette::text_muted())
            .map(|d| {
                if selected {
                    d.bg(Palette::row_selected())
                } else {
                    d.hover(|s| s.bg(Palette::surface_hover()))
                }
            })
            .children(
                cells
                    .into_iter()
                    .enumerate()
                    .map(|(i, cell)| self.cell(i).child(cell)),
            )
    }
}

/// A row's main label: medium weight, full text colour.
pub fn strong(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_color(Palette::text())
        .font_weight(FontWeight::MEDIUM)
        .child(text.into())
}

pub fn mono(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .truncate()
        .font_family(MONO_FONT)
        .text_size(px(12.5))
        .child(text.into())
}

/// A small grey tag, such as a group name.
pub fn chip(text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(6.))
        .bg(Palette::control())
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(Palette::text_secondary())
        .whitespace_nowrap()
        .child(text.into())
}

/// A connection dot: filled green when live, an empty ring when not.
pub fn status_dot(on: bool) -> Div {
    div()
        .size(px(8.))
        .flex_none()
        .rounded_full()
        .map(|d| {
            if on {
                d.bg(Palette::success())
            } else {
                d.border(px(1.5)).border_color(Palette::dot_off())
            }
        })
}

/// A checkbox with its label.
pub fn checkbox(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .text_size(px(13.))
        .text_color(Palette::text())
        .child(
            div()
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .map(|d| {
                    if on {
                        d.bg(Palette::accent_fill())
                    } else {
                        d.bg(Palette::field()).border_1().border_color(Palette::border_strong())
                    }
                })
                .when(on, |d| {
                    d.child(icon(Icon::Check).size(px(12.)).text_color(Palette::accent_text()))
                }),
        )
        .child(label.into())
}

/// The track of a segmented control. Fill it with [`segment`]s.
pub fn segmented() -> Div {
    div()
        .flex()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(8.))
        .bg(Palette::control())
}

pub fn segment(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .h(px(26.))
        .px(px(10.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded(px(6.))
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .map(|d| {
            if active {
                d.bg(Palette::thumb())
                    .text_color(Palette::text())
                    .shadow(vec![soft_shadow(0.14)])
            } else {
                d.text_color(Palette::text_secondary())
                    .hover(|s| s.text_color(Palette::text()))
            }
        })
        .child(label.into())
}

/// A square segment holding only an icon, centred.
pub fn icon_segment(id: impl Into<ElementId>, glyph: Icon, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .size(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .map(|d| {
            if active {
                d.bg(Palette::thumb()).shadow(vec![soft_shadow(0.14)])
            } else {
                d.hover(|s| s.bg(Palette::surface_hover()))
            }
        })
        .child(icon(glyph).size(px(15.)).text_color(if active {
            Palette::text()
        } else {
            Palette::text_muted()
        }))
}

/// A pop-up menu box.
pub fn menu(id: impl Into<ElementId>) -> Stateful<Div> {
    let mut drop = gpui::black();
    drop.a = if crate::theme::is_light() { 0.16 } else { 0.45 };
    div()
        .id(id)
        .occlude()
        .min_w(px(220.))
        .p(px(5.))
        .flex()
        .flex_col()
        .rounded(px(10.))
        .bg(Palette::popover())
        .border_1()
        .border_color(Palette::border_strong())
        .shadow(vec![BoxShadow {
            color: drop,
            offset: point(px(0.), px(10.)),
            blur_radius: px(30.),
            spread_radius: px(0.),
        }])
}

/// A menu line. Turns blue under the pointer, like a native menu.
pub fn menu_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    danger: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(16.))
        .rounded(px(6.))
        .text_size(px(13.))
        .text_color(if danger { Palette::danger() } else { Palette::text() })
        .cursor_pointer()
        .hover(|s| s.bg(Palette::accent_fill()).text_color(Palette::accent_text()))
        .child(div().flex_1().whitespace_nowrap().child(label.into()))
        .when_some(shortcut, |d, keys| {
            d.child(
                div()
                    .text_size(px(12.))
                    .text_color(Palette::text_muted())
                    .child(keys),
            )
        })
}

pub fn menu_separator() -> Div {
    div().mx(px(10.)).my(px(5.)).h(px(1.)).bg(Palette::border())
}

pub fn menu_heading(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(10.))
        .pt(px(4.))
        .pb(px(4.))
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(Palette::text_muted())
        .truncate()
        .child(text.into())
}

/// A highlighted strip that calls out something to act on, with an optional button.
pub fn callout(glyph: Icon, color: Hsla, strong_text: impl Into<SharedString>, rest: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(14.))
        .min_h(px(50.))
        .py(px(8.))
        .rounded(px(10.))
        .bg(Palette::sidebar())
        .child(icon(glyph).size(px(16.)).text_color(color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(13.))
                .line_height(px(18.))
                .text_color(Palette::text_muted())
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_x(px(5.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(Palette::text())
                                .child(strong_text.into()),
                        )
                        .child(rest.into()),
                ),
        )
}

/// A centred message for a page with nothing on it yet.
pub fn empty_state(heading: impl Into<SharedString>, text: impl Into<SharedString>) -> Div {
    div()
        .pt(px(64.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(Palette::text())
                .child(heading.into()),
        )
        .child(
            div()
                .max_w(px(420.))
                .text_center()
                .text_size(px(13.))
                .line_height(px(19.))
                .text_color(Palette::text_muted())
                .child(text.into()),
        )
}

/// "4 Mar 2026" from Unix seconds.
pub fn format_date(unix: u64) -> String {
    if unix == 0 {
        return "Unknown".into();
    }
    let (year, month, day) = civil(unix);
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!("{day} {} {year}", MONTHS[(month - 1) as usize])
}

/// How long ago something happened, in the style of "2 hours ago" or "4 Mar".
pub fn format_ago(unix: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let age = now.saturating_sub(unix);
    match age {
        0..60 => "Just now".into(),
        60..3600 => {
            let m = age / 60;
            format!("{m} minute{} ago", if m == 1 { "" } else { "s" })
        }
        3600..86_400 => {
            let h = age / 3600;
            format!("{h} hour{} ago", if h == 1 { "" } else { "s" })
        }
        86_400..172_800 => "Yesterday".into(),
        _ => {
            let (year, month, day) = civil(unix);
            let (this_year, _, _) = civil(now);
            const MONTHS: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            let month = MONTHS[(month - 1) as usize];
            if year == this_year {
                format!("{day} {month}")
            } else {
                format!("{day} {month} {year}")
            }
        }
    }
}

/// The local date and time of Unix seconds.
pub fn local_time(unix: u64) -> Option<libc::tm> {
    let t = unix as libc::time_t;
    // SAFETY: localtime_r only reads `t` and writes into the struct we pass.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        (!libc::localtime_r(&t, &mut tm).is_null()).then_some(tm)
    }
}

/// A file date in the style of "Today 09:12", "Yesterday" or "3 Dec".
pub fn short_date(unix: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (Some(then), Some(today)) = (local_time(unix), local_time(now)) else {
        return format_date(unix);
    };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let same_year = then.tm_year == today.tm_year;
    if same_year && then.tm_yday == today.tm_yday {
        format!("Today {:02}:{:02}", then.tm_hour, then.tm_min)
    } else if same_year && then.tm_yday + 1 == today.tm_yday {
        "Yesterday".into()
    } else if same_year {
        format!("{} {}", then.tm_mday, MONTHS[then.tm_mon as usize % 12])
    } else {
        format!("{} {} {}", then.tm_mday, MONTHS[then.tm_mon as usize % 12], then.tm_year + 1900)
    }
}

/// A file date with its time, in the style of "today at 09:35", "yesterday at 02:00"
/// or "3 Dec at 14:02". Lowercase, so it reads well after "Modified".
pub fn long_date(unix: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (Some(then), Some(today)) = (local_time(unix), local_time(now)) else {
        return format_date(unix);
    };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let time = format!("{:02}:{:02}", then.tm_hour, then.tm_min);
    let same_year = then.tm_year == today.tm_year;
    if same_year && then.tm_yday == today.tm_yday {
        format!("today at {time}")
    } else if same_year && then.tm_yday + 1 == today.tm_yday {
        format!("yesterday at {time}")
    } else if same_year {
        format!("{} {} at {time}", then.tm_mday, MONTHS[then.tm_mon as usize % 12])
    } else {
        format!("{} {} {}", then.tm_mday, MONTHS[then.tm_mon as usize % 12], then.tm_year + 1900)
    }
}

/// "8 s left", "3 min left" or "1 h 5 min left".
pub fn time_left(seconds: f64) -> String {
    let s = seconds.max(1.).round() as u64;
    if s < 60 {
        format!("{s} s left")
    } else if s < 3600 {
        format!("{} min left", s.div_ceil(60))
    } else {
        format!("{} h {} min left", s / 3600, (s % 3600) / 60)
    }
}

/// Capitalises the first letter, for dates that start a sentence.
pub fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Year, month and day from Unix seconds (Howard Hinnant's algorithm).
fn civil(unix: u64) -> (i64, i64, i64) {
    let days = (unix / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value < 10. {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_read_naturally() {
        assert_eq!(format_date(0), "Unknown");
        assert_eq!(format_date(1_709_510_400), "4 Mar 2024");
        assert_eq!(format_date(951_782_400), "29 Feb 2000");
    }
}

/// A turning loader icon.
pub fn spinner(id: impl Into<ElementId>, size: f32, color: Hsla) -> impl IntoElement {
    use gpui::{Animation, AnimationExt, Transformation, percentage};
    icon(Icon::Loader)
        .size(px(size))
        .text_color(color)
        .with_animation(
            id,
            Animation::new(std::time::Duration::from_millis(900)).repeat(),
            |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
        )
}
