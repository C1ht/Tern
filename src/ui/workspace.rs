use std::path::PathBuf;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, FontWeight, SharedString, Subscription, Window,
    actions, div, prelude::*, px,
};

use super::hosts::{HostsEvent, HostsPage, Store};
use super::known_hosts::KnownHostsPage;
use super::session::{SessionEvent, SessionView, Status};
use super::unlock::{UnlockView, Unlocked};
use super::{icon, icon_button};
use crate::assets::Icon;
use crate::theme::{Palette, UI_FONT};
use crate::vault::Host;

actions!(
    workspace,
    [CloseTab, NextTab, PrevTab, ShowHosts, Lock, Quit]
);

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Hosts,
    KnownHosts,
}

pub struct Workspace {
    focus: FocusHandle,
    vault_path: PathBuf,
    unlock: Option<Entity<UnlockView>>,
    store: Option<Entity<Store>>,
    hosts: Option<Entity<HostsPage>>,
    known: Entity<KnownHostsPage>,
    page: Page,
    sessions: Vec<Entity<SessionView>>,
    active: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(vault_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            focus: cx.focus_handle(),
            vault_path,
            unlock: None,
            store: None,
            hosts: None,
            known: cx.new(|_| KnownHostsPage::new()),
            page: Page::Hosts,
            sessions: Vec::new(),
            active: None,
            _subscriptions: Vec::new(),
        };
        this.show_unlock(window, cx);
        this
    }

    fn show_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let unlock = cx.new(|cx| UnlockView::new(self.vault_path.clone(), window, cx));
        let subscription =
            cx.subscribe_in(&unlock, window, |this, unlock, _: &Unlocked, window, cx| {
                if let Some(vault) = unlock.update(cx, |u, _| u.take_vault()) {
                    this.open_vault(vault, window, cx);
                }
            });
        self._subscriptions = vec![subscription];
        self.unlock = Some(unlock);
        self.store = None;
        self.hosts = None;
        cx.notify();
    }

    fn open_vault(
        &mut self,
        vault: crate::vault::Vault,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = cx.new(|_| Store { vault, error: None });
        let hosts = cx.new(|cx| HostsPage::new(store.clone(), cx));
        let subscription =
            cx.subscribe_in(&hosts, window, |this, _, event: &HostsEvent, window, cx| {
                let HostsEvent::Connect(host) = event;
                this.open_session(host.clone(), window, cx);
            });
        self._subscriptions = vec![subscription];
        self.store = Some(store);
        self.hosts = Some(hosts);
        self.unlock = None;
        self.focus_active(window, cx);
        cx.notify();
    }

    fn open_session(&mut self, host: Host, window: &mut Window, cx: &mut Context<Self>) {
        let session = cx.new(|cx| SessionView::new(host, window, cx));
        cx.subscribe_in(
            &session,
            window,
            |this, session, event: &SessionEvent, window, cx| {
                match event {
                    SessionEvent::Close => this.close_session(session.clone(), window, cx),
                    SessionEvent::System(slug) => {
                        let id = session.read(cx).host.id;
                        if let Some(store) = &this.store {
                            store.update(cx, |store, cx| store.set_os(id, slug, cx));
                        }
                    }
                }
            },
        )
        .detach();
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        self.sessions.push(session);
        self.active = Some(self.sessions.len() - 1);
        self.focus_active(window, cx);
        cx.notify();
    }

    fn close_session(
        &mut self,
        session: Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.sessions.iter().position(|s| *s == session) else {
            return;
        };
        self.sessions.remove(index);
        self.active = match self.active {
            Some(active) if active == index => {
                (!self.sessions.is_empty()).then(|| index.min(self.sessions.len() - 1))
            }
            Some(active) if active > index => Some(active - 1),
            other => other,
        };
        self.focus_active(window, cx);
        cx.notify();
    }

    fn activate(&mut self, active: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        if active.is_none() {
            self.known.update(cx, |k, cx| k.reload(cx));
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.unlock.is_some() {
            return;
        }
        match self.active.and_then(|i| self.sessions.get(i)) {
            Some(session) => session.update(cx, |s, cx| s.focus(window, cx)),
            None => match (&self.hosts, self.page) {
                (Some(hosts), Page::Hosts) => window.focus(&hosts.read(cx).focus_handle(cx)),
                _ => window.focus(&self.focus),
            },
        }
    }

    fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.active.and_then(|i| self.sessions.get(i)).cloned() {
            self.close_session(session, window, cx);
        }
    }

    fn cycle(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.sessions.len() + 1;
        let current = self.active.map_or(0, |i| i + 1);
        let next = if forward {
            (current + 1) % count
        } else {
            (current + count - 1) % count
        };
        self.activate(next.checked_sub(1), window, cx);
    }

    fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle(true, window, cx);
    }

    fn prev_tab(&mut self, _: &PrevTab, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle(false, window, cx);
    }

    fn show_hosts(&mut self, _: &ShowHosts, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Hosts;
        self.activate(None, window, cx);
    }

    fn lock(&mut self, _: &Lock, window: &mut Window, cx: &mut Context<Self>) {
        if self.unlock.is_none() {
            self.show_unlock(window, cx);
        }
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let tab = |id: SharedString, active: bool| {
            div()
                .id(id)
                .h(px(32.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded_t(px(8.))
                .text_size(px(12.5))
                .cursor_pointer()
                .map(|d| {
                    if active {
                        d.bg(Palette::app()).text_color(Palette::text())
                    } else {
                        d.text_color(Palette::text_muted())
                            .hover(|s| s.text_color(Palette::text()).bg(Palette::surface()))
                    }
                })
        };

        let home_active = self.active.is_none();
        div()
            .id("tabs")
            .h(px(40.))
            .flex_none()
            .flex()
            .items_end()
            .gap(px(2.))
            .px(px(8.))
            .bg(Palette::sidebar())
            .border_b_1()
            .border_color(Palette::border())
            .overflow_x_scroll()
            .child(
                tab("tab-home".into(), home_active)
                    .child(icon(Icon::Server).size(px(14.)).text_color(if home_active {
                        Palette::accent()
                    } else {
                        Palette::text_faint()
                    }))
                    .child(div().font_weight(FontWeight::MEDIUM).child("Vault"))
                    .on_click(cx.listener(|this, _, window, cx| this.activate(None, window, cx))),
            )
            .children(self.sessions.iter().enumerate().map(|(i, session)| {
                let s = session.read(cx);
                let active = self.active == Some(i);
                let dot = match s.status() {
                    Status::Connected => Palette::accent(),
                    Status::Connecting => Palette::text_faint(),
                    Status::NeedsInput => Palette::warning(),
                    Status::Closed => Palette::danger(),
                };
                let group = SharedString::from(format!("tab-group-{}", session.entity_id()));
                let closing = session.clone();
                tab(
                    SharedString::from(format!("tab-{}", session.entity_id())),
                    active,
                )
                .group(group.clone())
                .max_w(px(220.))
                .pr(px(6.))
                .child(div().size(px(6.)).flex_none().rounded_full().bg(dot))
                .when_some(s.host.os.as_deref().and_then(crate::os::logo), |d, logo| {
                    d.child(
                        gpui::svg()
                            .path(logo.path)
                            .size(px(13.))
                            .flex_none()
                            .text_color(logo.tint),
                    )
                })
                .child(div().truncate().child(s.host.display_name().to_string()))
                .child(
                    icon_button(
                        SharedString::from(format!("close-{}", session.entity_id())),
                        Icon::X,
                    )
                    .size(px(20.))
                    .rounded(px(4.))
                    .when(!active, |b| {
                        b.invisible().group_hover(group, |s| s.visible())
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_session(closing.clone(), window, cx);
                    })),
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.activate(Some(i), window, cx)),
                )
            }))
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let count = self
            .store
            .as_ref()
            .map_or(0, |s| s.read(cx).vault.data.hosts.len());
        let nav = |id: &'static str, glyph: Icon, label: &'static str, active: bool| {
            div()
                .id(id)
                .h(px(32.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(6.))
                .text_size(px(13.))
                .cursor_pointer()
                .map(|d| {
                    if active {
                        d.bg(Palette::surface_hover()).text_color(Palette::text())
                    } else {
                        d.text_color(Palette::text_muted())
                            .hover(|s| s.bg(Palette::surface()).text_color(Palette::text()))
                    }
                })
                .child(icon(glyph).text_color(if active {
                    Palette::text()
                } else {
                    Palette::text_faint()
                }))
                .child(div().flex_1().child(label))
        };

        div()
            .w(px(208.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .p(px(10.))
            .gap(px(2.))
            .bg(Palette::sidebar())
            .border_r_1()
            .border_color(Palette::border())
            .child(
                div()
                    .px(px(10.))
                    .pt(px(6.))
                    .pb(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        div()
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .bg(Palette::accent())
                            .child(
                                icon(Icon::Terminal)
                                    .size(px(14.))
                                    .text_color(Palette::accent_text()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Palette::text())
                            .child("Tern"),
                    ),
            )
            .child(
                nav("nav-hosts", Icon::Server, "Hosts", self.page == Page::Hosts)
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(Palette::text_faint())
                            .child(count.to_string()),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.page = Page::Hosts;
                        this.focus_active(window, cx);
                        cx.notify();
                    })),
            )
            .child(
                nav(
                    "nav-known",
                    Icon::Shield,
                    "Known hosts",
                    self.page == Page::KnownHosts,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.page = Page::KnownHosts;
                    this.known.update(cx, |k, cx| k.reload(cx));
                    this.focus_active(window, cx);
                    cx.notify();
                })),
            )
            .child(div().flex_1())
            .child(
                nav("nav-lock", Icon::Lock, "Lock vault", false)
                    .on_click(cx.listener(|this, _, window, cx| this.lock(&Lock, window, cx))),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.active.and_then(|i| self.sessions.get(i)) {
            Some(s) if self.unlock.is_none() => {
                format!("{} — Tern", s.read(cx).host.display_name())
            }
            _ => "Tern".to_string(),
        };
        window.set_window_title(&title);

        let root = div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::lock))
            .on_action(|_: &Quit, _, cx: &mut App| cx.quit())
            .size_full()
            .flex()
            .flex_col()
            .bg(Palette::app())
            .font_family(UI_FONT)
            .text_size(px(13.))
            .text_color(Palette::text());

        if let Some(unlock) = &self.unlock {
            return root.child(unlock.clone());
        }

        let content = match self.active.and_then(|i| self.sessions.get(i)) {
            Some(session) => div().flex_1().min_h_0().child(session.clone()),
            None => div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(self.render_sidebar(cx))
                .child(div().flex_1().min_w_0().h_full().map(|d| match self.page {
                    Page::Hosts => d.children(self.hosts.clone()),
                    Page::KnownHosts => d.child(self.known.clone()),
                })),
        };

        root.on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::prev_tab))
            .on_action(cx.listener(Self::show_hosts))
            .child(self.render_tabs(cx))
            .child(content)
    }
}
