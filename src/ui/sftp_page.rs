//! The SFTP page: pick a host, then browse its files without a terminal.

use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, SharedString, Subscription,
    Window, div, prelude::*, px,
};

use super::hosts::{HostsPage, Store};
use super::input::{InputEvent, TextInput};
use super::session::SessionView;
use super::{chip, empty_state, format_ago, icon, mono, page_header};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::vault::Host;

pub enum SftpPageEvent {
    /// Connect to this host for file browsing.
    Pick(Host),
}

pub struct SftpPage {
    store: Entity<Store>,
    search: Entity<TextInput>,
    focus: FocusHandle,
    /// The open file browsing session, if a host was picked.
    session: Option<Entity<SessionView>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SftpPageEvent> for SftpPage {}

impl Focusable for SftpPage {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        match &self.session {
            Some(session) => session.focus_handle(cx),
            None => self.search.read(cx).focus_handle(cx),
        }
    }
}

impl SftpPage {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Filter", 0, cx).filled());
        let subscriptions = vec![
            cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
                if let InputEvent::Submit = event {
                    // Enter connects to the only (or first) match.
                    if let Some(host) = this.matches(cx).into_iter().next() {
                        cx.emit(SftpPageEvent::Pick(host));
                    }
                }
                cx.notify();
            }),
            cx.observe(&store, |_, _, cx| cx.notify()),
        ];
        Self {
            store,
            search,
            focus: cx.focus_handle(),
            session: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn session(&self) -> Option<&Entity<SessionView>> {
        self.session.as_ref()
    }

    pub fn set_session(&mut self, session: Option<Entity<SessionView>>, cx: &mut Context<Self>) {
        self.session = session;
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.session {
            Some(session) => session.update(cx, |s, cx| s.focus(window, cx)),
            None => window.focus(&self.search.read(cx).focus_handle(cx)),
        }
    }

    /// Saved hosts matching the filter, the most recently used first.
    fn matches(&self, cx: &Context<Self>) -> Vec<Host> {
        let query = self.search.read(cx).text().trim().to_lowercase();
        let mut hosts: Vec<Host> = self
            .store
            .read(cx)
            .vault
            .data
            .hosts
            .iter()
            .filter(|h| {
                query.is_empty()
                    || format!("{} {} {} {}", h.label, h.hostname, h.username, h.group)
                        .to_lowercase()
                        .contains(&query)
            })
            .cloned()
            .collect();
        hosts.sort_by(|a, b| {
            b.last_connected
                .cmp(&a.last_connected)
                .then_with(|| a.display_name().to_lowercase().cmp(&b.display_name().to_lowercase()))
        });
        hosts
    }

    fn render_host(&self, host: Host, live: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let group = SharedString::from(format!("sftp-host-{}", host.id));
        let tag = if host.group.trim().is_empty() {
            host.os
                .as_deref()
                .and_then(crate::os::logo)
                .map(|l| l.name.to_string())
        } else {
            Some(host.group.trim().to_string())
        };
        let used = if live {
            Some("Connected".to_string())
        } else {
            host.last_connected.map(format_ago)
        };
        div()
            .id(group.clone())
            .group(group.clone())
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(14.))
            .rounded(px(12.))
            .bg(Palette::surface())
            .border_1()
            .border_color(Palette::border())
            .cursor_pointer()
            .hover(|s| s.border_color(Palette::border_strong()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(HostsPage::tile(&host, 32.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Palette::text())
                                    .truncate()
                                    .child(host.display_name().to_string()),
                            )
                            .child(mono(host.address()).text_size(px(12.)).text_color(Palette::text_muted())),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.5))
                    .text_color(Palette::text_muted())
                    .children(tag.map(chip))
                    .when_some(used, |d, used| {
                        d.child(div().min_w_0().truncate().when(live, |d| d.text_color(Palette::success())).child(used))
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(4.))
                            .text_color(Palette::accent())
                            .font_weight(FontWeight::MEDIUM)
                            .child(icon(Icon::Folder).size(px(14.)).text_color(Palette::accent()))
                            .child("Browse")
                            .opacity(0.75)
                            .group_hover(group, |s| s.opacity(1.)),
                    ),
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(SftpPageEvent::Pick(host.clone()))))
    }
}

impl Render for SftpPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(session) = &self.session {
            return div().size_full().child(session.clone()).into_any_element();
        }
        let hosts = self.matches(cx);
        let store = self.store.read(cx);
        let total = store.vault.data.hosts.len();
        let live = store.live.clone();
        let rows: Vec<_> = hosts
            .into_iter()
            .map(|h| {
                let on = live.contains(&h.id);
                self.render_host(h, on, cx).into_any_element()
            })
            .collect();
        let shown = rows.len();
        // As many columns as fit, at least 250 px each, like the Hosts page.
        let content_width = f32::from(window.viewport_size().width) - 232. - 56.;
        let columns = ((content_width + 12.) / 262.).floor().clamp(1., 6.) as u16;
        let query = self.search.read(cx).text().trim().to_string();

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(Palette::app())
            .child(
                page_header("SFTP", Some(total.to_string())).when(total > 0, |d| {
                    d.child(div().flex_1()).child(
                        div()
                            .w(px(200.))
                            .relative()
                            .child(self.search.clone())
                            .child(
                                div()
                                    .absolute()
                                    .left(px(9.))
                                    .top(px(8.))
                                    .child(icon(Icon::Search).size(px(14.))),
                            ),
                    )
                }),
            )
            .child(
                div()
                    .id("sftp-hosts")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(28.))
                    .pt(px(20.))
                    .pb(px(28.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .map(|d| {
                        if total == 0 {
                            d.child(empty_state(
                                "No hosts yet",
                                "Add a host on the Hosts page, then come back here to browse its files.",
                            ))
                        } else if shown == 0 {
                            d.child(empty_state(
                                format!("Nothing matches “{query}”"),
                                "Search looks at names, addresses, user names and groups.",
                            ))
                        } else {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .size(px(32.))
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(8.))
                                            .bg(Palette::accent_soft())
                                            .child(icon(Icon::Folder).size(px(16.)).text_color(Palette::accent())),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(1.))
                                            .child(
                                                div()
                                                    .text_size(px(13.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(Palette::text())
                                                    .child("Pick a host to browse its files"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .text_color(Palette::text_muted())
                                                    .child("Your computer on the left, the server on the right. Drag files between them."),
                                            ),
                                    ),
                            )
                            .child(div().grid().grid_cols(columns).gap(px(12.)).children(rows))
                        }
                    }),
            )
            .into_any_element()
    }
}
