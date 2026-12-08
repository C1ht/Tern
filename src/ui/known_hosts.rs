use gpui::{Context, FontWeight, SharedString, Window, div, prelude::*, px};

use super::{error_text, icon_button};
use crate::assets::Icon;
use crate::known_hosts::{self, Entry};
use crate::theme::{MONO_FONT, Palette};

pub struct KnownHostsPage {
    entries: Vec<Entry>,
    error: Option<String>,
}

impl KnownHostsPage {
    pub fn new() -> Self {
        Self {
            entries: known_hosts::entries(),
            error: None,
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.entries = known_hosts::entries();
        cx.notify();
    }

    fn forget(&mut self, line: usize, cx: &mut Context<Self>) {
        self.error = known_hosts::forget(line)
            .err()
            .map(|e| format!("Could not update known hosts: {e:#}"));
        self.reload(cx);
    }
}

impl Render for KnownHostsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let path = known_hosts::app_file()
            .map(|p| p.display().to_string())
            .unwrap_or_default();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(Palette::app())
            .child(
                div()
                    .px(px(28.))
                    .pt(px(24.))
                    .pb(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Palette::text())
                            .child("Known hosts"),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(Palette::text_muted())
                            .child(format!(
                                "Server keys you have trusted. Remove one if a server was legitimately reinstalled. Entries in ~/.ssh/known_hosts are also honoured but never modified. Stored in {path}."
                            )),
                    ),
            )
            .when_some(self.error.clone(), |d, e| d.child(div().px(px(28.)).pb(px(12.)).child(error_text(e))))
            .child(
                div()
                    .id("known-hosts")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(28.))
                    .pb(px(28.))
                    .when(self.entries.is_empty(), |d| {
                        d.child(
                            div()
                                .pt(px(12.))
                                .text_size(px(13.))
                                .text_color(Palette::text_faint())
                                .child("No keys trusted yet. You will be asked the first time you connect to a server."),
                        )
                    })
                    .when(!self.entries.is_empty(), |d| {
                        d.child(
                            div()
                                .rounded(px(8.))
                                .border_1()
                                .border_color(Palette::border())
                                .overflow_hidden()
                                .children(self.entries.iter().enumerate().map(|(i, entry)| {
                                    let line = entry.line;
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(16.))
                                        .px(px(14.))
                                        .py(px(10.))
                                        .when(i > 0, |d| d.border_t_1().border_color(Palette::border()))
                                        .bg(Palette::surface())
                                        .child(
                                            div()
                                                .w(px(220.))
                                                .flex_none()
                                                .text_size(px(13.))
                                                .text_color(Palette::text())
                                                .truncate()
                                                .child(entry.hosts.clone()),
                                        )
                                        .child(
                                            div()
                                                .w(px(110.))
                                                .flex_none()
                                                .text_size(px(12.))
                                                .text_color(Palette::text_faint())
                                                .child(entry.algorithm.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(MONO_FONT)
                                                .text_size(px(12.))
                                                .text_color(Palette::text_muted())
                                                .child(entry.fingerprint.clone()),
                                        )
                                        .child(
                                            icon_button(SharedString::from(format!("forget-{line}")), Icon::Trash)
                                                .on_click(cx.listener(move |this, _, _, cx| this.forget(line, cx))),
                                        )
                                })),
                        )
                    }),
            )
    }
}
