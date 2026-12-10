use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use gpui::{
    App, Context, Corner, Entity, FocusHandle, Focusable, FontWeight, MouseButton, MouseDownEvent,
    Pixels, Point, SharedString, Subscription, Window, actions, anchored, deferred, div,
    prelude::*, px,
};
use uuid::Uuid;

use super::forwards::ForwardsPage;
use super::hosts::{CloseEditor, HostsEvent, HostsPage, Store};
use super::input::{InputEvent, TextInput};
use super::keychain::{KeychainEvent, KeychainPage};
use super::known_hosts::KnownHostsPage;
use super::session::{AfterConnect, SessionEvent, SessionView, Status};
use super::quick::{QuickConnect, QuickEvent, Target};
use super::sftp_page::{SftpPage, SftpPageEvent};
use super::snippets::{SnippetsEvent, SnippetsPage};
use super::unlock::{UnlockView, Unlocked};
use super::{
    Tone, button, dialog, dialog_body, dialog_footer, dialog_header, form_row, icon, icon_button,
    menu, menu_heading, menu_item, menu_separator, modal, status_dot,
};
use crate::assets::Icon;
use crate::theme::{self, Appearance, Palette, UI_FONT};
use crate::vault::Host;

actions!(
    workspace,
    [CloseTab, NextTab, PrevTab, ShowHosts, ToggleFiles, OpenQuickConnect, Lock, Quit]
);

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Hosts,
    Sftp,
    Keychain,
    Forwards,
    Snippets,
    KnownHosts,
}

pub struct Workspace {
    focus: FocusHandle,
    vault_path: PathBuf,
    unlock: Option<Entity<UnlockView>>,
    store: Option<Entity<Store>>,
    hosts: Option<Entity<HostsPage>>,
    keychain: Option<Entity<KeychainPage>>,
    known: Entity<KnownHostsPage>,
    sftp: Option<Entity<SftpPage>>,
    snippets: Option<Entity<SnippetsPage>>,
    forwards: Option<Entity<ForwardsPage>>,
    /// The terminal tab shown most recently, where snippets from the Snippets page run.
    last_session: Option<Entity<SessionView>>,
    page: Page,
    /// The group picked in the sidebar, if any.
    group: Option<String>,
    sessions: Vec<Entity<SessionView>>,
    active: Option<usize>,
    /// Where the settings menu was opened, while it is open.
    settings_menu: Option<Point<Pixels>>,
    /// The tab whose right-click menu is open, and where.
    tab_menu: Option<(Entity<SessionView>, Point<Pixels>)>,
    /// The tab being renamed, with the name field.
    renaming: Option<(Entity<SessionView>, Entity<TextInput>, Subscription)>,
    /// The Quick Connect palette, while it is open.
    quick: Option<(Entity<QuickConnect>, Subscription)>,
    _appearance: Subscription,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(vault_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        theme::apply(window.appearance());
        let appearance = cx.observe_window_appearance(window, |_, window, cx| {
            if theme::apply(window.appearance()) {
                cx.refresh_windows();
            }
        });
        let mut this = Self {
            focus: cx.focus_handle(),
            vault_path,
            unlock: None,
            store: None,
            hosts: None,
            keychain: None,
            known: cx.new(|_| KnownHostsPage::new()),
            sftp: None,
            snippets: None,
            forwards: None,
            last_session: None,
            page: Page::Hosts,
            group: None,
            sessions: Vec::new(),
            active: None,
            settings_menu: None,
            tab_menu: None,
            renaming: None,
            quick: None,
            _appearance: appearance,
            _subscriptions: Vec::new(),
        };
        this.show_unlock(window, cx);
        this
    }

    fn show_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let unlock = cx.new(|cx| UnlockView::new(self.vault_path.clone(), window, cx));
        let subscription =
            cx.subscribe_in(&unlock, window, |this, unlock, event: &Unlocked, window, cx| match event {
                Unlocked::Opened => {
                    if let Some(vault) = unlock.update(cx, |u, _| u.take_vault()) {
                        this.open_vault(vault, window, cx);
                    }
                }
                Unlocked::Erased => {
                    // Sessions left open from before locking belong to the erased vault.
                    this.sessions.clear();
                    this.active = None;
                    this.tab_menu = None;
                    this.renaming = None;
                    this.page = Page::Hosts;
                    this.group = None;
                    cx.notify();
                }
            });
        self._subscriptions = vec![subscription];
        self.unlock = Some(unlock);
        self.store = None;
        self.hosts = None;
        self.keychain = None;
        self.sftp = None;
        self.snippets = None;
        // Dropping the page stops every forward.
        self.forwards = None;
        self.known.update(cx, |k, _| k.set_store(None));
        self.settings_menu = None;
        cx.notify();
    }

    fn open_vault(
        &mut self,
        vault: crate::vault::Vault,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = cx.new(|_| Store::new(vault));
        let hosts = cx.new(|cx| HostsPage::new(store.clone(), cx));
        let keychain = cx.new(|cx| KeychainPage::new(store.clone(), window, cx));
        let sftp = cx.new(|cx| SftpPage::new(store.clone(), cx));
        let snippets = cx.new(|cx| SnippetsPage::new(store.clone(), cx));
        let forwards = cx.new(|cx| ForwardsPage::new(store.clone(), cx));
        self.store = Some(store.clone());
        let known_store = Some(store.clone());
        self.known.update(cx, |k, _| k.set_store(known_store));
        self._subscriptions = vec![
            cx.observe(&store, |_, _, cx| cx.notify()),
            cx.observe(&forwards, |_, _, cx| cx.notify()),
            cx.subscribe_in(&hosts, window, |this, _, event: &HostsEvent, window, cx| {
                match event {
                    HostsEvent::Connect(host) => this.open_session(host.clone(), Vec::new(), window, cx),
                    HostsEvent::OpenFiles(host) => this.open_sftp(host.clone(), window, cx),
                }
            }),
            cx.subscribe_in(&snippets, window, |this, _, event: &SnippetsEvent, window, cx| {
                let SnippetsEvent::Run(snippet) = event;
                let Some(session) = this.snippet_target(cx) else { return };
                let index = this.sessions.iter().position(|s| *s == session);
                this.activate(index, window, cx);
                session.update(cx, |s, cx| s.run_snippet(snippet.clone(), window, cx));
            }),
            cx.subscribe_in(&sftp, window, |this, _, event: &SftpPageEvent, window, cx| {
                let SftpPageEvent::Pick(host) = event;
                this.open_sftp(host.clone(), window, cx);
            }),
            cx.subscribe_in(&keychain, window, |this, _, event: &KeychainEvent, window, cx| {
                let KeychainEvent::Push { host, key, public, use_after } = event;
                let task = AfterConnect::InstallKey {
                    public: public.clone(),
                    use_key: use_after.then_some(*key),
                };
                this.open_session(host.clone(), vec![task], window, cx);
            }),
        ];
        self.hosts = Some(hosts);
        self.keychain = Some(keychain);
        self.sftp = Some(sftp);
        self.snippets = Some(snippets);
        self.forwards = Some(forwards);
        self.unlock = None;
        self.sync_live(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    fn open_session(
        &mut self,
        host: Host,
        after: Vec<AfterConnect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.make_session(host, after, false, window, cx) else { return };
        self.last_session = Some(session.clone());
        self.sessions.push(session);
        self.active = Some(self.sessions.len() - 1);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Connects to a host on the SFTP page, replacing whatever it showed.
    fn open_sftp(&mut self, host: Host, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.sftp.clone() else { return };
        let Some(session) = self.make_session(host, Vec::new(), true, window, cx) else { return };
        page.update(cx, |p, cx| p.set_session(Some(session), cx));
        self.show_page(Page::Sftp, window, cx);
    }

    fn make_session(
        &mut self,
        host: Host,
        after: Vec<AfterConnect>,
        files_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<SessionView>> {
        let store = self.store.clone()?;
        let session = cx.new(|cx| {
            let view = SessionView::new(host, store, after, window, cx);
            if files_only { view.files_only() } else { view }
        });
        cx.subscribe_in(
            &session,
            window,
            |this, session, event: &SessionEvent, window, cx| {
                let id = session.read(cx).host.id;
                let Some(store) = this.store.clone() else { return };
                match event {
                    SessionEvent::Close => this.close_session(session.clone(), window, cx),
                    SessionEvent::Connected => {
                        store.update(cx, |store, cx| store.mark_connected(id, cx));
                    }
                    SessionEvent::System(slug) => {
                        store.update(cx, |store, cx| store.set_os(id, slug, cx));
                    }
                    SessionEvent::UseKey(key) => {
                        store.update(cx, |store, cx| store.use_key_for_host(id, *key, cx));
                    }
                    SessionEvent::QuickConnect => this.open_quick(&OpenQuickConnect, window, cx),
                    SessionEvent::OpenTerminal(path) => {
                        let host = session.read(cx).host.clone();
                        let task = AfterConnect::ChangeDir(path.clone());
                        this.open_session(host, vec![task], window, cx);
                    }
                }
            },
        )
        .detach();
        cx.observe(&session, |this, _, cx| {
            this.sync_live(cx);
            cx.notify();
        })
        .detach();
        Some(session)
    }

    /// Tells the host list which hosts have a live connection.
    fn sync_live(&self, cx: &mut Context<Self>) {
        let Some(store) = &self.store else { return };
        let live: HashSet<Uuid> = self
            .sessions
            .iter()
            .map(|s| s.read(cx))
            .filter(|s| s.status() == Status::Connected)
            .map(|s| s.host.id)
            .collect();
        if store.read(cx).live != live {
            store.update(cx, |store, cx| {
                store.live = live;
                cx.notify();
            });
        }
    }

    fn close_session(
        &mut self,
        session: Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.sessions.iter().position(|s| *s == session) else {
            // The SFTP page's session: back to picking a host.
            if let Some(page) = self.sftp.clone()
                && page.read(cx).session() == Some(&session)
            {
                page.update(cx, |p, cx| p.set_session(None, cx));
                self.sync_live(cx);
                self.focus_active(window, cx);
                cx.notify();
            }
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
        self.sync_live(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    fn activate(&mut self, active: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        if let Some(session) = active.and_then(|i| self.sessions.get(i)) {
            self.last_session = Some(session.clone());
        }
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
            None => match self.page {
                Page::Hosts if self.hosts.is_some() => {
                    window.focus(&self.hosts.as_ref().unwrap().read(cx).focus_handle(cx))
                }
                Page::Sftp if self.sftp.is_some() => {
                    self.sftp.as_ref().unwrap().update(cx, |p, cx| p.focus(window, cx))
                }
                Page::Keychain if self.keychain.is_some() => {
                    window.focus(&self.keychain.as_ref().unwrap().read(cx).focus_handle(cx))
                }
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
        self.show_page(Page::Hosts, window, cx);
    }

    fn toggle_files(&mut self, _: &ToggleFiles, window: &mut Window, cx: &mut Context<Self>) {
        match self.active.and_then(|i| self.sessions.get(i)).cloned() {
            Some(session) => session.update(cx, |s, cx| s.toggle_files(window, cx)),
            None => self.show_page(Page::Sftp, window, cx),
        }
    }

    /// The connected terminal that the Snippets page runs snippets in.
    fn snippet_target(&self, cx: &gpui::App) -> Option<Entity<SessionView>> {
        self.last_session
            .clone()
            .filter(|s| self.sessions.contains(s))
            .or_else(|| self.sessions.last().cloned())
            .filter(|s| s.read(cx).status() == Status::Connected)
    }

    fn active_session(&self) -> Option<Entity<SessionView>> {
        self.active.and_then(|i| self.sessions.get(i)).cloned()
    }

    fn open_quick(&mut self, _: &OpenQuickConnect, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else { return };
        if self.unlock.is_some() {
            return;
        }
        if let Some((quick, _)) = &self.quick {
            window.focus(&quick.read(cx).focus_handle(cx));
            return;
        }
        // Snippets run in the terminal that is showing, if it's connected.
        let target = self
            .active_session()
            .map(|s| s.read(cx))
            .filter(|s| s.status() == Status::Connected && !s.files_open())
            .map(|s| Target {
                name: s.tab_title(),
                group: s.host.group.clone(),
            });
        let quick = cx.new(|cx| QuickConnect::new(store, target, window, cx));
        let subscription = cx.subscribe_in(&quick, window, |this, _, event: &QuickEvent, window, cx| {
            this.quick = None;
            match event {
                QuickEvent::Close => this.focus_active(window, cx),
                QuickEvent::Connect(host) => this.open_session(Self::with_user(host.clone()), Vec::new(), window, cx),
                QuickEvent::BrowseFiles(host) => this.open_sftp(Self::with_user(host.clone()), window, cx),
                QuickEvent::RunSnippet(snippet) => match this.active_session() {
                    Some(session) => session.update(cx, |s, cx| s.run_snippet(snippet.clone(), window, cx)),
                    None => this.focus_active(window, cx),
                },
                QuickEvent::NewHost(draft) => {
                    this.set_group(None, cx);
                    this.show_page(Page::Hosts, window, cx);
                    if let Some(hosts) = this.hosts.clone() {
                        hosts.update(cx, |h, cx| h.new_host_from(draft.clone(), window, cx));
                    }
                }
            }
            cx.notify();
        });
        self.quick = Some((quick, subscription));
        cx.notify();
    }

    /// A one-off destination typed without a user name logs in as the local user, like ssh.
    fn with_user(mut host: Host) -> Host {
        if host.username.is_empty() {
            host.username = std::env::var("USER").unwrap_or_default();
        }
        host
    }

    fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        match page {
            Page::KnownHosts => self.known.update(cx, |k, cx| k.reload(cx)),
            Page::Keychain => {
                if let Some(k) = &self.keychain {
                    k.update(cx, |k, cx| k.refresh(cx));
                }
            }
            Page::Hosts | Page::Sftp | Page::Snippets | Page::Forwards => {}
        }
        if page != Page::Hosts {
            self.set_group(None, cx);
        }
        self.activate(None, window, cx);
    }

    fn set_group(&mut self, group: Option<String>, cx: &mut Context<Self>) {
        self.group = group.clone();
        if let Some(hosts) = &self.hosts {
            hosts.update(cx, |h, cx| h.set_group(group, cx));
        }
    }

    fn show_group(&mut self, group: String, window: &mut Window, cx: &mut Context<Self>) {
        let group = (self.group.as_deref() != Some(group.as_str())).then_some(group);
        self.set_group(group, cx);
        self.page = Page::Hosts;
        self.activate(None, window, cx);
    }

    fn lock(&mut self, _: &Lock, window: &mut Window, cx: &mut Context<Self>) {
        if self.unlock.is_none() {
            self.show_unlock(window, cx);
        }
    }

    fn set_appearance(&mut self, choice: Appearance, window: &mut Window, cx: &mut Context<Self>) {
        theme::set_appearance(choice);
        theme::apply(window.appearance());
        self.settings_menu = None;
        cx.refresh_windows();
    }

    fn start_rename(&mut self, session: Entity<SessionView>, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_menu = None;
        let current = session.read(cx).tab_title();
        let input = cx.new(|cx| TextInput::new("Tab name", 1, cx).with_text(&current));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::Submit = event {
                this.finish_rename(window, cx);
            }
        });
        window.focus(&input.read(cx).focus_handle(cx));
        self.renaming = Some((session, input, subscription));
        cx.notify();
    }

    fn finish_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((session, input, _)) = self.renaming.take() else { return };
        let name = input.read(cx).text().trim().to_string();
        session.update(cx, |s, cx| {
            // An empty name, or the host's own, goes back to following the host.
            s.title = (!name.is_empty() && name != s.host.display_name()).then_some(name);
            cx.notify();
        });
        self.focus_active(window, cx);
        cx.notify();
    }

    fn cancel_rename(&mut self, _: &CloseEditor, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming = None;
        self.focus_active(window, cx);
        cx.notify();
    }

    fn render_rename(&self, input: &Entity<TextInput>, host: String, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        dialog(440.)
            .key_context("Editor")
            .on_action(cx.listener(Self::cancel_rename))
            .child(dialog_header(Icon::Pencil, Palette::accent(), "Rename Tab", Some(host.into())))
            .child(dialog_body().child(form_row("Name", input.clone())))
            .child(
                dialog_footer()
                    .child(div().flex_1())
                    .child(
                        button("rename-cancel", "Cancel", Tone::Secondary)
                            .on_click(cx.listener(|this, _, window, cx| this.cancel_rename(&CloseEditor, window, cx))),
                    )
                    .child(
                        button("rename-ok", "Rename", Tone::Primary)
                            .on_click(cx.listener(|this, _, window, cx| this.finish_rename(window, cx))),
                    ),
            )
    }

    fn render_tab_menu(&self, session: &Entity<SessionView>, position: Point<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let others = self.sessions.len() > 1;
        let host = session.read(cx).host.clone();
        let saved = self
            .store
            .as_ref()
            .is_some_and(|s| s.read(cx).vault.data.host(host.id).is_some());
        let (rename, close, keep) = (session.clone(), session.clone(), session.clone());
        let host_id = host.id;
        let panel = menu("tab-menu")
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tab_menu = None;
                cx.notify();
            }))
            .child(
                menu_item("tab-rename", "Rename…", None, false)
                    .on_click(cx.listener(move |this, _, window, cx| this.start_rename(rename.clone(), window, cx))),
            )
            .child(menu_item("tab-duplicate", "Duplicate Tab", None, false).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.tab_menu = None;
                    this.open_session(host.clone(), Vec::new(), window, cx);
                },
            )))
            .when(saved, |d| {
                d.child(menu_item("tab-edit", "Edit Host…", None, false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.tab_menu = None;
                        this.page = Page::Hosts;
                        this.activate(None, window, cx);
                        if let Some(hosts) = this.hosts.clone() {
                            hosts.update(cx, |h, cx| h.edit_host(host_id, window, cx));
                        }
                    },
                )))
            })
            .child(menu_separator())
            .child(menu_item("tab-close", "Close Tab", Some("Ctrl Shift W"), false).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.tab_menu = None;
                    this.close_session(close.clone(), window, cx);
                },
            )))
            .when(others, |d| {
                d.child(menu_item("tab-close-others", "Close Other Tabs", None, false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.tab_menu = None;
                        let doomed: Vec<_> = this.sessions.iter().filter(|s| **s != keep).cloned().collect();
                        for session in doomed {
                            this.close_session(session, window, cx);
                        }
                        let index = this.sessions.iter().position(|s| *s == keep);
                        this.activate(index, window, cx);
                    },
                )))
            });
        deferred(
            anchored()
                .position(position)
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        )
        .with_priority(1)
    }

    fn open_settings_menu(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.settings_menu = match self.settings_menu {
            Some(_) => None,
            None => Some(event.position),
        };
        cx.notify();
    }

    fn render_tab_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let tabs = self.sessions.iter().enumerate().map(|(i, session)| {
            let s = session.read(cx);
            let active = self.active == Some(i);
            let group = SharedString::from(format!("tab-group-{}", session.entity_id()));
            let closing = session.clone();
            let menu_for = session.clone();
            let logo = s.host.os.as_deref().and_then(crate::os::logo);
            let attention = matches!(s.status(), Status::NeedsInput);
            div()
                .id(SharedString::from(format!("tab-{}", session.entity_id())))
                .group(group.clone())
                .h(px(30.))
                .max_w(px(200.))
                .pl(px(10.))
                .pr(px(4.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .rounded(px(7.))
                .border_1()
                .text_size(px(13.))
                .cursor_pointer()
                .map(|d| {
                    if active {
                        d.bg(Palette::sidebar())
                            .border_color(Palette::border())
                            .text_color(Palette::text())
                            .font_weight(FontWeight::MEDIUM)
                    } else {
                        d.border_color(gpui::transparent_black())
                            .text_color(Palette::text_muted())
                            .hover(|s| s.bg(Palette::surface_hover()).text_color(Palette::text()))
                    }
                })
                .child(match logo {
                    Some(logo) => gpui::svg()
                        .path(logo.path)
                        .size(px(14.))
                        .flex_none()
                        .text_color(logo.tint),
                    None => icon(Icon::Terminal).size(px(15.)),
                })
                .child(div().min_w_0().truncate().child(s.tab_title()))
                .when(attention, |d| {
                    d.child(div().size(px(6.)).flex_none().rounded_full().bg(Palette::warning()))
                })
                .child(
                    icon_button(
                        SharedString::from(format!("close-{}", session.entity_id())),
                        Icon::X,
                    )
                    .size(px(20.))
                    .rounded(px(5.))
                    .when(!active, |b| b.invisible().group_hover(group, |s| s.visible()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_session(closing.clone(), window, cx);
                    })),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.activate(Some(i), window, cx)))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.tab_menu = Some((menu_for.clone(), event.position));
                        cx.notify();
                    }),
                )
        });

        let files = self.active.and_then(|i| self.sessions.get(i)).map(|s| {
            let s = s.read(cx);
            (s.files_open(), s.status() == Status::Connected)
        });

        div()
            .h(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(10.))
            .border_b_1()
            .border_color(Palette::border())
            .child(
                div()
                    .id("tabs")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .overflow_x_scroll()
                    .children(tabs)
                    .child(
                        icon_button("new-tab", Icon::Plus)
                            .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::Hosts, window, cx))),
                    ),
            )
            .when_some(files, |d, (open, connected)| {
                d.child(
                    icon_button("toggle-files", Icon::Folder)
                        .when(open, |b| b.bg(Palette::selected()))
                        .when(!connected && !open, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_files(&ToggleFiles, window, cx))),
                )
            })
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let on_page = self.active.is_none();
        // A dot when a forward needs attention, or how many are running.
        let forward_badge = self.forwards.as_ref().and_then(|f| {
            let f = f.read(cx);
            if f.needs_attention() {
                Some((true, 0))
            } else {
                Some((false, f.active_count())).filter(|(_, n)| *n > 0)
            }
        });
        let sftp_connected = self
            .sftp
            .as_ref()
            .and_then(|p| p.read(cx).session())
            .is_some_and(|s| s.read(cx).status() == Status::Connected);
        let mut groups: BTreeMap<String, usize> = BTreeMap::new();
        if let Some(store) = &self.store {
            for host in &store.read(cx).vault.data.hosts {
                let group = host.group.trim();
                if !group.is_empty() {
                    *groups.entry(group.to_string()).or_default() += 1;
                }
            }
        }

        let item = |id: SharedString, active: bool| {
            div()
                .id(id)
                .h(px(30.))
                .px(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .rounded(px(7.))
                .text_size(px(13.))
                .text_color(Palette::text())
                .cursor_pointer()
                .map(|d| {
                    if active {
                        d.bg(Palette::selected())
                    } else {
                        d.hover(|s| s.bg(Palette::surface_hover()))
                    }
                })
        };
        let nav = |id: &'static str, glyph: Icon, label: &'static str, page: Page| {
            item(id.into(), on_page && self.page == page && (page != Page::Hosts || self.group.is_none()))
                .child(icon(glyph).size(px(16.)).text_color(Palette::accent()))
                .child(div().flex_1().child(label))
        };
        let heading = |text: &'static str| {
            div()
                .px(px(8.))
                .pt(px(18.))
                .pb(px(6.))
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(Palette::text_muted())
                .child(text)
        };

        let group_items: Vec<_> = groups
            .into_iter()
            .map(|(name, count)| {
                let active = on_page && self.page == Page::Hosts && self.group.as_deref() == Some(name.as_str());
                let picked = name.clone();
                item(SharedString::from(format!("group-{name}")), active)
                    .child(icon(Icon::Folder).size(px(16.)).text_color(Palette::text_muted()))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(Palette::text_muted())
                            .child(count.to_string()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_group(picked.clone(), window, cx)
                    }))
            })
            .collect();

        let session_items: Vec<_> = self
            .sessions
            .iter()
            .enumerate()
            .map(|(i, session)| {
                let s = session.read(cx);
                let status = s.status();
                item(
                    SharedString::from(format!("open-{}", session.entity_id())),
                    self.active == Some(i),
                )
                .child(
                    icon(if s.files_open() { Icon::Folder } else { Icon::Terminal })
                        .size(px(16.))
                        .text_color(Palette::text_muted()),
                )
                .child(div().flex_1().min_w_0().truncate().child(s.host.display_name().to_string()))
                .child(match status {
                    Status::Connected => status_dot(true),
                    Status::Closed => status_dot(false),
                    Status::Connecting | Status::NeedsInput => {
                        div().size(px(8.)).flex_none().rounded_full().bg(Palette::warning())
                    }
                })
                .on_click(cx.listener(move |this, _, window, cx| this.activate(Some(i), window, cx)))
            })
            .collect();

        div()
            .w(px(232.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .px(px(10.))
            .pt(px(14.))
            .pb(px(10.))
            .gap(px(2.))
            .bg(Palette::sidebar())
            .border_r_1()
            .border_color(Palette::border())
            .child(
                div()
                    .h(px(28.))
                    .px(px(8.))
                    .mb(px(14.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        div()
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .bg(Palette::logo())
                            .child(icon(Icon::ChevronRight).size(px(15.)).text_color(Palette::app())),
                    )
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Palette::text())
                            .child("Tern"),
                    ),
            )
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        item("nav-quick".into(), self.quick.is_some())
                            .mb(px(6.))
                            .child(icon(Icon::Search).size(px(16.)).text_color(Palette::accent()))
                            .child(div().flex_1().child("Quick Connect"))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(Palette::text_faint())
                                    .child("Ctrl K"),
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.open_quick(&OpenQuickConnect, window, cx))),
                    )
                    .child(
                        nav("nav-hosts", Icon::Server, "Hosts", Page::Hosts).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.set_group(None, cx);
                                this.show_page(Page::Hosts, window, cx)
                            },
                        )),
                    )
                    .child(
                        nav("nav-sftp", Icon::Folder, "SFTP", Page::Sftp)
                            .when(sftp_connected, |d| d.child(status_dot(true)))
                            .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::Sftp, window, cx))),
                    )
                    .child(
                        nav("nav-keychain", Icon::Key, "Keychain", Page::Keychain)
                            .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::Keychain, window, cx))),
                    )
                    .child(
                        nav("nav-forwards", Icon::Shield, "Port Forwarding", Page::Forwards)
                            .map(|d| match forward_badge {
                                Some((true, _)) => d.child(div().size(px(8.)).flex_none().rounded_full().bg(Palette::warning())),
                                Some((false, n)) => d.child(
                                    div().text_size(px(12.)).text_color(Palette::success()).child(n.to_string()),
                                ),
                                None => d,
                            })
                            .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::Forwards, window, cx))),
                    )
                    .child(
                        nav("nav-snippets", Icon::Terminal, "Snippets", Page::Snippets)
                            .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::Snippets, window, cx))),
                    )
                    .child(
                        nav("nav-known", Icon::Shield, "Known Hosts", Page::KnownHosts)
                            .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::KnownHosts, window, cx))),
                    )
                    .when(!group_items.is_empty(), |d| {
                        d.child(heading("Groups")).children(group_items)
                    })
                    .when(!session_items.is_empty(), |d| {
                        d.child(heading("Open Sessions")).children(session_items)
                    }),
            )
            .child(
                div()
                    .h(px(32.))
                    .pl(px(8.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .child(icon(Icon::Lock).size(px(14.)))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(Palette::text_muted())
                            .child("Vault on this device"),
                    )
                    .child(
                        icon_button("settings", Icon::Sliders)
                            .when(self.settings_menu.is_some(), |b| b.bg(Palette::selected()))
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::open_settings_menu)),
                    ),
            )
    }

    fn render_settings_menu(&self, position: Point<Pixels>, cx: &mut Context<Self>) -> impl IntoElement {
        let current = Appearance::current();
        let choices: Vec<_> = Appearance::ALL
            .into_iter()
            .map(|choice| {
                menu_item(
                    SharedString::from(format!("appearance-{choice:?}")),
                    choice.label(),
                    None,
                    false,
                )
                .child(
                    icon(Icon::Check)
                        .size(px(14.))
                        .text_color(gpui::transparent_black())
                        .when(choice == current, |i| i.text_color(Palette::accent())),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.set_appearance(choice, window, cx)))
            })
            .collect();

        deferred(
            div()
                .id("settings-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.settings_menu = None;
                        cx.notify();
                    }),
                )
                .child(
                    anchored()
                        .anchor(Corner::BottomLeft)
                        .position(position)
                        .snap_to_window_with_margin(px(8.))
                        .child(
                            menu("settings-menu")
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(menu_heading("Appearance"))
                                .children(choices)
                                .child(menu_separator())
                                .child(
                                    menu_item("menu-lock", "Lock Vault", Some("Ctrl Shift L"), false).on_click(
                                        cx.listener(|this, _, window, cx| this.lock(&Lock, window, cx)),
                                    ),
                                ),
                        ),
                ),
        )
        .with_priority(2)
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.active.and_then(|i| self.sessions.get(i)) {
            Some(s) if self.unlock.is_none() => {
                format!("{} — Tern", s.read(cx).tab_title())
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
            .relative()
            .flex()
            .bg(Palette::app())
            .font_family(UI_FONT)
            .text_size(px(13.))
            .text_color(Palette::text());

        if let Some(unlock) = &self.unlock {
            return root.child(unlock.clone());
        }

        if let Some(page) = self.snippets.clone() {
            let target = self.snippet_target(cx).map(|s| s.read(cx).tab_title());
            if page.read(cx).target != target {
                page.update(cx, |p, _| p.target = target);
            }
        }

        let main = match self.active.and_then(|i| self.sessions.get(i)) {
            Some(session) => div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .child(self.render_tab_bar(cx))
                .child(div().flex_1().min_h_0().child(session.clone())),
            None => div().flex_1().min_w_0().h_full().map(|d| match self.page {
                Page::Hosts => d.children(self.hosts.clone()),
                Page::Sftp => d.children(self.sftp.clone()),
                Page::Snippets => d.children(self.snippets.clone()),
                Page::Forwards => d.children(self.forwards.clone()),
                Page::Keychain => d.children(self.keychain.clone()),
                Page::KnownHosts => d.child(self.known.clone()),
            }),
        };

        root.on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::prev_tab))
            .on_action(cx.listener(Self::show_hosts))
            .on_action(cx.listener(Self::toggle_files))
            .on_action(cx.listener(Self::open_quick))
            .child(self.render_sidebar(cx))
            .child(main)
            .when_some(self.settings_menu, |d, position| {
                d.child(self.render_settings_menu(position, cx))
            })
            .when_some(
                self.tab_menu
                    .clone()
                    .filter(|(s, _)| self.sessions.contains(s))
                    .map(|(s, position)| self.render_tab_menu(&s, position, cx)),
                |d, m| d.child(m),
            )
            .when_some(
                self.renaming.as_ref().map(|(s, input, _)| {
                    let host = s.read(cx).host.display_name().to_string();
                    self.render_rename(&input.clone(), host, cx)
                }),
                |d, dialog_view| d.child(modal("rename-tab", window, dialog_view)),
            )
            .when_some(self.quick.as_ref().map(|(q, _)| q.clone()), |d, quick| {
                d.child(modal(
                    "quick-connect",
                    window,
                    div()
                        .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                            this.quick = None;
                            this.focus_active(window, cx);
                            cx.notify();
                        }))
                        .child(quick),
                ))
            })
    }
}
