//! The keychain: SSH keys stored in the vault.

use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use uuid::Uuid;

use super::auth::home_relative;
use super::hosts::Store;
use super::input::{InputEvent, TextInput};
use super::{
    Tone, body, button, choice_list, choice_row, error_text, field, hint, icon, icon_button,
    mono_box, page_header, section_label, side_panel,
};
use crate::assets::Icon;
use crate::keys::{self, Discovered, ImportError, KeyType};
use crate::theme::{MONO_FONT, Palette};
use crate::vault::Host;

pub enum KeychainEvent {
    /// Connect to `host` and add the key to its authorized_keys.
    Push {
        host: Host,
        key: Uuid,
        public: String,
        use_after: bool,
    },
}

#[derive(Clone, PartialEq)]
enum Mode {
    Closed,
    Generate { kind: KeyType, busy: bool },
    Import { needs_passphrase: bool },
    Detail { id: Uuid, confirm_delete: bool, picking_host: bool, use_after: bool },
}

pub struct KeychainPage {
    store: Entity<Store>,
    focus: FocusHandle,
    mode: Mode,
    name: Entity<TextInput>,
    comment: Entity<TextInput>,
    path: Entity<TextInput>,
    passphrase: Entity<TextInput>,
    discovered: Vec<Discovered>,
    error: Option<String>,
    message: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<KeychainEvent> for KeychainPage {}

impl Focusable for KeychainPage {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

fn default_comment() -> String {
    let user = std::env::var("USER").unwrap_or_default();
    let host = std::fs::read_to_string("/etc/hostname")
        .map(|h| h.trim().to_string())
        .unwrap_or_default();
    match (user.is_empty(), host.is_empty()) {
        (false, false) => format!("{user}@{host}"),
        (false, true) => user,
        _ => "tern".into(),
    }
}

pub fn format_date(unix: u64) -> String {
    if unix == 0 {
        return "Unknown".into();
    }
    // Civil date from days since 1970 (Howard Hinnant's algorithm).
    let days = (unix / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year}-{month:02}-{day:02}")
}

impl KeychainPage {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| TextInput::new("Laptop", 1, cx));
        let comment = cx.new(|cx| TextInput::new("you@machine", 2, cx));
        let path = cx.new(|cx| TextInput::new("~/.ssh/id_ed25519", 2, cx));
        let passphrase = cx.new(|cx| TextInput::new("", 3, cx).masked());
        let mut subscriptions = vec![cx.observe(&store, |_, _, cx| cx.notify())];
        for input in [&name, &comment, &path, &passphrase] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::Submit = event {
                        this.submit(window, cx);
                    }
                },
            ));
        }
        let mut page = Self {
            store,
            focus: cx.focus_handle(),
            mode: Mode::Closed,
            name,
            comment,
            path,
            passphrase,
            discovered: Vec::new(),
            error: None,
            message: None,
            _subscriptions: subscriptions,
        };
        page.refresh(cx);
        page
    }

    /// Looks for new keys in ~/.ssh. Called whenever the page is shown.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let known: Vec<String> = self
            .store
            .read(cx)
            .vault
            .data
            .keys
            .iter()
            .map(|k| k.public.clone())
            .collect();
        self.discovered = keys::discover(&known);
        cx.notify();
    }

    fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.message = None;
        for input in [&self.name, &self.comment, &self.path, &self.passphrase] {
            input.update(cx, |i, cx| i.clear(cx));
        }
        match &mode {
            Mode::Generate { .. } => {
                self.comment
                    .update(cx, |i, cx| i.set_text(&default_comment(), cx));
                window.focus(&self.name.read(cx).focus_handle(cx));
            }
            Mode::Import { .. } => window.focus(&self.path.read(cx).focus_handle(cx)),
            Mode::Detail { id, .. } => {
                if let Some(key) = self.store.read(cx).vault.data.key(*id) {
                    let name = key.name.clone();
                    self.name.update(cx, |i, cx| i.set_text(&name, cx));
                }
                window.focus(&self.focus);
            }
            Mode::Closed => window.focus(&self.focus),
        }
        self.mode = mode;
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.mode {
            Mode::Generate { busy: false, .. } => self.generate(window, cx),
            Mode::Import { .. } => self.import(window, cx),
            Mode::Detail { .. } => self.rename(cx),
            _ => {}
        }
    }

    fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Generate { kind, .. } = self.mode else { return };
        let name = self.name.read(cx).text().trim().to_string();
        let name = if name.is_empty() {
            format!("{} key", kind.label())
        } else {
            name
        };
        let comment = self.comment.read(cx).text().trim().to_string();
        self.mode = Mode::Generate { kind, busy: true };
        self.error = None;
        cx.notify();

        let task = cx.background_spawn(async move {
            let key = keys::generate(kind, &comment)?;
            keys::entry(&name, &key)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(entry) => {
                    let id = entry.id;
                    if this.store.update(cx, |s, cx| s.save_key(entry, cx)) {
                        this.open_detail(id, window, cx);
                        this.message = Some("Key generated".into());
                    } else {
                        this.mode = Mode::Generate { kind, busy: false };
                        this.error = this.store.read(cx).error.clone();
                    }
                }
                Err(err) => {
                    this.mode = Mode::Generate { kind, busy: false };
                    this.error = Some(format!("Could not generate the key: {err:#}"));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path_text = self.path.read(cx).text().trim().to_string();
        if path_text.is_empty() {
            self.error = Some("Choose a private key file".into());
            cx.notify();
            return;
        }
        let path = crate::ssh::expand_home(&path_text);
        let passphrase = self.passphrase.read(cx).secret();
        let text = match keys::read_file(&path) {
            Ok(text) => text,
            Err(err) => {
                self.error = Some(format!("{err:#}"));
                cx.notify();
                return;
            }
        };
        let key = match keys::parse(&text, Some(passphrase.as_str())) {
            Ok(key) => key,
            Err(err) => {
                if let ImportError::NeedsPassphrase { .. } = err {
                    self.mode = Mode::Import { needs_passphrase: true };
                    window.focus(&self.passphrase.read(cx).focus_handle(cx));
                }
                self.error = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        let public = key.public_key().to_openssh().unwrap_or_default();
        let data = &self.store.read(cx).vault.data;
        if let Some(existing) = data.keys.iter().find(|k| {
            keys::fingerprint(&k.public) == keys::fingerprint(&public)
        }) {
            self.error = Some(format!("This key is already in your keychain as “{}”", existing.name));
            cx.notify();
            return;
        }
        let mut name = self.name.read(cx).text().trim().to_string();
        if name.is_empty() {
            name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Imported key".into());
        }
        match keys::entry(&name, &key) {
            Ok(entry) => {
                let id = entry.id;
                if self.store.update(cx, |s, cx| s.save_key(entry, cx)) {
                    self.refresh(cx);
                    self.open_detail(id, window, cx);
                    self.message = Some("Key imported. The original file was left as it is.".into());
                } else {
                    self.error = self.store.read(cx).error.clone();
                }
            }
            Err(err) => self.error = Some(format!("{err:#}")),
        }
        cx.notify();
    }

    fn import_discovered(&mut self, path: std::path::PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(Mode::Import { needs_passphrase: false }, window, cx);
        let shown = home_relative(&path);
        self.path.update(cx, |i, cx| i.set_text(&shown, cx));
        self.import(window, cx);
    }

    fn open_detail(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(
            Mode::Detail {
                id,
                confirm_delete: false,
                picking_host: false,
                use_after: true,
            },
            window,
            cx,
        );
    }

    fn rename(&mut self, cx: &mut Context<Self>) {
        let Mode::Detail { id, .. } = self.mode else { return };
        let name = self.name.read(cx).text().trim().to_string();
        if name.is_empty() {
            self.error = Some("Give the key a name".into());
            cx.notify();
            return;
        }
        let Some(mut key) = self.store.read(cx).vault.data.key(id).cloned() else { return };
        if key.name == name {
            return;
        }
        key.name = name;
        if self.store.update(cx, |s, cx| s.save_key(key, cx)) {
            self.message = Some("Renamed".into());
            self.error = None;
        }
        cx.notify();
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Detail { id, .. } = self.mode else { return };
        let Some(key) = self.store.read(cx).vault.data.key(id).cloned() else { return };
        let passphrase = self.passphrase.read(cx).secret();
        let dir = std::env::home_dir()
            .map(|h| h.join(".ssh"))
            .filter(|p| p.is_dir())
            .or_else(std::env::home_dir)
            .unwrap_or_else(|| "/".into());
        let suggested: String = key
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let suggested = format!("id_{}", suggested.to_lowercase());
        let target = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = target.await else { return };
            let result = keys::export_private(&key, Some(passphrase.as_str()))
                .and_then(|private| keys::write_key_files(&path, &private, &key.public));
            this.update(cx, |this, cx| {
                match result {
                    Ok(pub_path) => {
                        this.error = None;
                        this.message = Some(format!(
                            "Saved {} and {}",
                            home_relative(&path),
                            pub_path.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        this.passphrase.update(cx, |i, cx| i.clear(cx));
                    }
                    Err(err) => this.error = Some(format!("{err:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Detail { id, confirm_delete, picking_host, use_after } = self.mode else { return };
        if !confirm_delete {
            self.mode = Mode::Detail { id, confirm_delete: true, picking_host, use_after };
            cx.notify();
            return;
        }
        if self.store.update(cx, |s, cx| s.delete_key(id, cx)) {
            self.set_mode(Mode::Closed, window, cx);
            self.refresh(cx);
        }
    }

    fn render_row(&self, key: &crate::vault::KeyEntry, selected: bool, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let id = key.id;
        let public = key.public.clone();
        let fingerprint = keys::fingerprint(&key.public);
        let short = fingerprint
            .strip_prefix("SHA256:")
            .map(|f| format!("SHA256:{}…", &f[..f.len().min(12)]))
            .unwrap_or(fingerprint);
        let group = SharedString::from(format!("key-{id}"));
        div()
            .id(group.clone())
            .group(group.clone())
            .h(px(56.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(12.))
            .rounded(px(8.))
            .border_1()
            .cursor_pointer()
            .map(|d| {
                if selected {
                    d.bg(Palette::surface_hover()).border_color(Palette::border_strong())
                } else {
                    d.bg(Palette::surface())
                        .border_color(Palette::border())
                        .hover(|s| s.bg(Palette::surface_hover()).border_color(Palette::border_strong()))
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| this.open_detail(id, window, cx)))
            .child(super::badge(Icon::Key, Palette::accent()).size(px(32.)))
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
                            .truncate()
                            .child(key.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .text_size(px(12.))
                            .text_color(Palette::text_faint())
                            .child(key.algorithm.clone())
                            .child(div().font_family(MONO_FONT).truncate().child(short)),
                    ),
            )
            .child(
                icon_button(SharedString::from(format!("copy-pub-{id}")), Icon::Copy)
                    .invisible()
                    .group_hover(group, |s| s.visible())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(public.clone()));
                        this.message = Some("Public key copied".into());
                        cx.notify();
                    })),
            )
    }

    fn render_panel(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let footer = || {
            div()
                .px(px(20.))
                .py(px(14.))
                .flex()
                .items_center()
                .gap(px(8.))
                .border_t_1()
                .border_color(Palette::border())
        };
        let body_box = || {
            div()
                .id("keychain-panel-body")
                .flex_1()
                .overflow_y_scroll()
                .p(px(20.))
                .flex()
                .flex_col()
                .gap(px(14.))
        };
        let close = icon_button("close-key-panel", Icon::X).on_click(
            cx.listener(|this, _, window, cx| this.set_mode(Mode::Closed, window, cx)),
        );
        let status = |d: gpui::Stateful<gpui::Div>| {
            d.when_some(self.error.clone(), |d, e| d.child(error_text(e)))
                .when_some(self.message.clone(), |d, m| {
                    d.child(div().text_size(px(12.5)).text_color(Palette::accent()).child(m))
                })
        };

        let element = match self.mode.clone() {
            Mode::Closed => return None,
            Mode::Generate { kind, busy } => {
                let (panel, header) = side_panel("key-generate", "Generate key");
                let types = choice_list().children(KeyType::ALL.into_iter().map(|t| {
                    choice_row(
                        SharedString::from(format!("type-{}", t.label())),
                        Icon::Key,
                        t.label(),
                        None,
                        t == kind,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Mode::Generate { busy: false, .. } = this.mode {
                            this.mode = Mode::Generate { kind: t, busy: false };
                            cx.notify();
                        }
                    }))
                }));
                panel
                    .child(header.child(close))
                    .child(status(
                        body_box()
                            .child(field("Name", self.name.clone()))
                            .child(section_label("ALGORITHM"))
                            .child(types)
                            .child(hint(kind.hint()))
                            .child(field("Comment", self.comment.clone()))
                            .child(hint("Stored in the public key so you can recognise it on servers.")),
                    ))
                    .child(
                        footer().child(div().flex_1()).child(
                            button(
                                "do-generate",
                                if busy { "Generating…" } else { "Generate" },
                                Tone::Primary,
                            )
                            .when(busy, |b| b.opacity(0.6))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Mode::Generate { busy: false, .. } = this.mode {
                                    this.generate(window, cx);
                                }
                            })),
                        ),
                    )
                    .into_any_element()
            }
            Mode::Import { needs_passphrase } => {
                let (panel, header) = side_panel("key-import", "Import key");
                panel
                    .child(header.child(close))
                    .child(status(
                        body_box()
                            .child(field(
                                "Private key file",
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(div().flex_1().font_family(MONO_FONT).child(self.path.clone()))
                                    .child(
                                        button("import-browse", "Browse", Tone::Secondary)
                                            .h(px(34.))
                                            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                                    ),
                            ))
                            .when(needs_passphrase, |d| d.child(field("Passphrase", self.passphrase.clone())))
                            .child(field("Name", self.name.clone()))
                            .child(hint(
                                "Reads OpenSSH, PEM and PKCS#8 keys. The key is copied into your encrypted vault; the file is not changed.",
                            )),
                    ))
                    .child(
                        footer().child(div().flex_1()).child(
                            button("do-import", "Import", Tone::Primary)
                                .on_click(cx.listener(|this, _, window, cx| this.import(window, cx))),
                        ),
                    )
                    .into_any_element()
            }
            Mode::Detail { id, confirm_delete, picking_host, use_after } => {
                let data = &self.store.read(cx).vault.data;
                let key = data.key(id)?.clone();
                let (host_uses, identity_uses) = data.key_usage(id);
                let hosts: Vec<Host> = data.hosts.clone();
                let (panel, header) = side_panel("key-detail", key.name.clone());
                let fingerprint = keys::fingerprint(&key.public);
                let public = key.public.clone();

                let info = |label: &'static str, value: String| {
                    div()
                        .flex()
                        .justify_between()
                        .gap(px(12.))
                        .text_size(px(12.5))
                        .child(div().text_color(Palette::text_muted()).child(label))
                        .child(div().min_w_0().truncate().child(value))
                };

                let mut push = div().flex().flex_col().gap(px(10.)).child(section_label("INSTALL ON A SERVER"));
                if picking_host {
                    let mut list = choice_list();
                    for host in hosts.iter().cloned() {
                        let public = key.public.clone();
                        let address = host.address();
                        list = list.child(
                            choice_row(
                                SharedString::from(format!("push-{}", host.id)),
                                Icon::Server,
                                host.display_name().to_string(),
                                Some(address.into()),
                                false,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.emit(KeychainEvent::Push {
                                    host: host.clone(),
                                    key: id,
                                    public: public.clone(),
                                    use_after,
                                });
                                this.mode = Mode::Detail { id, confirm_delete: false, picking_host: false, use_after };
                                this.message = Some("Connecting… the result shows in the new tab.".into());
                                cx.notify();
                            })),
                        );
                    }
                    push = push
                        .child(body("Pick the server. Tern connects with the host's current login and adds the key to ~/.ssh/authorized_keys."))
                        .when(hosts.is_empty(), |d| d.child(hint("Add a host first.")))
                        .child(list)
                        .child(
                            choice_row(
                                "use-after",
                                Icon::Check,
                                "Log in with this key from then on",
                                Some("Updates the host, unless it uses an identity".into()),
                                use_after,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.mode = Mode::Detail { id, confirm_delete, picking_host, use_after: !use_after };
                                cx.notify();
                            })),
                        );
                } else {
                    push = push.child(
                        button("push-key", "Install on a server…", Tone::Secondary)
                            .child(icon(Icon::Send).size(px(14.)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.mode = Mode::Detail { id, confirm_delete, picking_host: true, use_after };
                                cx.notify();
                            })),
                    );
                }

                let usage = match (host_uses, identity_uses) {
                    (0, 0) => "Not used by any host or identity.".to_string(),
                    (h, i) => format!(
                        "Used by {h} host{} and {i} identit{}. They will fall back to automatic login.",
                        if h == 1 { "" } else { "s" },
                        if i == 1 { "y" } else { "ies" }
                    ),
                };

                panel
                    .key_context("Editor")
                    .child(header.child(close))
                    .child(status(
                        body_box()
                            .child(field(
                                "Name",
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(div().flex_1().child(self.name.clone()))
                                    .child(
                                        button("rename-key", "Rename", Tone::Secondary)
                                            .h(px(34.))
                                            .on_click(cx.listener(|this, _, _, cx| this.rename(cx))),
                                    ),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(info("Algorithm", key.algorithm.clone()))
                                    .child(info("Added", format_date(key.created))),
                            )
                            .child(section_label("FINGERPRINT"))
                            .child(mono_box(fingerprint))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(section_label("PUBLIC KEY"))
                                    .child(
                                        button("copy-public", "Copy", Tone::Ghost)
                                            .h(px(26.))
                                            .child(icon(Icon::Copy).size(px(14.)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(public.clone()));
                                                this.message = Some("Public key copied".into());
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(mono_box(key.public.clone()))
                            .child(push)
                            .child(section_label("EXPORT"))
                            .child(field("Passphrase for the exported file", self.passphrase.clone()))
                            .child(hint("Optional, but recommended. Writes the private key and a .pub file."))
                            .child(
                                button("export-key", "Save to file…", Tone::Secondary)
                                    .child(icon(Icon::Download).size(px(14.)))
                                    .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
                            )
                            .child(section_label("DELETE"))
                            .child(hint(usage)),
                    ))
                    .child(
                        footer().child(
                            button(
                                "delete-key",
                                if confirm_delete { "Confirm delete" } else { "Delete key" },
                                Tone::Danger,
                            )
                            .px(px(10.))
                            .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
                        ),
                    )
                    .into_any_element()
            }
        };
        Some(element)
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select private key".into()),
        });
        let input = self.path.clone();
        cx.spawn_in(window, async move |_, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(path) = paths.into_iter().next()
            {
                let shown = home_relative(&path);
                input.update(cx, |i, cx| i.set_text(&shown, cx)).ok();
            }
        })
        .detach();
    }
}

impl Render for KeychainPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let keys_list = self.store.read(cx).vault.data.keys.clone();
        let selected = match self.mode {
            Mode::Detail { id, .. } => Some(id),
            _ => None,
        };

        let header = page_header("Keychain", Some(keys_list.len()))
            .child(
                button("open-import", "Import", Tone::Secondary)
                    .child(icon(Icon::Upload).size(px(14.)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_mode(Mode::Import { needs_passphrase: false }, window, cx)
                    })),
            )
            .child(
                button("open-generate", "Generate key", Tone::Primary)
                    .child(icon(Icon::Plus).text_color(Palette::accent_text()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_mode(Mode::Generate { kind: KeyType::Ed25519, busy: false }, window, cx)
                    })),
            );

        let discovered = (!self.discovered.is_empty()).then(|| {
            let rows: Vec<_> = self
                .discovered
                .iter()
                .map(|d| {
                    let path = d.path.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(icon(Icon::Key).size(px(14.)))
                        .child(
                            div()
                                .flex_1()
                                .font_family(MONO_FONT)
                                .text_size(px(12.5))
                                .child(format!("~/.ssh/{}", d.name)),
                        )
                        .child(
                            button(SharedString::from(format!("found-{}", d.name)), "Import", Tone::Secondary)
                                .h(px(26.))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.import_discovered(path.clone(), window, cx)
                                })),
                        )
                })
                .collect();
            div()
                .p(px(14.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(Palette::border())
                .bg(Palette::sidebar())
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(Palette::text_muted())
                        .child("Found in ~/.ssh and not in your keychain"),
                )
                .children(rows)
        });

        let list = div()
            .id("key-list")
            .flex_1()
            .overflow_y_scroll()
            .px(px(28.))
            .pb(px(28.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .children(discovered)
            .when(keys_list.is_empty(), |d| {
                d.child(
                    div()
                        .pt(px(40.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.))
                        .child(super::badge(Icon::Key, Palette::text_muted()))
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("No keys yet"),
                        )
                        .child(body(
                            "Generate a new key or import one. Keys live in your encrypted vault and can be used by any host or identity.",
                        )),
                )
            })
            .children(
                keys_list
                    .iter()
                    .map(|k| self.render_row(k, selected == Some(k.id), cx))
                    .collect::<Vec<_>>(),
            );

        div()
            .track_focus(&self.focus)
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
                    .child(list),
            )
            .children(self.render_panel(cx))
    }
}
