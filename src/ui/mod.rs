pub mod auth;
pub mod files;
pub mod hosts;
pub mod identities;
pub mod input;
pub mod keychain;
pub mod known_hosts;
pub mod session;
pub mod unlock;
pub mod workspace;

use gpui::{
    Div, ElementId, FontWeight, Hsla, SharedString, Stateful, Svg, div, prelude::*, px, svg,
};

use crate::assets::Icon;
use crate::theme::Palette;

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
    Ghost,
    Danger,
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
) -> Stateful<Div> {
    let (bg, hover, fg, border): (Hsla, Hsla, Hsla, Hsla) = match tone {
        Tone::Primary => (
            Palette::accent(),
            Palette::accent_hover(),
            Palette::accent_text(),
            Palette::accent(),
        ),
        Tone::Secondary => (
            Palette::surface(),
            Palette::surface_hover(),
            Palette::text(),
            Palette::border_strong(),
        ),
        Tone::Ghost => (
            gpui::transparent_black(),
            Palette::surface_hover(),
            Palette::text_muted(),
            gpui::transparent_black(),
        ),
        Tone::Danger => (
            gpui::transparent_black(),
            Palette::danger_soft(),
            Palette::danger(),
            gpui::transparent_black(),
        ),
    };
    div()
        .id(id)
        .h(px(32.))
        .px(px(14.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(label.into())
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
        .child(icon(glyph))
}

pub fn field(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(Palette::text_muted())
                .child(label),
        )
        .child(control)
}

pub fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(Palette::text_faint())
        .child(text.into())
}

pub fn error_text(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.5))
        .line_height(px(18.))
        .text_color(Palette::danger())
        .child(text.into())
}

/// A centred card used for dialogs that sit over the terminal or the empty window.
pub fn card(width: f32) -> Div {
    div()
        .w(px(width))
        .flex()
        .flex_col()
        .gap(px(16.))
        .p(px(24.))
        .rounded(px(10.))
        .bg(Palette::surface())
        .border_1()
        .border_color(Palette::border())
        .shadow_lg()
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
        .rounded(px(6.))
        .bg(Palette::field())
        .border_1()
        .border_color(Palette::border())
        .font_family(crate::theme::MONO_FONT)
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(Palette::text())
        .child(text.into())
}

pub fn badge(glyph: Icon, color: Hsla) -> Div {
    let mut soft = color;
    soft.a = 0.14;
    div()
        .size(px(36.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(8.))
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
        .px(px(10.))
        .py(px(6.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(6.))
        .border_1()
        .cursor_pointer()
        .map(|d| {
            if selected {
                d.bg(Palette::surface_hover())
                    .border_color(Palette::border_strong())
            } else {
                d.border_color(gpui::transparent_black())
                    .hover(|s| s.bg(Palette::surface()))
            }
        })
        .child(icon(leading).size(px(15.)).text_color(if selected {
            Palette::accent()
        } else {
            Palette::text_faint()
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
                            .text_color(Palette::text_faint())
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
        .rounded(px(7.))
        .bg(Palette::field())
        .border_1()
        .border_color(Palette::border())
}

/// The heading of a page, with an optional count and right-hand controls.
pub fn page_header(title_text: &'static str, count: Option<usize>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(28.))
        .pt(px(24.))
        .pb(px(18.))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(Palette::text())
                        .child(title_text),
                )
                .when_some(count.filter(|c| *c > 0), |d, c| {
                    d.child(
                        div()
                            .text_size(px(13.))
                            .text_color(Palette::text_faint())
                            .child(c.to_string()),
                    )
                }),
        )
        .child(div().flex_1())
}

/// The right-hand editing panel used by the hosts, keychain and identity pages.
pub fn side_panel(id: &'static str, heading: impl Into<SharedString>) -> (Stateful<Div>, Div) {
    let panel = div()
        .id(id)
        .occlude()
        .w(px(380.))
        .h_full()
        .flex()
        .flex_col()
        .flex_none()
        .bg(Palette::sidebar())
        .border_l_1()
        .border_color(Palette::border());
    let header = div()
        .h(px(56.))
        .px(px(20.))
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(Palette::border())
        .child(title(heading));
    (panel, header)
}

pub fn section_label(text: &'static str) -> Div {
    div()
        .pt(px(4.))
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(Palette::text_faint())
        .child(text)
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
