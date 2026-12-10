use gpui::{Context, Entity, SharedString, Window, div, prelude::*, px};

use super::hosts::Store;
use super::{Table, Tone, button, empty_state, error_text, hint, icon, mono, page_header};
use crate::assets::Icon;
use crate::known_hosts::{self, Entry};
use crate::theme::Palette;

const TABLE: Table = Table {
    widths: &[0.32, 0.14, 0.3, 0.12, 0.12],
};

pub struct KnownHostsPage {
    entries: Vec<Entry>,
    store: Option<Entity<Store>>,
    /// The line whose removal waits for a second click.
    confirm: Option<usize>,
    error: Option<String>,
}

impl KnownHostsPage {
    pub fn new() -> Self {
        Self {
            entries: known_hosts::entries(),
            store: None,
            confirm: None,
            error: None,
        }
    }

    /// Lets the page name the saved hosts that each key belongs to.
    pub fn set_store(&mut self, store: Option<Entity<Store>>) {
        self.store = store;
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.entries = known_hosts::entries();
        self.confirm = None;
        cx.notify();
    }

    fn forget(&mut self, line: usize, cx: &mut Context<Self>) {
        if self.confirm != Some(line) {
            self.confirm = Some(line);
            cx.notify();
            return;
        }
        self.error = known_hosts::forget(line)
            .err()
            .map(|e| format!("Could not update known hosts: {e:#}"));
        self.reload(cx);
    }

    /// The saved host names whose address matches a known_hosts entry.
    fn names_for(&self, entry: &Entry, cx: &Context<Self>) -> String {
        let Some(store) = &self.store else { return String::new() };
        let patterns: Vec<&str> = entry.hosts.split(',').map(str::trim).collect();
        let names: Vec<String> = store
            .read(cx)
            .vault
            .data
            .hosts
            .iter()
            .filter(|h| {
                let written = if h.port == 22 {
                    h.hostname.clone()
                } else {
                    format!("[{}]:{}", h.hostname, h.port)
                };
                patterns.contains(&written.as_str())
            })
            .map(|h| h.display_name().to_string())
            .collect();
        names.join(", ")
    }
}

impl Render for KnownHostsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let path = known_hosts::app_file()
            .map(|p| p.display().to_string())
            .unwrap_or_default();

        let rows: Vec<_> = self
            .entries
            .iter()
            .map(|entry| {
                let line = entry.line;
                let names = self.names_for(entry, cx);
                let confirming = self.confirm == Some(line);
                let group = SharedString::from(format!("known-{line}"));
                TABLE
                    .row(
                        group.clone(),
                        vec![
                            div()
                                .flex()
                                .items_center()
                                .gap(px(9.))
                                .min_w_0()
                                .child(icon(Icon::Shield).size(px(15.)).text_color(Palette::accent()))
                                .child(mono(entry.hosts.clone()).text_color(Palette::text()))
                                .when(!names.is_empty(), |d| {
                                    d.child(div().min_w_0().truncate().child(names))
                                })
                                .into_any_element(),
                            div().child(entry.algorithm.clone()).into_any_element(),
                            mono(entry.fingerprint.clone()).text_size(px(12.)).into_any_element(),
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_color(Palette::success())
                                .child(icon(Icon::Check).size(px(14.)).text_color(Palette::success()))
                                .child("Trusted")
                                .into_any_element(),
                            div()
                                .flex_1()
                                .flex()
                                .justify_end()
                                .child(
                                    button(
                                        SharedString::from(format!("forget-{line}")),
                                        if confirming { "Remove?" } else { "Remove" },
                                        Tone::Danger,
                                    )
                                    .h(px(26.))
                                    .px(px(8.))
                                    .when(!confirming, |b| {
                                        b.invisible().group_hover(group.clone(), |s| s.visible())
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| this.forget(line, cx))),
                                )
                                .into_any_element(),
                        ],
                        false,
                    )
                    .group(group)
            })
            .collect();
        let count = rows.len();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(Palette::app())
            .child(page_header("Known Hosts", Some(count.to_string())))
            .child(
                div()
                    .id("known-hosts")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(28.))
                    .pt(px(20.))
                    .pb(px(28.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .when_some(self.error.clone(), |d, e| d.child(error_text(e)))
                    .map(|d| {
                        if rows.is_empty() {
                            d.child(empty_state(
                                "No servers trusted yet",
                                "The first time you connect to a server, Tern shows its fingerprint and asks before trusting it.",
                            ))
                        } else {
                            d.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(TABLE.header(&["Host", "Key type", "Fingerprint", "Status", ""]))
                                    .children(rows),
                            )
                        }
                    })
                    .child(hint(format!(
                        "Remove a key only if you know the server was reinstalled. Keys in ~/.ssh/known_hosts are honoured too, but never changed. Stored in {path}."
                    ))),
            )
    }
}
