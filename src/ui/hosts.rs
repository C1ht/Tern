use std::collections::{BTreeMap, HashSet};

use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    MouseButton, MouseDownEvent, Pixels, Point, SharedString, Subscription, Window, actions,
    anchored, deferred, div, prelude::*, px, svg,
};
use uuid::Uuid;

use super::auth::{AuthFields, AuthFieldsEvent};
use super::input::{InputEvent, TextInput};
use super::{
    Table, Tone, button, button_icon, chip, dialog, dialog_body, dialog_footer, dialog_header,
    empty_state, error_text, form, form_divider, form_row, format_ago, group_heading, icon,
    icon_button, inline_label, menu, menu_heading, menu_item, menu_separator, modal, mono,
    page_header, segment, segmented, status_dot, strong,
};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::vault::{Auth, Host, Identity, KeyEntry, Vault};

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
    /// Hosts with a live connection right now. Not saved.
    pub live: HashSet<Uuid>,
}

impl Store {
    pub fn new(vault: Vault) -> Self {
        Self {
            vault,
            error: None,
            live: HashSet::new(),
        }
    }

    pub fn save_host(&mut self, host: Host, cx: &mut Context<Self>) -> bool {
        let result = self.vault.save_host(host);
        self.finish(result, cx)
    }

    pub fn save_forward(&mut self, forward: crate::vault::Forward, cx: &mut Context<Self>) -> bool {
        let result = self.vault.upsert_forward(forward);
        self.finish(result, cx)
    }

    pub fn delete_forward(&mut self, id: Uuid, cx: &mut Context<Self>) -> bool {
        let result = self.vault.remove_forward(id);
        self.finish(result, cx)
    }

    pub fn save_snippet(&mut self, snippet: crate::vault::Snippet, cx: &mut Context<Self>) -> bool {
        let result = self.vault.upsert_snippet(snippet);
        self.finish(result, cx)
    }

    pub fn delete_snippet(&mut self, id: Uuid, cx: &mut Context<Self>) -> bool {
        let result = self.vault.remove_snippet(id);
        self.finish(result, cx)
    }

    pub fn save_key(&mut self, key: KeyEntry, cx: &mut Context<Self>) -> bool {
        let result = self.vault.upsert_key(key);
        self.finish(result, cx)
    }

    pub fn delete_key(&mut self, id: Uuid, cx: &mut Context<Self>) -> bool {
        let result = self.vault.remove_key(id);
        self.finish(result, cx)
    }

    pub fn save_identity(&mut self, identity: Identity, cx: &mut Context<Self>) -> bool {
        let result = self.vault.upsert_identity(identity);
        self.finish(result, cx)
    }

    pub fn delete_identity(&mut self, id: Uuid, cx: &mut Context<Self>) -> bool {
        let result = self.vault.remove_identity(id);
        self.finish(result, cx)
    }

    pub fn merge_identity(&mut self, hosts: &[Uuid], label: String, cx: &mut Context<Self>) -> bool {
        let result = self.vault.merge_into_identity(hosts, label).map(|_| ());
        self.finish(result, cx)
    }

    /// After a key was installed on a host, log in with it from then on.
    pub fn use_key_for_host(&mut self, host: Uuid, key: Uuid, cx: &mut Context<Self>) {
        let Some(mut updated) = self.vault.data.host(host).cloned() else {
            return;
        };
        if updated.identity.is_some() {
            return;
        }
        updated.auth = Auth::Keychain { key };
        self.save_host(updated, cx);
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

    pub fn mark_connected(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let result = self.vault.mark_connected(id, now);
        self.finish(result, cx);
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
    /// Connect and open the file browser.
    OpenFiles(Host),
}

/// The right-click menu of a host.
struct HostMenu {
    host: Host,
    position: Point<Pixels>,
    confirm_delete: bool,
}

#[derive(Clone, Copy)]
enum MenuAction {
    Connect,
    Files,
    Edit,
    Duplicate,
    CopyAddress,
    Delete,
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    List,
    Grid,
}

const TABLE: Table = Table {
    widths: &[0.22, 0.28, 0.2, 0.14, 0.16],
};

pub struct HostsPage {
    store: Entity<Store>,
    focus: FocusHandle,
    search: Entity<TextInput>,
    editor: Option<Entity<HostEditor>>,
    menu: Option<HostMenu>,
    group: Option<String>,
    view: View,
    collapsed: HashSet<String>,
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
        let search = cx.new(|cx| TextInput::new("Filter", 0, cx).filled());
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
            group: None,
            view: View::List,
            collapsed: HashSet::new(),
            _subscriptions: subscriptions,
        }
    }

    /// Shows only the hosts of one group, or all of them.
    pub fn set_group(&mut self, group: Option<String>, cx: &mut Context<Self>) {
        self.group = group;
        cx.notify();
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

    fn open_menu(&mut self, host: Host, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = Some(HostMenu {
            host,
            position,
            confirm_delete: false,
        });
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
            MenuAction::Files => cx.emit(HostsEvent::OpenFiles(host)),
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
        if self.editor.is_none() {
            window.focus(&self.focus);
        }
        cx.notify();
    }

    fn render_menu(&self, menu_state: &HostMenu, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |id: &'static str, label: &'static str, keys: Option<&'static str>, action: MenuAction| {
            menu_item(id, label, keys, matches!(action, MenuAction::Delete)).on_click(cx.listener(
                move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.run_menu_action(action, window, cx);
                },
            ))
        };

        let panel = menu("host-menu")
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }))
            .child(menu_heading(menu_state.host.display_name().to_string()))
            .child(item("menu-connect", "Connect", None, MenuAction::Connect))
            .child(item("menu-files", "Browse Files", None, MenuAction::Files))
            .child(menu_separator())
            .child(item("menu-edit", "Edit…", None, MenuAction::Edit))
            .child(item("menu-duplicate", "Duplicate", None, MenuAction::Duplicate))
            .child(item("menu-copy", "Copy Address", None, MenuAction::CopyAddress))
            .child(menu_separator())
            .child(item(
                "menu-delete",
                if menu_state.confirm_delete {
                    "Click Again to Delete"
                } else {
                    "Delete…"
                },
                None,
                MenuAction::Delete,
            ));

        // A transparent layer over the window, so clicking away only closes the menu.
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
                        .position(menu_state.position)
                        .snap_to_window_with_margin(px(8.))
                        .child(panel),
                ),
        )
        .with_priority(1)
    }

    /// Opens the editor for a saved host, as from its menu.
    pub fn edit_host(&mut self, id: uuid::Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.store.read(cx).vault.data.host(id).cloned();
        if host.is_some() {
            self.open_editor(host, window, cx);
        }
    }

    /// Opens the new host form filled in with a draft, as from Quick Connect.
    pub fn new_host_from(&mut self, draft: Host, window: &mut Window, cx: &mut Context<Self>) {
        self.open_editor(Some(draft), window, cx);
        if let Some(editor) = &self.editor {
            editor.update(cx, |e, cx| {
                e.id = None;
                // Start where there is still something to fill in.
                let next = if e.hostname.read(cx).text().is_empty() { &e.hostname } else { &e.username };
                window.focus(&next.read(cx).focus_handle(cx));
            });
        }
    }

    fn open_editor(&mut self, host: Option<Host>, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let group = if host.is_none() { self.group.clone() } else { None };
        let editor = cx.new(|cx| HostEditor::new(store, host, group, window, cx));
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

    /// The OS logo of a host in a tinted tile, or a server icon.
    pub(crate) fn tile(host: &Host, size: f32) -> gpui::Div {
        let logo = host.os.as_deref().and_then(crate::os::logo);
        let (tint, glyph) = match &logo {
            Some(logo) => (logo.tint, svg().path(logo.path)),
            None => (Palette::accent(), svg().path(Icon::Server.path())),
        };
        let mut soft = tint;
        soft.a = if crate::theme::is_light() { 0.11 } else { 0.16 };
        div()
            .size(px(size))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(size * 0.28))
            .bg(soft)
            .child(glyph.size(px(size * 0.5)).text_color(tint))
    }

    fn status_text(&self, host: &Host, live: bool) -> gpui::Div {
        if live {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(Palette::success())
                .font_weight(FontWeight::MEDIUM)
                .child("Connected")
        } else {
            div().child(match host.last_connected {
                Some(when) => format_ago(when),
                None => "Never".into(),
            })
        }
    }

    fn render_row(&self, host: &Host, live: bool, sign_in: String, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let group_id = SharedString::from(format!("host-{}", host.id));
        let connect = host.clone();
        let edit = host.clone();
        let menu_host = host.clone();
        let logo = host.os.as_deref().and_then(crate::os::logo);
        let auth_icon = if host.identity.is_some() {
            Icon::User
        } else {
            match host.auth {
                Auth::Key { .. } | Auth::Keychain { .. } => Icon::Key,
                Auth::Password { .. } => Icon::Lock,
                Auth::Auto => Icon::Sparkle,
            }
        };

        let cells = vec![
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .min_w_0()
                .child(status_dot(live))
                .child(strong(host.display_name().to_string()))
                .into_any_element(),
            mono(host.address()).text_color(Palette::text_secondary()).into_any_element(),
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .min_w_0()
                .child(icon(auth_icon).size(px(14.)))
                .child(div().min_w_0().truncate().child(sign_in))
                .into_any_element(),
            match logo {
                Some(logo) => div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .min_w_0()
                    .child(svg().path(logo.path).size(px(14.)).flex_none().text_color(logo.tint))
                    .child(div().min_w_0().truncate().child(logo.name))
                    .into_any_element(),
                None => div().text_color(Palette::text_faint()).child("—").into_any_element(),
            },
            div()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(self.status_text(host, live))
                .child(div().flex_1())
                .child(
                    icon_button(SharedString::from(format!("edit-{}", host.id)), Icon::Pencil)
                        .size(px(24.))
                        .invisible()
                        .group_hover(group_id.clone(), |s| s.visible())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_editor(Some(edit.clone()), window, cx);
                        })),
                )
                .into_any_element(),
        ];

        TABLE
            .row(group_id.clone(), cells, false)
            .group(group_id)
            .cursor_pointer()
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HostsEvent::Connect(connect.clone()))))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(menu_host.clone(), event.position, window, cx);
                }),
            )
    }

    fn render_card(&self, host: &Host, live: bool, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let connect = host.clone();
        let menu_host = host.clone();
        let tag = if host.group.trim().is_empty() {
            host.os
                .as_deref()
                .and_then(crate::os::logo)
                .map(|l| l.name.to_string())
        } else {
            Some(host.group.trim().to_string())
        };
        div()
            .id(SharedString::from(format!("card-{}", host.id)))
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .rounded(px(12.))
            .bg(Palette::surface())
            .border_1()
            .border_color(Palette::border())
            .cursor_pointer()
            .hover(|s| s.border_color(Palette::border_strong()))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HostsEvent::Connect(connect.clone()))))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(menu_host.clone(), event.position, window, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(Self::tile(host, 32.))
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
                    .child(div().flex_1())
                    .when(live, |d| d.child(status_dot(true)))
                    .child(self.status_text(host, live)),
            )
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> gpui::Div {
        let option = |id: &'static str, glyph: Icon, heading: &'static str, text: &'static str| {
            div()
                .id(id)
                .w(px(232.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(16.))
                .rounded(px(12.))
                .bg(Palette::surface())
                .border_1()
                .border_color(Palette::border())
                .cursor_pointer()
                .hover(|s| s.border_color(Palette::border_strong()))
                .child(super::badge(glyph, Palette::accent()).size(px(32.)).mb(px(10.)))
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(Palette::text())
                        .child(heading),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(18.))
                        .text_color(Palette::text_muted())
                        .child(text),
                )
        };
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Palette::text())
                            .child("Add your first host"),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(Palette::text_muted())
                            .child("Hosts, keys and logins live in one encrypted vault on this device."),
                    )
                    .child(
                        div()
                            .pt(px(20.))
                            .flex()
                            .gap(px(12.))
                            .child(
                                option(
                                    "empty-new",
                                    Icon::Plus,
                                    "New host",
                                    "Enter an address and choose how to sign in.",
                                )
                                .on_click(cx.listener(|this, _, window, cx| this.open_editor(None, window, cx))),
                            )
                            .child(option(
                                "empty-keys",
                                Icon::Key,
                                "Bring your keys",
                                "Import keys from ~/.ssh or generate new ones on the Keychain page.",
                            )),
                    ),
            )
    }
}

impl Render for HostsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).text().trim().to_lowercase();
        let store = self.store.read(cx);
        let data = &store.vault.data;
        let live = store.live.clone();
        let save_error = store.error.clone();
        let group_filter = self.group.clone();

        let in_view: Vec<&Host> = data
            .hosts
            .iter()
            .filter(|h| group_filter.as_deref().is_none_or(|g| h.group.trim() == g))
            .collect();
        let total = in_view.len();
        let vault_empty = data.hosts.is_empty();

        let mut groups: BTreeMap<(bool, String), Vec<(Host, String)>> = BTreeMap::new();
        for host in in_view {
            let haystack = format!(
                "{} {} {} {} {}",
                host.label,
                host.hostname,
                host.username,
                host.group,
                host.os.as_deref().unwrap_or_default()
            )
            .to_lowercase();
            if query.is_empty() || haystack.contains(&query) {
                let group = host.group.trim().to_string();
                let sign_in = match host.identity.and_then(|id| data.identity(id)) {
                    Some(identity) => identity.display_name().to_string(),
                    None => data.describe(&host.auth),
                };
                // Ungrouped hosts go last.
                groups
                    .entry((group.is_empty(), group))
                    .or_default()
                    .push((host.clone(), sign_in));
            }
        }
        for hosts in groups.values_mut() {
            hosts.sort_by_key(|(h, _)| h.display_name().to_lowercase());
        }
        let shown: usize = groups.values().map(Vec::len).sum();
        // Group headings help only when some hosts have a group and no group is picked.
        let heading_needed = group_filter.is_none() && groups.keys().any(|(ungrouped, _)| !ungrouped);

        let view = self.view;
        let header = page_header(
            group_filter.clone().unwrap_or_else(|| "All Hosts".into()),
            Some(total.to_string()),
        )
        .when(!vault_empty, |d| {
            d.child(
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
            .child(
                segmented()
                    .child(
                        segment("view-grid", "", view == View::Grid)
                            .flex_none()
                            .w(px(30.))
                            .px(px(0.))
                            .child(icon(Icon::Grid).size(px(15.)).text_color(Palette::text()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.view = View::Grid;
                                cx.notify();
                            })),
                    )
                    .child(
                        segment("view-list", "", view == View::List)
                            .flex_none()
                            .w(px(30.))
                            .px(px(0.))
                            .child(icon(Icon::List).size(px(15.)).text_color(Palette::text()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.view = View::List;
                                cx.notify();
                            })),
                    ),
            )
        })
        .child(
            button("new-host", "New Host", Tone::Primary)
                .child(button_icon(Icon::Plus, Tone::Primary))
                .on_click(cx.listener(|this, _, window, cx| this.open_editor(None, window, cx))),
        );

        // Lay cards out in as many columns as fit, at least 250 px each.
        let content_width = f32::from(window.viewport_size().width) - 232. - 56.;
        let columns = ((content_width + 12.) / 262.).floor().clamp(1., 6.) as u16;

        let mut sections = Vec::new();
        for ((_, group), hosts) in groups {
            let name = if group.is_empty() { "Ungrouped".to_string() } else { group.clone() };
            let collapsed = self.collapsed.contains(&group);
            let mut section = div().flex().flex_col().gap(px(8.));
            if heading_needed {
                let toggle = group.clone();
                section = section.child(
                    group_heading(SharedString::from(format!("heading-{name}")), name.clone(), hosts.len(), collapsed)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.collapsed.remove(&toggle) {
                                this.collapsed.insert(toggle.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            if !collapsed || !heading_needed {
                section = match view {
                    View::List => section.child(
                        div()
                            .flex()
                            .flex_col()
                            .child(TABLE.header(&["Name", "Address", "Sign in with", "System", "Last connected"]))
                            .children(
                                hosts
                                    .iter()
                                    .map(|(h, sign_in)| self.render_row(h, live.contains(&h.id), sign_in.clone(), cx))
                                    .collect::<Vec<_>>(),
                            ),
                    ),
                    View::Grid => section.child(
                        div().grid().grid_cols(columns).gap(px(12.)).children(
                            hosts
                                .iter()
                                .map(|(h, _)| self.render_card(h, live.contains(&h.id), cx))
                                .collect::<Vec<_>>(),
                        ),
                    ),
                };
            }
            sections.push(section);
        }

        let list = div()
            .id("host-list")
            .flex_1()
            .overflow_y_scroll()
            .px(px(28.))
            .pt(px(20.))
            .pb(px(28.))
            .flex()
            .flex_col()
            .gap(px(24.))
            .when(shown == 0 && !query.is_empty(), |d| {
                d.child(empty_state(
                    format!("Nothing matches “{query}”"),
                    "Search looks at names, addresses, user names, groups and systems.",
                ))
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
            .flex_col()
            .bg(Palette::app())
            .child(header)
            .when_some(save_error, |d, e| {
                d.child(div().px(px(28.)).pt(px(12.)).child(error_text(e)))
            })
            .map(|d| {
                if vault_empty {
                    d.child(self.render_empty(cx))
                } else {
                    d.child(list)
                }
            })
            .when_some(self.editor.clone(), |d, editor| {
                d.child(modal("host-editor-layer", window, editor))
            })
            .when_some(self.menu.as_ref().map(|m| self.render_menu(m, cx)), |d, menu| {
                d.child(menu)
            })
    }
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
    auth: Entity<AuthFields>,
    confirm_delete: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for HostEditor {}

impl HostEditor {
    fn new(
        store: Entity<Store>,
        host: Option<Host>,
        group: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let h = host.as_ref();
        let text = |f: fn(&Host) -> String| h.map(f).unwrap_or_default();

        let label = cx.new(|cx| {
            TextInput::new("web-01", 1, cx).with_text(&text(|h| h.label.clone()))
        });
        let hostname = cx.new(|cx| {
            TextInput::new("192.168.1.10 or example.com", 2, cx)
                .mono()
                .with_text(&text(|h| h.hostname.clone()))
        });
        let port = cx.new(|cx| {
            TextInput::new("22", 3, cx)
                .mono()
                .with_text(&h.map(|h| h.port.to_string()).unwrap_or_else(|| "22".into()))
        });
        let username = cx.new(|cx| {
            TextInput::new("root", 4, cx)
                .mono()
                .with_text(&text(|h| h.username.clone()))
        });
        let group = cx.new(|cx| {
            TextInput::new("Optional, such as Production", 5, cx)
                .with_text(&h.map(|h| h.group.clone()).or(group).unwrap_or_default())
        });
        let auth_store = store.clone();
        let auth = cx.new(|cx| {
            AuthFields::new(auth_store, h.map(|h| &h.auth), h.and_then(|h| h.identity), true, 6, cx)
        });

        let mut subscriptions = Vec::new();
        for input in [&label, &hostname, &port, &username, &group] {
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
        subscriptions.push(cx.subscribe_in(
            &auth,
            window,
            |this, _, _: &AuthFieldsEvent, window, cx| this.save(false, window, cx),
        ));
        subscriptions.push(cx.observe(&auth, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&store, |_, _, cx| cx.notify()));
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
            return Err("The address cannot contain spaces".into());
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
        let data = &self.store.read(cx).vault.data;
        let fields = self.auth.read(cx);
        let identity = fields.login(cx)?;
        let auth = fields.build(cx)?;
        let saved = self.id.and_then(|id| data.host(id));
        Ok(Host {
            id: self.id.unwrap_or_else(Uuid::new_v4),
            label: self.label.read(cx).text().trim().to_string(),
            group: self.group.read(cx).text().trim().to_string(),
            hostname,
            port,
            username: self.username.read(cx).text().trim().to_string(),
            auth,
            identity,
            // Read from the store, not the copy we opened with: a session may have
            // detected the system while the editor was open.
            os: saved.and_then(|h| h.os.clone()),
            last_connected: saved.and_then(|h| h.last_connected),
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
            let host = self
                .store
                .read(cx)
                .vault
                .data
                .host(host.id)
                .cloned()
                .unwrap_or(host);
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
        let uses_login = self.auth.read(cx).uses_login();

        dialog(580.)
            .id("host-editor")
            .key_context("Editor")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_prev))
            .child(dialog_header(
                Icon::Server,
                Palette::accent(),
                if editing { "Edit Host" } else { "New Host" },
                Some(if editing {
                    "Changes apply the next time you connect.".into()
                } else {
                    "Saved in your encrypted vault on this device.".into()
                }),
            ))
            .child(
                dialog_body().child(
                    form()
                        .child(form_row("Name", self.label.clone()))
                        .child(form_row(
                            "Address",
                            div()
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(div().flex_1().min_w_0().child(self.hostname.clone()))
                                .child(inline_label("Port"))
                                .child(div().w(px(64.)).flex_none().child(self.port.clone())),
                        ))
                        .when(!uses_login, |d| d.child(form_row("User", self.username.clone())))
                        .child(form_row("Group", self.group.clone()))
                        .child(form_divider())
                        .child(self.auth.clone())
                        .when_some(self.error.clone(), |d, e| {
                            d.child(super::form_note(error_text(e)))
                        }),
                ),
            )
            .child(
                dialog_footer()
                    .when(editing, |d| {
                        d.child(
                            button(
                                "delete-host",
                                if self.confirm_delete { "Click Again to Delete" } else { "Delete" },
                                Tone::Danger,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        button("cancel-host", "Cancel", Tone::Secondary)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Closed))),
                    )
                    .child(
                        button("save-connect", "Save and Connect", Tone::Secondary).on_click(
                            cx.listener(|this, _, window, cx| this.save(true, window, cx)),
                        ),
                    )
                    .child(
                        button("save-host", "Save", Tone::Primary).on_click(
                            cx.listener(|this, _, window, cx| this.save(false, window, cx)),
                        ),
                    ),
            )
    }
}
