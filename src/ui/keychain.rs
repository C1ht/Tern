//! The keychain: SSH keys and saved logins stored in the vault.

use std::collections::HashSet;

use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use uuid::Uuid;

use super::auth::{AuthFields, AuthFieldsEvent, home_relative};
use super::hosts::{CloseEditor, FocusNext, FocusPrev, Store};
use super::input::{InputEvent, TextInput};
use super::{
    Table, Tone, button, button_icon, callout, checkbox, choice_list, choice_row, dialog,
    dialog_body, dialog_footer, dialog_header, error_text, form, form_divider, form_note,
    form_row, format_date, group_heading, hint, icon, icon_button, modal, mono, mono_box,
    page_header, section_label, segment, segmented, strong, success_text,
};
use crate::assets::Icon;
use crate::keys::{self, Discovered, ImportError, KeyType};
use crate::theme::Palette;
use crate::vault::{Auth, Host, Identity};

pub enum KeychainEvent {
    /// Connect to `host` and add the key to its authorized_keys.
    Push {
        host: Host,
        key: Uuid,
        public: String,
        use_after: bool,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Family {
    Ed25519,
    Ecdsa,
    Rsa,
}

impl Family {
    fn sizes(self) -> &'static [(KeyType, &'static str)] {
        match self {
            Family::Ed25519 => &[(KeyType::Ed25519, "ED25519")],
            Family::Ecdsa => &[
                (KeyType::EcdsaP256, "P-256"),
                (KeyType::EcdsaP384, "P-384"),
                (KeyType::EcdsaP521, "P-521"),
            ],
            Family::Rsa => &[
                (KeyType::Rsa3072, "3072"),
                (KeyType::Rsa4096, "4096"),
                (KeyType::Rsa2048, "2048"),
            ],
        }
    }

    fn of(kind: KeyType) -> Self {
        match kind {
            KeyType::Ed25519 => Family::Ed25519,
            KeyType::EcdsaP256 | KeyType::EcdsaP384 | KeyType::EcdsaP521 => Family::Ecdsa,
            _ => Family::Rsa,
        }
    }
}

/// The saved login being edited in a dialog.
struct LoginEditor {
    id: Option<Uuid>,
    label: Entity<TextInput>,
    username: Entity<TextInput>,
    auth: Entity<AuthFields>,
    confirm_delete: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

enum Dialog {
    Generate { kind: KeyType, busy: bool },
    Import { needs_passphrase: bool },
    Login(LoginEditor),
}

/// What the key panel on the right is doing.
#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Info,
    Install { use_after: bool },
    Export,
    ConfirmDelete,
}

const KEYS_TABLE: Table = Table {
    widths: &[0.26, 0.16, 0.28, 0.14, 0.16],
};
const LOGINS_TABLE: Table = Table {
    widths: &[0.26, 0.2, 0.36, 0.18],
};

pub struct KeychainPage {
    store: Entity<Store>,
    focus: FocusHandle,
    dialog: Option<Dialog>,
    selected: Option<Uuid>,
    panel: Panel,
    collapsed: HashSet<&'static str>,
    key_name: Entity<TextInput>,
    comment: Entity<TextInput>,
    path: Entity<TextInput>,
    passphrase: Entity<TextInput>,
    rename: Entity<TextInput>,
    export_passphrase: Entity<TextInput>,
    discovered: Vec<Discovered>,
    /// Shown inside the open dialog.
    error: Option<String>,
    /// Shown in the key panel.
    panel_error: Option<String>,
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

fn short_fingerprint(public: &str) -> String {
    let fingerprint = keys::fingerprint(public);
    match fingerprint.strip_prefix("SHA256:") {
        Some(f) if f.len() > 10 => format!("SHA256:{}…{}", &f[..5], &f[f.len() - 4..]),
        _ => fingerprint,
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl KeychainPage {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let key_name = cx.new(|cx| TextInput::new("Work laptop", 1, cx));
        let comment = cx.new(|cx| TextInput::new("you@machine", 2, cx).mono());
        let path = cx.new(|cx| TextInput::new("~/.ssh/id_ed25519", 1, cx).mono());
        let passphrase = cx.new(|cx| TextInput::new("Needed to read this key", 2, cx).masked());
        let rename = cx.new(|cx| TextInput::new("Name", 1, cx));
        let export_passphrase =
            cx.new(|cx| TextInput::new("Optional, but recommended", 2, cx).masked());
        let mut subscriptions = vec![cx.observe(&store, |_, _, cx| cx.notify())];
        for input in [&key_name, &comment, &path, &passphrase] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::Submit = event {
                        this.submit_dialog(window, cx);
                    }
                },
            ));
        }
        subscriptions.push(cx.subscribe(&rename, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Submit = event {
                this.rename(cx);
            }
        }));
        subscriptions.push(cx.subscribe_in(
            &export_passphrase,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::Submit = event {
                    this.export(window, cx);
                }
            },
        ));
        let mut page = Self {
            store,
            focus: cx.focus_handle(),
            dialog: None,
            selected: None,
            panel: Panel::Info,
            collapsed: HashSet::new(),
            key_name,
            comment,
            path,
            passphrase,
            rename,
            export_passphrase,
            discovered: Vec::new(),
            error: None,
            panel_error: None,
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

    fn open_dialog(&mut self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        for input in [&self.key_name, &self.comment, &self.path, &self.passphrase] {
            input.update(cx, |i, cx| i.clear(cx));
        }
        match &dialog {
            Dialog::Generate { .. } => {
                self.comment
                    .update(cx, |i, cx| i.set_text(&default_comment(), cx));
                window.focus(&self.key_name.read(cx).focus_handle(cx));
            }
            Dialog::Import { .. } => window.focus(&self.path.read(cx).focus_handle(cx)),
            Dialog::Login(editor) => window.focus(&editor.label.read(cx).focus_handle(cx)),
        }
        self.dialog = Some(dialog);
        cx.notify();
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        self.error = None;
        window.focus(&self.focus);
        cx.notify();
    }

    fn on_close(&mut self, _: &CloseEditor, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() {
            self.close_dialog(window, cx);
        } else if self.selected.is_some() {
            self.selected = None;
            cx.notify();
        }
    }

    fn on_next(&mut self, _: &FocusNext, window: &mut Window, _: &mut Context<Self>) {
        window.focus_next();
    }

    fn on_prev(&mut self, _: &FocusPrev, window: &mut Window, _: &mut Context<Self>) {
        window.focus_prev();
    }

    fn submit_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.dialog {
            Some(Dialog::Generate { busy: false, .. }) => self.generate(window, cx),
            Some(Dialog::Import { .. }) => self.import(window, cx),
            Some(Dialog::Login(_)) => self.save_login(window, cx),
            _ => {}
        }
    }

    fn select(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.selected = Some(id);
        self.panel = Panel::Info;
        self.panel_error = None;
        self.message = None;
        if let Some(key) = self.store.read(cx).vault.data.key(id) {
            let name = key.name.clone();
            self.rename.update(cx, |i, cx| i.set_text(&name, cx));
        }
        self.export_passphrase.update(cx, |i, cx| i.clear(cx));
        cx.notify();
    }

    fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Generate { kind, .. }) = self.dialog else { return };
        let name = self.key_name.read(cx).text().trim().to_string();
        let name = if name.is_empty() {
            format!("{} key", kind.label())
        } else {
            name
        };
        let comment = self.comment.read(cx).text().trim().to_string();
        self.dialog = Some(Dialog::Generate { kind, busy: true });
        self.error = None;
        cx.notify();

        let task = cx.background_spawn(async move {
            let key = keys::generate(kind, &comment)?;
            keys::entry(&name, &key)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(entry) => {
                        let id = entry.id;
                        if this.store.update(cx, |s, cx| s.save_key(entry, cx)) {
                            this.close_dialog(window, cx);
                            this.select(id, cx);
                            this.message = Some("Key generated".into());
                        } else {
                            this.dialog = Some(Dialog::Generate { kind, busy: false });
                            this.error = this.store.read(cx).error.clone();
                        }
                    }
                    Err(err) => {
                        this.dialog = Some(Dialog::Generate { kind, busy: false });
                        this.error = Some(format!("Could not generate the key: {err:#}"));
                    }
                }
                cx.notify();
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
                    self.dialog = Some(Dialog::Import { needs_passphrase: true });
                    window.focus(&self.passphrase.read(cx).focus_handle(cx));
                }
                self.error = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        let public = key.public_key().to_openssh().unwrap_or_default();
        let data = &self.store.read(cx).vault.data;
        if let Some(existing) = data
            .keys
            .iter()
            .find(|k| keys::fingerprint(&k.public) == keys::fingerprint(&public))
        {
            self.error = Some(format!("This key is already in your keychain as “{}”", existing.name));
            cx.notify();
            return;
        }
        let mut name = self.key_name.read(cx).text().trim().to_string();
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
                    self.close_dialog(window, cx);
                    self.refresh(cx);
                    self.select(id, cx);
                    self.message = Some("Imported. The original file was left as it is.".into());
                } else {
                    self.error = self.store.read(cx).error.clone();
                }
            }
            Err(err) => self.error = Some(format!("{err:#}")),
        }
        cx.notify();
    }

    fn import_discovered(&mut self, path: std::path::PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dialog(Dialog::Import { needs_passphrase: false }, window, cx);
        let shown = home_relative(&path);
        self.path.update(cx, |i, cx| i.set_text(&shown, cx));
        self.import(window, cx);
    }

    fn rename(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        let name = self.rename.read(cx).text().trim().to_string();
        if name.is_empty() {
            self.panel_error = Some("Give the key a name".into());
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
            self.panel_error = None;
        }
        cx.notify();
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        let Some(key) = self.store.read(cx).vault.data.key(id).cloned() else { return };
        let passphrase = self.export_passphrase.read(cx).secret();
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
                        this.panel_error = None;
                        this.panel = Panel::Info;
                        this.message = Some(format!(
                            "Saved {} and {}",
                            home_relative(&path),
                            pub_path.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        this.export_passphrase.update(cx, |i, cx| i.clear(cx));
                    }
                    Err(err) => this.panel_error = Some(format!("{err:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn delete_key(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        if self.panel != Panel::ConfirmDelete {
            self.panel = Panel::ConfirmDelete;
            cx.notify();
            return;
        }
        if self.store.update(cx, |s, cx| s.delete_key(id, cx)) {
            self.selected = None;
            self.panel = Panel::Info;
            self.refresh(cx);
        }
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

    fn open_login(&mut self, login: Option<Identity>, window: &mut Window, cx: &mut Context<Self>) {
        let i = login.as_ref();
        let label = cx.new(|cx| {
            TextInput::new("Production deploy", 1, cx)
                .with_text(&i.map(|i| i.label.clone()).unwrap_or_default())
        });
        let username = cx.new(|cx| {
            TextInput::new("deploy", 2, cx)
                .mono()
                .with_text(&i.map(|i| i.username.clone()).unwrap_or_default())
        });
        let store = self.store.clone();
        let auth = cx.new(|cx| AuthFields::new(store, i.map(|i| &i.auth), None, false, 3, cx));
        let mut subscriptions = Vec::new();
        for input in [&label, &username] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::Submit = event {
                        this.save_login(window, cx);
                    }
                },
            ));
        }
        subscriptions.push(cx.subscribe_in(&auth, window, |this, _, _: &AuthFieldsEvent, window, cx| {
            this.save_login(window, cx)
        }));
        subscriptions.push(cx.observe(&auth, |_, _, cx| cx.notify()));
        let editor = LoginEditor {
            id: i.map(|i| i.id),
            label,
            username,
            auth,
            confirm_delete: false,
            error: None,
            _subscriptions: subscriptions,
        };
        self.open_dialog(Dialog::Login(editor), window, cx);
    }

    fn save_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Login(editor)) = self.dialog.as_mut() else { return };
        let username = editor.username.read(cx).text().trim().to_string();
        if username.is_empty() {
            editor.error = Some("Enter a user name".into());
            cx.notify();
            return;
        }
        let auth = match editor.auth.read(cx).build(cx) {
            Ok(auth) => auth,
            Err(err) => {
                editor.error = Some(err);
                cx.notify();
                return;
            }
        };
        let identity = Identity {
            id: editor.id.unwrap_or_else(Uuid::new_v4),
            label: editor.label.read(cx).text().trim().to_string(),
            username,
            auth,
        };
        if self.store.update(cx, |s, cx| s.save_identity(identity, cx)) {
            self.close_dialog(window, cx);
        } else if let Some(Dialog::Login(editor)) = self.dialog.as_mut() {
            editor.error = self.store.read(cx).error.clone();
            cx.notify();
        }
    }

    fn delete_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Login(editor)) = self.dialog.as_mut() else { return };
        let Some(id) = editor.id else { return };
        if !editor.confirm_delete {
            editor.confirm_delete = true;
            cx.notify();
            return;
        }
        if self.store.update(cx, |s, cx| s.delete_identity(id, cx)) {
            self.close_dialog(window, cx);
        }
    }

    fn render_dialog(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let dialog_state = self.dialog.as_ref()?;
        let cancel = button("dialog-cancel", "Cancel", Tone::Secondary)
            .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx)));
        let shell = dialog(540.)
            .id("keychain-dialog")
            .key_context("Editor")
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_prev));
        let error = self.error.clone();

        let element = match dialog_state {
            Dialog::Generate { kind, busy } => {
                let (kind, busy) = (*kind, *busy);
                let family = Family::of(kind);
                let families = segmented().flex_1().children(
                    [(Family::Ed25519, "ED25519"), (Family::Ecdsa, "ECDSA"), (Family::Rsa, "RSA")]
                        .into_iter()
                        .map(|(f, label)| {
                            segment(label, label, f == family).on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(Dialog::Generate { busy: false, .. }) = this.dialog {
                                    this.dialog = Some(Dialog::Generate { kind: f.sizes()[0].0, busy: false });
                                    cx.notify();
                                }
                            }))
                        }),
                );
                let sizes = (family != Family::Ed25519).then(|| {
                    segmented().flex_1().children(family.sizes().iter().map(|(k, label)| {
                        let k = *k;
                        segment(SharedString::from(format!("size-{label}")), *label, k == kind).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if let Some(Dialog::Generate { busy: false, .. }) = this.dialog {
                                    this.dialog = Some(Dialog::Generate { kind: k, busy: false });
                                    cx.notify();
                                }
                            }),
                        )
                    }))
                });
                shell
                    .child(dialog_header(
                        Icon::Key,
                        Palette::accent(),
                        "Generate a Key",
                        Some("The private key is made on this device and stored in your vault.".into()),
                    ))
                    .child(
                        dialog_body().child(
                            form()
                                .child(form_row("Name", self.key_name.clone()))
                                .child(form_row("Type", families))
                                .when_some(sizes, |d, sizes| {
                                    d.child(form_row(if family == Family::Rsa { "Bits" } else { "Curve" }, sizes))
                                })
                                .child(form_note(hint(kind.hint())))
                                .child(form_row("Comment", self.comment.clone()))
                                .child(form_note(hint("Stored in the public key so you can recognise it on servers.")))
                                .when_some(error, |d, e| d.child(form_note(error_text(e)))),
                        ),
                    )
                    .child(
                        dialog_footer().child(div().flex_1()).child(cancel).child(
                            button("do-generate", if busy { "Generating…" } else { "Generate" }, Tone::Primary)
                                .when(busy, |b| b.opacity(0.6))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(Dialog::Generate { busy: false, .. }) = this.dialog {
                                        this.generate(window, cx);
                                    }
                                })),
                        ),
                    )
                    .into_any_element()
            }
            Dialog::Import { needs_passphrase } => shell
                .child(dialog_header(
                    Icon::Upload,
                    Palette::accent(),
                    "Import a Key",
                    Some("Copies a private key into your vault. The file is not changed.".into()),
                ))
                .child(
                    dialog_body().child(
                        form()
                            .child(form_row(
                                "Key file",
                                div()
                                    .flex_1()
                                    .flex()
                                    .gap(px(8.))
                                    .child(div().flex_1().min_w_0().child(self.path.clone()))
                                    .child(
                                        button("import-browse", "Browse…", Tone::Secondary)
                                            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                                    ),
                            ))
                            .when(*needs_passphrase, |d| d.child(form_row("Passphrase", self.passphrase.clone())))
                            .child(form_row("Name", self.key_name.clone()))
                            .child(form_note(hint("Reads OpenSSH, PEM and PKCS#8 keys.")))
                            .when_some(error, |d, e| d.child(form_note(error_text(e)))),
                    ),
                )
                .child(
                    dialog_footer().child(div().flex_1()).child(cancel).child(
                        button("do-import", "Import", Tone::Primary)
                            .on_click(cx.listener(|this, _, window, cx| this.import(window, cx))),
                    ),
                )
                .into_any_element(),
            Dialog::Login(editor) => {
                let editing = editor.id.is_some();
                let used_by = editor
                    .id
                    .map_or(0, |id| self.store.read(cx).vault.data.identity_usage(id));
                shell
                    .child(dialog_header(
                        Icon::User,
                        Palette::accent(),
                        if editing { "Edit Login" } else { "New Login" },
                        Some("A user name and sign-in method that several hosts can share.".into()),
                    ))
                    .child(
                        dialog_body().child(
                            form()
                                .child(form_row("Name", editor.label.clone()))
                                .child(form_row("User", editor.username.clone()))
                                .child(form_divider())
                                .child(editor.auth.clone())
                                .when(used_by > 0, |d| {
                                    d.child(form_note(hint(format!(
                                        "Changes apply to the {} using this login.",
                                        plural(used_by, "host", "hosts")
                                    ))))
                                })
                                .when_some(editor.error.clone(), |d, e| d.child(form_note(error_text(e)))),
                        ),
                    )
                    .child(
                        dialog_footer()
                            .when(editing, |d| {
                                d.child(
                                    button(
                                        "delete-login",
                                        if editor.confirm_delete { "Click Again to Delete" } else { "Delete" },
                                        Tone::Danger,
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| this.delete_login(window, cx))),
                                )
                            })
                            .child(div().flex_1())
                            .child(cancel)
                            .child(
                                button("save-login", "Save", Tone::Primary)
                                    .on_click(cx.listener(|this, _, window, cx| this.save_login(window, cx))),
                            ),
                    )
                    .into_any_element()
            }
        };
        Some(element)
    }

    fn render_panel(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let id = self.selected?;
        let data = &self.store.read(cx).vault.data;
        let key = data.key(id)?.clone();
        let (host_uses, login_uses) = data.key_usage(id);
        let hosts: Vec<Host> = data.hosts.clone();
        let public = key.public.clone();

        let mut usage = Vec::new();
        if host_uses > 0 {
            usage.push(plural(host_uses, "host", "hosts"));
        }
        if login_uses > 0 {
            usage.push(plural(login_uses, "saved login", "saved logins"));
        }
        let usage = if usage.is_empty() {
            "Not used by any host yet.".to_string()
        } else {
            format!("Used by {}.", usage.join(" and "))
        };

        let action = match self.panel {
            Panel::Info | Panel::ConfirmDelete => div()
                .flex()
                .gap(px(8.))
                .child(
                    button("push-key", "Install on Host…", Tone::Secondary).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.panel = Panel::Install { use_after: true };
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button("export-key", "Export…", Tone::Secondary).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.panel = Panel::Export;
                            window.focus(&this.export_passphrase.read(cx).focus_handle(cx));
                            cx.notify();
                        },
                    )),
                ),
            Panel::Install { use_after } => {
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
                            this.panel = Panel::Info;
                            this.message = Some("Connecting… the result shows in the new tab.".into());
                            cx.notify();
                        })),
                    );
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(section_label("Install on a host"))
                    .child(hint(
                        "Tern signs in the way the host normally does and adds this key to ~/.ssh/authorized_keys.",
                    ))
                    .when(hosts.is_empty(), |d| d.child(hint("Add a host first.")))
                    .when(!hosts.is_empty(), |d| d.child(list))
                    .child(
                        checkbox("use-after", "Sign in with this key afterwards", use_after).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.panel = Panel::Install { use_after: !use_after };
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        div().child(
                            button("cancel-push", "Cancel", Tone::Secondary).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.panel = Panel::Info;
                                    cx.notify();
                                },
                            )),
                        ),
                    )
            }
            Panel::Export => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(section_label("Export"))
                .child(hint("Writes the private key and a .pub file. A passphrase protects the copy on disk."))
                .child(self.export_passphrase.clone())
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            button("do-export", "Save to File…", Tone::Primary)
                                .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
                        )
                        .child(
                            button("cancel-export", "Cancel", Tone::Secondary).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.panel = Panel::Info;
                                    cx.notify();
                                },
                            )),
                        ),
                ),
        };

        let confirming = self.panel == Panel::ConfirmDelete;
        Some(
            div()
                .id("key-panel")
                .w(px(320.))
                .h_full()
                .flex_none()
                .flex()
                .flex_col()
                .border_l_1()
                .border_color(Palette::border())
                .child(
                    div()
                        .id("key-panel-body")
                        .flex_1()
                        .overflow_y_scroll()
                        .p(px(20.))
                        .flex()
                        .flex_col()
                        .gap(px(16.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .child(super::badge(Icon::Key, Palette::accent()).size(px(40.)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.))
                                        .child(
                                            div()
                                                .text_size(px(15.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .truncate()
                                                .child(key.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .text_color(Palette::text_muted())
                                                .child(format!("{} · added {}", key.algorithm, format_date(key.created))),
                                        ),
                                )
                                .child(icon_button("close-key-panel", Icon::X).on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.selected = None;
                                        cx.notify();
                                    },
                                ))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(section_label("Name"))
                                .child(self.rename.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(section_label("Public key"))
                                        .child(
                                            icon_button("copy-public", Icon::Copy)
                                                .size(px(24.))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.write_to_clipboard(ClipboardItem::new_string(public.clone()));
                                                    this.message = Some("Public key copied".into());
                                                    cx.notify();
                                                })),
                                        ),
                                )
                                .child(mono_box(key.public.clone())),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(section_label("Fingerprint"))
                                .child(
                                    div()
                                        .font_family(crate::theme::MONO_FONT)
                                        .text_size(px(12.))
                                        .text_color(Palette::text_secondary())
                                        .child(keys::fingerprint(&key.public)),
                                ),
                        )
                        .child(hint(usage))
                        .child(action)
                        .when_some(self.message.clone(), |d, m| d.child(success_text(m)))
                        .when_some(self.panel_error.clone(), |d, e| d.child(error_text(e))),
                )
                .child(
                    div()
                        .px(px(20.))
                        .py(px(12.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .border_t_1()
                        .border_color(Palette::border())
                        .child(
                            button(
                                "delete-key",
                                if confirming { "Click Again to Delete" } else { "Delete Key" },
                                Tone::Danger,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.delete_key(cx))),
                        )
                        .when(confirming && (host_uses + login_uses) > 0, |d| {
                            d.child(hint("Hosts using it switch to automatic sign-in."))
                        }),
                )
                .into_any_element(),
        )
    }
}

impl Render for KeychainPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = &self.store.read(cx).vault.data;
        let key_rows: Vec<_> = data
            .keys
            .iter()
            .map(|k| {
                let (hosts, logins) = data.key_usage(k.id);
                (k.clone(), hosts + logins)
            })
            .collect();
        let login_rows: Vec<_> = data
            .identities
            .iter()
            .map(|i| (i.clone(), data.describe(&i.auth), data.identity_usage(i.id)))
            .collect();
        let suggestions: Vec<(Vec<Uuid>, String, String)> = data
            .identity_suggestions()
            .into_iter()
            .filter_map(|ids| {
                let first = data.host(ids[0])?;
                let names: Vec<_> = ids
                    .iter()
                    .filter_map(|id| data.host(*id))
                    .map(|h| h.display_name().to_string())
                    .collect();
                let method = data.describe(&first.auth);
                let label = match &first.auth {
                    Auth::Auto => first.username.clone(),
                    _ => format!("{} · {}", first.username, method.to_lowercase()),
                };
                let user = if first.username.is_empty() {
                    "your user name".to_string()
                } else {
                    first.username.clone()
                };
                let text = format!(
                    "{} sign in as {user} with {}.",
                    names.join(", "),
                    method.to_lowercase()
                );
                Some((ids, label, text))
            })
            .collect();
        let weak: Vec<String> = data
            .keys
            .iter()
            .filter(|k| k.algorithm == "RSA 2048" || k.algorithm == "RSA 1024")
            .map(|k| k.name.clone())
            .collect();

        let summary = format!(
            "{}, {}",
            plural(key_rows.len(), "key", "keys"),
            plural(login_rows.len(), "saved login", "saved logins")
        );
        let header = page_header("Keychain", Some(summary))
            .child(
                button("open-import", "Import", Tone::Secondary).on_click(cx.listener(|this, _, window, cx| {
                    this.open_dialog(Dialog::Import { needs_passphrase: false }, window, cx)
                })),
            )
            .child(
                button("open-login", "New Login", Tone::Secondary)
                    .on_click(cx.listener(|this, _, window, cx| this.open_login(None, window, cx))),
            )
            .child(
                button("open-generate", "Generate Key", Tone::Primary)
                    .child(button_icon(Icon::Plus, Tone::Primary))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_dialog(Dialog::Generate { kind: KeyType::Ed25519, busy: false }, window, cx)
                    })),
            );

        let discovered: Vec<_> = self
            .discovered
            .iter()
            .map(|d| {
                let path = d.path.clone();
                callout(
                    Icon::Key,
                    Palette::accent(),
                    format!("~/.ssh/{}", d.name),
                    "is not in your keychain yet.",
                )
                .child(
                    button(SharedString::from(format!("found-{}", d.name)), "Import", Tone::Secondary)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.import_discovered(path.clone(), window, cx)
                        })),
                )
            })
            .collect();

        let keys_collapsed = self.collapsed.contains("keys");
        let logins_collapsed = self.collapsed.contains("logins");

        let keys_section = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                group_heading("keys-heading", "Keys", key_rows.len(), keys_collapsed).on_click(
                    cx.listener(|this, _, _, cx| {
                        if !this.collapsed.remove("keys") {
                            this.collapsed.insert("keys");
                        }
                        cx.notify();
                    }),
                ),
            )
            .when(!keys_collapsed, |d| {
                if key_rows.is_empty() {
                    d.child(hint("No keys yet. Generate a new key or import one from ~/.ssh."))
                } else {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .child(KEYS_TABLE.header(&["Name", "Type", "Fingerprint", "Used by", "Added"]))
                            .children(key_rows.iter().map(|(key, used)| {
                                let id = key.id;
                                KEYS_TABLE
                                    .row(
                                        SharedString::from(format!("key-{id}")),
                                        vec![
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(9.))
                                                .min_w_0()
                                                .child(icon(Icon::Key).size(px(15.)).text_color(Palette::accent()))
                                                .child(strong(key.name.clone()))
                                                .into_any_element(),
                                            div().child(key.algorithm.clone()).into_any_element(),
                                            mono(short_fingerprint(&key.public)).text_size(px(12.)).into_any_element(),
                                            div()
                                                .child(if *used == 0 {
                                                    "—".to_string()
                                                } else {
                                                    plural(*used, "host", "hosts")
                                                })
                                                .into_any_element(),
                                            div().child(format_date(key.created)).into_any_element(),
                                        ],
                                        self.selected == Some(id),
                                    )
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
                            })),
                    )
                }
            })
            .children(weak.into_iter().map(|name| {
                callout(
                    Icon::Shield,
                    Palette::warning(),
                    format!("{name} uses RSA 2048."),
                    "Consider replacing it with an ED25519 key.",
                )
                .mt(px(8.))
            }));

        let logins_section = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                group_heading("logins-heading", "Saved logins", login_rows.len(), logins_collapsed)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.collapsed.remove("logins") {
                            this.collapsed.insert("logins");
                        }
                        cx.notify();
                    })),
            )
            .when(!logins_collapsed, |d| {
                let d = d.children(suggestions.into_iter().enumerate().map(|(i, (ids, label, text))| {
                    callout(Icon::Sparkle, Palette::accent(), "Same sign-in on several hosts.", text).child(
                        button(SharedString::from(format!("merge-{i}")), "Save as Login", Tone::Secondary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.store
                                    .update(cx, |s, cx| s.merge_identity(&ids, label.clone(), cx));
                            })),
                    )
                }));
                if login_rows.is_empty() {
                    d.child(hint(
                        "A saved login is a user name with a password or key. Hosts that use it change in one place.",
                    ))
                } else {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .child(LOGINS_TABLE.header(&["Name", "User", "Sign in with", "Used by"]))
                            .children(login_rows.iter().map(|(login, method, used)| {
                                let open = login.clone();
                                LOGINS_TABLE
                                    .row(
                                        SharedString::from(format!("login-{}", login.id)),
                                        vec![
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(9.))
                                                .min_w_0()
                                                .child(icon(Icon::User).size(px(15.)).text_color(Palette::accent()))
                                                .child(strong(login.display_name().to_string()))
                                                .into_any_element(),
                                            mono(login.username.clone()).into_any_element(),
                                            div().min_w_0().truncate().child(method.clone()).into_any_element(),
                                            div()
                                                .child(if *used == 0 {
                                                    "—".to_string()
                                                } else {
                                                    plural(*used, "host", "hosts")
                                                })
                                                .into_any_element(),
                                        ],
                                        false,
                                    )
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_login(Some(open.clone()), window, cx)
                                    }))
                            })),
                    )
                }
            });

        div()
            .key_context("Editor")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_prev))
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
                    .child(
                        div()
                            .id("keychain-list")
                            .flex_1()
                            .overflow_y_scroll()
                            .px(px(28.))
                            .pt(px(20.))
                            .pb(px(28.))
                            .flex()
                            .flex_col()
                            .gap(px(24.))
                            .when(!discovered.is_empty(), |d| {
                                d.child(div().flex().flex_col().gap(px(8.)).children(discovered))
                            })
                            .child(keys_section)
                            .child(logins_section),
                    ),
            )
            .children(self.render_panel(cx))
            .when_some(self.render_dialog(cx), |d, dialog| {
                d.child(modal("keychain-modal", window, dialog))
            })
    }
}
