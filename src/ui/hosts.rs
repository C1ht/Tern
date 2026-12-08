use std::collections::BTreeMap;

use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    MouseButton, MouseDownEvent, PathPromptOptions, Pixels, Point, SharedString, Subscription,
    Window, actions, anchored, deferred, div, prelude::*, px, svg,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::input::{InputEvent, TextInput};
use super::{Tone, button, error_text, field, hint, icon, icon_button};
use crate::assets::Icon;
use crate::theme::{MONO_FONT, Palette, avatar_color};
use crate::vault::{Auth, Host, Vault};

actions!(
    hosts,
    [NewHost, FocusSearch, CloseEditor, CloseMenu, FocusNext, FocusPrev]
);

pub fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-n", NewHost, Some("Hosts")),
        KeyBinding::new("ctrl-f", FocusSearch, Some("Hosts")),
        KeyBinding::new("escape", CloseEditor, Some("Editor")),
        KeyBinding::new("escape", CloseMenu, Some("Hosts")),
        KeyBinding::new("tab", FocusNext, Some("Editor")),
        KeyBinding::new("shift-tab", FocusPrev, Some("Editor")),
    ]);
}

/// The unlocked vault, shared by every view that shows or edits hosts.
pub struct Store {
    pub vault: Vault,
    pub error: Option<String>,
}

impl Store {
    pub fn save_host(&mut self, host: Host, cx: &mut Context<Self>) -> bool {
        let result = self.vault.upsert(host);
        self.finish(result, cx)
    }

    pub fn duplicate_host(&mut self, id: Uuid, cx: &mut Context<Self>) -> bool {
        let result = self.vault.duplicate(id).map(|_| ());
        self.finish(result, cx)
    }

    pub fn set_os(&mut self, id: Uuid, os: &str, cx: &mut Context<Self>) {
        match self.vault.set_os(id, os) {
            Ok(false) => {}
            result => {
                self.finish(result.map(|_| ()), cx);
            }
        }
    }

    pub fn delete_host(&mut self, id: Uuid, cx: &mut Context<Self>) -> bool {
        let result = self.vault.remove(id);
        self.finish(result, cx)
    }

    fn finish(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) -> bool {
        self.error = result
            .as_ref()
            .err()
            .map(|e| format!("Could not save the vault: {e:#}"));
        cx.notify();
        result.is_ok()
    }
}

pub enum HostsEvent {
    Connect(Host),
}

/// The right-click menu of a host card.
struct HostMenu {
    host: Host,
    position: Point<Pixels>,
    confirm_delete: bool,
}

#[derive(Clone, Copy)]
enum MenuAction {
    Connect,
    Edit,
    Duplicate,
    CopyAddress,
    Delete,
}

pub struct HostsPage {
    store: Entity<Store>,
    focus: FocusHandle,
    search: Entity<TextInput>,
    editor: Option<Entity<HostEditor>>,
    menu: Option<HostMenu>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<HostsEvent> for HostsPage {}

impl Focusable for HostsPage {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl HostsPage {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search hosts", 0, cx));
        let subscriptions = vec![
            cx.observe(&store, |_, _, cx| cx.notify()),
            cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify()),
        ];
        Self {
            store,
            focus: cx.focus_handle(),
            search,
            editor: None,
            menu: None,
            _subscriptions: subscriptions,
        }
    }

    fn close_menu(&mut self, _: &CloseMenu, _: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    fn dismiss_menu(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        window.focus(&self.focus);
        cx.notify();
    }

    fn run_menu_action(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_mut() else { return };
        let host = menu.host.clone();
        match action {
            MenuAction::Delete if !menu.confirm_delete => {
                menu.confirm_delete = true;
                cx.notify();
                return;
            }
            MenuAction::Delete => {
                if self.store.update(cx, |store, cx| store.delete_host(host.id, cx))
                    && self
                        .editor
                        .as_ref()
                        .is_some_and(|e| e.read(cx).host_id() == Some(host.id))
                {
                    self.editor = None;
                }
            }
            MenuAction::Connect => cx.emit(HostsEvent::Connect(host)),
            MenuAction::Edit => self.open_editor(Some(host), window, cx),
            MenuAction::Duplicate => {
                self.store
                    .update(cx, |store, cx| store.duplicate_host(host.id, cx));
            }
            MenuAction::CopyAddress => {
                cx.write_to_clipboard(ClipboardItem::new_string(host.address()));
            }
        }
        self.menu = None;
        window.focus(&self.focus);
        cx.notify();
    }

    fn render_menu(&self, menu: &HostMenu, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |id: &'static str, glyph: Icon, label: &'static str, action: MenuAction| {
            let danger = matches!(action, MenuAction::Delete);
            let (fg, hover_bg) = if danger {
                (Palette::danger(), Palette::danger_soft())
            } else {
                (Palette::text(), Palette::surface_hover())
            };
            div()
                .id(id)
                .h(px(30.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(5.))
                .text_size(px(13.))
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .child(icon(glyph).size(px(15.)).text_color(if danger {
                    Palette::danger()
                } else {
                    Palette::text_muted()
                }))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.run_menu_action(action, window, cx);
                }))
        };
        let separator = || div().my(px(4.)).h(px(1.)).bg(Palette::border());

        let panel = div()
            .id("host-menu")
            .occlude()
            .w(px(200.))
            .p(px(4.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(Palette::surface())
            .border_1()
            .border_color(Palette::border_strong())
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }))
            .child(
                div()
                    .px(px(8.))
                    .pt(px(6.))
                    .pb(px(6.))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(Palette::text_faint())
                    .truncate()
                    .child(menu.host.display_name().to_string()),
            )
            .child(item("menu-connect", Icon::Terminal, "Connect", MenuAction::Connect))
            .child(item("menu-edit", Icon::Pencil, "Edit", MenuAction::Edit))
            .child(item("menu-duplicate", Icon::Copy, "Duplicate", MenuAction::Duplicate))
            .child(item(
                "menu-copy",
                Icon::Link,
                "Copy address",
                MenuAction::CopyAddress,
            ))
            .child(separator())
            .child(item(
                "menu-delete",
                Icon::Trash,
                if menu.confirm_delete {
                    "Click again to delete"
                } else {
                    "Delete"
                },
                MenuAction::Delete,
            ));

        // A transparent layer over the page, so clicking away only closes the menu.
        deferred(
            div()
                .id("host-menu-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(Self::dismiss_menu))
                .on_mouse_down(MouseButton::Right, cx.listener(Self::dismiss_menu))
                .child(
                    anchored()
                        .position(menu.position)
                        .snap_to_window_with_margin(px(8.))
                        .child(panel),
                ),
        )
        .with_priority(1)
    }

    fn open_editor(&mut self, host: Option<Host>, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let editor = cx.new(|cx| HostEditor::new(store, host, window, cx));
        cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &EditorEvent, window, cx| {
                match event {
                    EditorEvent::Closed => {}
                    EditorEvent::Connect(host) => cx.emit(HostsEvent::Connect(host.clone())),
                }
                this.editor = None;
                window.focus(&this.focus);
                cx.notify();
            },
        )
        .detach();
        self.editor = Some(editor);
        cx.notify();
    }

    fn new_host(&mut self, _: &NewHost, window: &mut Window, cx: &mut Context<Self>) {
        self.open_editor(None, window, cx);
    }

    fn focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.search.read(cx).focus_handle(cx));
    }

    fn render_card(&self, host: &Host, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let name = host.display_name().to_string();
        let tint = avatar_color(&name);
        let mut soft = tint;
        soft.a = 0.15;
        let initials: String = name
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .take(2)
            .filter_map(|w| w.chars().next())
            .collect::<String>()
            .to_uppercase();
        let group_id = SharedString::from(format!("host-{}", host.id));
        let connect = host.clone();
        let edit = host.clone();
        let menu_host = host.clone();
        let logo = host.os.as_deref().and_then(crate::os::logo);
        let (tint, soft) = match &logo {
            Some(logo) => {
                let mut soft = logo.tint;
                soft.a = 0.13;
                (logo.tint, soft)
            }
            None => (tint, soft),
        };

        div()
            .id(group_id.clone())
            .group(group_id.clone())
            .w(px(272.))
            .h(px(60.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(12.))
            .rounded(px(8.))
            .bg(Palette::surface())
            .border_1()
            .border_color(Palette::border())
            .cursor_pointer()
            .hover(|s| {
                s.bg(Palette::surface_hover())
                    .border_color(Palette::border_strong())
            })
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HostsEvent::Connect(connect.clone()))))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.menu = Some(HostMenu {
                        host: menu_host.clone(),
                        position: event.position,
                        confirm_delete: false,
                    });
                    window.focus(&this.focus);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .size(px(34.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .bg(soft)
                    .text_color(tint)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .map(|d| match &logo {
                        Some(logo) => d.child(
                            svg()
                                .path(logo.path)
                                .size(px(18.))
                                .text_color(logo.tint),
                        ),
                        None => d.child(if initials.is_empty() {
                            "?".into()
                        } else {
                            initials
                        }),
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(Palette::text())
                            .truncate()
                            .child(name),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(Palette::text_faint())
                            .truncate()
                            .child(match &logo {
                                Some(logo) => format!("{} · {}", host.address(), logo.name),
                                None => host.address(),
                            }),
                    ),
            )
            .child(
                icon_button(
                    SharedString::from(format!("edit-{}", host.id)),
                    Icon::Pencil,
                )
                .invisible()
                .group_hover(group_id, |s| s.visible())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_editor(Some(edit.clone()), window, cx);
                })),
            )
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .child(super::badge(Icon::Server, Palette::text_muted()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Palette::text())
                            .child("No hosts yet"),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(Palette::text_muted())
                            .child("Save a server once, then connect with a click."),
                    ),
            )
            .child(
                button("empty-new", "New host", Tone::Primary).on_click(
                    cx.listener(|this, _, window, cx| this.open_editor(None, window, cx)),
                ),
            )
    }
}

impl Render for HostsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).text().trim().to_lowercase();
        let store = self.store.read(cx);
        let total = store.vault.data.hosts.len();
        let save_error = store.error.clone();

        let mut groups: BTreeMap<String, Vec<Host>> = BTreeMap::new();
        for host in &store.vault.data.hosts {
            let haystack = format!(
                "{} {} {} {}",
                host.label, host.hostname, host.username, host.group
            )
            .to_lowercase();
            if query.is_empty() || haystack.contains(&query) {
                groups
                    .entry(host.group.trim().to_string())
                    .or_default()
                    .push(host.clone());
            }
        }
        for hosts in groups.values_mut() {
            hosts.sort_by_key(|h| h.display_name().to_lowercase());
        }
        let shown: usize = groups.values().map(Vec::len).sum();

        let header = div()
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
                            .child("Hosts"),
                    )
                    .when(total > 0, |d| {
                        d.child(
                            div()
                                .text_size(px(13.))
                                .text_color(Palette::text_faint())
                                .child(total.to_string()),
                        )
                    }),
            )
            .child(div().flex_1())
            .when(total > 0, |d| {
                d.child(
                    div()
                        .w(px(240.))
                        .relative()
                        .child(self.search.clone())
                        .child(
                            div()
                                .absolute()
                                .right(px(10.))
                                .top(px(9.))
                                .child(icon(Icon::Search).text_color(Palette::text_faint())),
                        ),
                )
                .child(
                    button("new-host", "New host", Tone::Primary)
                        .child(icon(Icon::Plus).text_color(Palette::accent_text()))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_editor(None, window, cx)),
                        ),
                )
            });

        let mut sections = Vec::new();
        for (group, hosts) in groups {
            let cards: Vec<_> = hosts.iter().map(|h| self.render_card(h, cx)).collect();
            sections.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(Palette::text_faint())
                            .child(if group.is_empty() {
                                "Ungrouped".to_string()
                            } else {
                                group
                            })
                            .child(format!("· {}", hosts.len())),
                    )
                    .child(div().flex().flex_wrap().gap(px(10.)).children(cards)),
            );
        }

        let list = div()
            .id("host-list")
            .flex_1()
            .overflow_y_scroll()
            .px(px(28.))
            .pb(px(28.))
            .flex()
            .flex_col()
            .gap(px(22.))
            .when(shown == 0 && total > 0, |d| {
                d.child(
                    div()
                        .pt(px(40.))
                        .text_size(px(13.))
                        .text_color(Palette::text_muted())
                        .child(format!("Nothing matches “{query}”.")),
                )
            })
            .children(sections);

        div()
            .key_context("Hosts")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::new_host))
            .on_action(cx.listener(Self::focus_search))
            .on_action(cx.listener(Self::close_menu))
            .relative()
            .size_full()
            .flex()
            .bg(Palette::app())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(header)
                    .when_some(save_error, |d, e| {
                        d.child(div().px(px(28.)).pb(px(12.)).child(error_text(e)))
                    })
                    .map(|d| {
                        if total == 0 {
                            d.child(self.render_empty(cx))
                        } else {
                            d.child(list)
                        }
                    }),
            )
            .when_some(self.editor.clone(), |d, editor| d.child(editor))
            .when_some(self.menu.as_ref().map(|m| self.render_menu(m, cx)), |d, menu| {
                d.child(menu)
            })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum AuthKind {
    Auto,
    Password,
    Key,
}

pub enum EditorEvent {
    Closed,
    Connect(Host),
}

pub struct HostEditor {
    store: Entity<Store>,
    id: Option<Uuid>,
    focus: FocusHandle,
    label: Entity<TextInput>,
    hostname: Entity<TextInput>,
    port: Entity<TextInput>,
    username: Entity<TextInput>,
    group: Entity<TextInput>,
    password: Entity<TextInput>,
    key_path: Entity<TextInput>,
    passphrase: Entity<TextInput>,
    auth: AuthKind,
    confirm_delete: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for HostEditor {}

impl HostEditor {
    fn new(
        store: Entity<Store>,
        host: Option<Host>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let h = host.as_ref();
        let text = |f: fn(&Host) -> String| h.map(f).unwrap_or_default();
        let (auth, password, key_path, passphrase) = match h.map(|h| &h.auth) {
            None | Some(Auth::Auto) => {
                (AuthKind::Auto, String::new(), String::new(), String::new())
            }
            Some(Auth::Password { password }) => (
                AuthKind::Password,
                password.as_deref().cloned().unwrap_or_default(),
                String::new(),
                String::new(),
            ),
            Some(Auth::Key { path, passphrase }) => (
                AuthKind::Key,
                String::new(),
                path.clone(),
                passphrase.as_deref().cloned().unwrap_or_default(),
            ),
        };
        let password = Zeroizing::new(password);
        let passphrase = Zeroizing::new(passphrase);

        let label = cx.new(|cx| {
            TextInput::new("Production web", 1, cx).with_text(&text(|h| h.label.clone()))
        });
        let hostname = cx.new(|cx| {
            TextInput::new("192.168.1.10 or example.com", 2, cx)
                .with_text(&text(|h| h.hostname.clone()))
        });
        let port = cx.new(|cx| {
            TextInput::new("22", 3, cx)
                .with_text(&h.map(|h| h.port.to_string()).unwrap_or_else(|| "22".into()))
        });
        let username =
            cx.new(|cx| TextInput::new("root", 4, cx).with_text(&text(|h| h.username.clone())));
        let group =
            cx.new(|cx| TextInput::new("Optional", 5, cx).with_text(&text(|h| h.group.clone())));
        let password = cx.new(|cx| {
            TextInput::new("Ask every time", 6, cx)
                .masked()
                .with_text(&password)
        });
        let key_path = cx.new(|cx| TextInput::new("~/.ssh/id_ed25519", 6, cx).with_text(&key_path));
        let passphrase = cx.new(|cx| {
            TextInput::new("Ask when needed", 7, cx)
                .masked()
                .with_text(&passphrase)
        });

        let mut subscriptions = Vec::new();
        for input in [
            &label,
            &hostname,
            &port,
            &username,
            &group,
            &password,
            &key_path,
            &passphrase,
        ] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::Submit = event {
                        this.save(false, window, cx);
                    }
                },
            ));
        }
        let first = if host.is_some() { &label } else { &hostname };
        window.focus(&first.read(cx).focus_handle(cx));

        Self {
            store,
            id: h.map(|h| h.id),
            focus: cx.focus_handle(),
            label,
            hostname,
            port,
            username,
            group,
            password,
            key_path,
            passphrase,
            auth,
            confirm_delete: false,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn host_id(&self) -> Option<Uuid> {
        self.id
    }

    fn build(&self, cx: &Context<Self>) -> Result<Host, String> {
        let hostname = self.hostname.read(cx).text().trim().to_string();
        if hostname.is_empty() {
            return Err("Enter a hostname or IP address".into());
        }
        if hostname.contains(char::is_whitespace) {
            return Err("The hostname cannot contain spaces".into());
        }
        let port_text = self.port.read(cx).text().trim().to_string();
        let port = if port_text.is_empty() {
            22
        } else {
            port_text
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or("Port must be a number between 1 and 65535")?
        };
        let optional = |input: &Entity<TextInput>| {
            let secret = input.read(cx).secret();
            (!secret.is_empty()).then_some(secret)
        };
        let auth = match self.auth {
            AuthKind::Auto => Auth::Auto,
            AuthKind::Password => Auth::Password {
                password: optional(&self.password),
            },
            AuthKind::Key => {
                let path = self.key_path.read(cx).text().trim().to_string();
                if path.is_empty() {
                    return Err("Choose a private key file".into());
                }
                Auth::Key {
                    path,
                    passphrase: optional(&self.passphrase),
                }
            }
        };
        Ok(Host {
            id: self.id.unwrap_or_else(Uuid::new_v4),
            label: self.label.read(cx).text().trim().to_string(),
            group: self.group.read(cx).text().trim().to_string(),
            hostname,
            port,
            username: self.username.read(cx).text().trim().to_string(),
            auth,
            // Read from the store, not the copy we opened with: a session may have
            // detected the system while the editor was open.
            os: self.id.and_then(|id| {
                self.store
                    .read(cx)
                    .vault
                    .data
                    .hosts
                    .iter()
                    .find(|h| h.id == id)
                    .and_then(|h| h.os.clone())
            }),
        })
    }

    fn save(&mut self, connect: bool, _: &mut Window, cx: &mut Context<Self>) {
        let host = match self.build(cx) {
            Ok(host) => host,
            Err(err) => {
                self.error = Some(err);
                cx.notify();
                return;
            }
        };
        let saved = self
            .store
            .update(cx, |store, cx| store.save_host(host.clone(), cx));
        if saved {
            cx.emit(if connect {
                EditorEvent::Connect(host)
            } else {
                EditorEvent::Closed
            });
        } else {
            self.error = self.store.read(cx).error.clone();
            cx.notify();
        }
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.id else { return };
        if !self.confirm_delete {
            self.confirm_delete = true;
            cx.notify();
            return;
        }
        if self.store.update(cx, |store, cx| store.delete_host(id, cx)) {
            cx.emit(EditorEvent::Closed);
        }
    }

    fn browse_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select private key".into()),
        });
        let input = self.key_path.clone();
        cx.spawn_in(window, async move |_, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(path) = paths.into_iter().next()
            {
                let home = std::env::home_dir();
                let shown = match home.as_ref().and_then(|h| path.strip_prefix(h).ok()) {
                    Some(rest) => format!("~/{}", rest.display()),
                    None => path.display().to_string(),
                };
                input
                    .update(cx, |input, cx| input.set_text(&shown, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn segment(
        &self,
        kind: AuthKind,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let active = self.auth == kind;
        div()
            .id(label)
            .flex_1()
            .h(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .map(|d| {
                if active {
                    d.bg(Palette::surface_hover())
                        .text_color(Palette::text())
                        .shadow_sm()
                } else {
                    d.text_color(Palette::text_muted())
                        .hover(|s| s.text_color(Palette::text()))
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.auth = kind;
                this.error = None;
                cx.notify();
            }))
            .child(label)
    }

    fn on_close(&mut self, _: &CloseEditor, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(EditorEvent::Closed);
    }

    fn on_next(&mut self, _: &FocusNext, window: &mut Window, _: &mut Context<Self>) {
        window.focus_next();
    }

    fn on_prev(&mut self, _: &FocusPrev, window: &mut Window, _: &mut Context<Self>) {
        window.focus_prev();
    }
}

impl Render for HostEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self.id.is_some();
        let auth_fields = match self.auth {
            AuthKind::Auto => div().child(hint(
                "Tries your ssh-agent, then id_ed25519, id_ecdsa and id_rsa in ~/.ssh, then asks for a password.",
            )),
            AuthKind::Password => div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(field("Password", self.password.clone()))
                .child(hint("Leave empty to be asked when connecting.")),
            AuthKind::Key => div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(field(
                    "Private key",
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(div().flex_1().font_family(MONO_FONT).child(self.key_path.clone()))
                        .child(
                            button("browse", "Browse", Tone::Secondary)
                                .h(px(34.))
                                .on_click(cx.listener(|this, _, window, cx| this.browse_key(window, cx))),
                        ),
                ))
                .child(field("Passphrase", self.passphrase.clone())),
        };

        let section = |title: &'static str| {
            div()
                .pt(px(4.))
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(Palette::text_faint())
                .child(title)
        };

        div()
            .id("host-editor")
            .key_context("Editor")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_prev))
            .occlude()
            .w(px(380.))
            .h_full()
            .flex()
            .flex_col()
            .flex_none()
            .bg(Palette::sidebar())
            .border_l_1()
            .border_color(Palette::border())
            .child(
                div()
                    .h(px(56.))
                    .px(px(20.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(Palette::border())
                    .child(super::title(if editing { "Edit host" } else { "New host" }))
                    .child(
                        icon_button("close-editor", Icon::X)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Closed))),
                    ),
            )
            .child(
                div()
                    .id("editor-body")
                    .flex_1()
                    .overflow_y_scroll()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(section("CONNECTION"))
                    .child(field("Label", self.label.clone()))
                    .child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .child(field("Hostname", self.hostname.clone())),
                            )
                            .child(div().w(px(84.)).child(field("Port", self.port.clone()))),
                    )
                    .child(field("Username", self.username.clone()))
                    .child(field("Group", self.group.clone()))
                    .child(div().h(px(6.)))
                    .child(section("AUTHENTICATION"))
                    .child(
                        div()
                            .p(px(3.))
                            .flex()
                            .gap(px(2.))
                            .rounded(px(7.))
                            .bg(Palette::field())
                            .border_1()
                            .border_color(Palette::border())
                            .child(self.segment(AuthKind::Auto, "Automatic", cx))
                            .child(self.segment(AuthKind::Password, "Password", cx))
                            .child(self.segment(AuthKind::Key, "Key file", cx)),
                    )
                    .child(auth_fields)
                    .when_some(self.error.clone(), |d, e| d.child(error_text(e))),
            )
            .child(
                div()
                    .px(px(20.))
                    .py(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(Palette::border())
                    .when(editing, |d| {
                        d.child(
                            button(
                                "delete-host",
                                if self.confirm_delete {
                                    "Confirm delete"
                                } else {
                                    "Delete"
                                },
                                Tone::Danger,
                            )
                            .px(px(10.))
                            .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        button("save-host", "Save", Tone::Secondary).on_click(
                            cx.listener(|this, _, window, cx| this.save(false, window, cx)),
                        ),
                    )
                    .child(
                        button("save-connect", "Save & connect", Tone::Primary).on_click(
                            cx.listener(|this, _, window, cx| this.save(true, window, cx)),
                        ),
                    ),
            )
    }
}
