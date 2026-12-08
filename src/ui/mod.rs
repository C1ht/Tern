pub mod hosts;
pub mod input;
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
