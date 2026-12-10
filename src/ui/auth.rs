//! The sign-in rows shared by the host and saved login editors.

use gpui::{
    Context, Entity, EventEmitter, PathPromptOptions, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::hosts::Store;
use super::input::{InputEvent, TextInput};
use super::{
    Tone, button, choice_list, choice_row, form_note, form_row, hint, icon, segment, segmented,
};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::vault::Auth;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Auto,
    Password,
    Key,
    /// A saved login from the keychain supplies the user name and sign-in method.
    Login,
}

#[derive(Clone, Copy, PartialEq)]
enum KeySource {
    Keychain(Uuid),
    File,
}

pub enum AuthFieldsEvent {
    Submit,
}

pub struct AuthFields {
    store: Entity<Store>,
    kind: Kind,
    source: Option<KeySource>,
    /// Offer saved logins as a choice (hosts do, saved logins themselves do not).
    offer_logins: bool,
    login: Option<Uuid>,
    picking: bool,
    password: Entity<TextInput>,
    key_path: Entity<TextInput>,
    passphrase: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AuthFieldsEvent> for AuthFields {}

impl AuthFields {
    /// `tab` is the tab index of the first field. `login` is the host's saved login, if
    /// it uses one; pass `offer_logins` to let the user pick one.
    pub fn new(
        store: Entity<Store>,
        auth: Option<&Auth>,
        login: Option<Uuid>,
        offer_logins: bool,
        tab: isize,
        cx: &mut Context<Self>,
    ) -> Self {
        let (kind, source, password, path, passphrase) = match auth {
            None | Some(Auth::Auto) => (Kind::Auto, None, None, None, None),
            Some(Auth::Password { password }) => (Kind::Password, None, password.clone(), None, None),
            Some(Auth::Key { path, passphrase }) => (
                Kind::Key,
                Some(KeySource::File),
                None,
                Some(path.clone()),
                passphrase.clone(),
            ),
            Some(Auth::Keychain { key }) => (Kind::Key, Some(KeySource::Keychain(*key)), None, None, None),
        };
        let kind = if login.is_some() && offer_logins { Kind::Login } else { kind };
        let text = |s: Option<Zeroizing<String>>| s.map(|s| s.to_string()).unwrap_or_default();
        let password_text = Zeroizing::new(text(password));
        let passphrase_text = Zeroizing::new(text(passphrase));
        let password = cx.new(|cx| {
            TextInput::new("Ask every time", tab, cx)
                .masked()
                .with_text(&password_text)
        });
        let key_path = cx.new(|cx| {
            TextInput::new("~/.ssh/id_ed25519", tab, cx)
                .mono()
                .with_text(&path.unwrap_or_default())
        });
        let passphrase = cx.new(|cx| {
            TextInput::new("Ask when needed", tab + 1, cx)
                .masked()
                .with_text(&passphrase_text)
        });
        let subscriptions = [&password, &key_path, &passphrase]
            .into_iter()
            .map(|input| {
                cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                    if let InputEvent::Submit = event {
                        cx.emit(AuthFieldsEvent::Submit);
                    }
                })
            })
            .collect();
        Self {
            store,
            kind,
            source,
            offer_logins,
            login,
            picking: false,
            password,
            key_path,
            passphrase,
            _subscriptions: subscriptions,
        }
    }

    /// Whether the host signs in with a saved login, which then supplies the user name.
    pub fn uses_login(&self) -> bool {
        self.kind == Kind::Login
    }

    /// The chosen saved login. Errors if "Saved login" is picked but none is chosen.
    pub fn login(&self, cx: &gpui::App) -> Result<Option<Uuid>, String> {
        if self.kind != Kind::Login {
            return Ok(None);
        }
        match self.login {
            Some(id) if self.store.read(cx).vault.data.identity(id).is_some() => Ok(Some(id)),
            Some(_) => Err("That saved login no longer exists".into()),
            None => Err("Choose a saved login".into()),
        }
    }

    pub fn build(&self, cx: &gpui::App) -> Result<Auth, String> {
        let optional = |input: &Entity<TextInput>| {
            let secret = input.read(cx).secret();
            (!secret.is_empty()).then_some(secret)
        };
        Ok(match self.kind {
            Kind::Auto | Kind::Login => Auth::Auto,
            Kind::Password => Auth::Password {
                password: optional(&self.password),
            },
            Kind::Key => match self.source {
                Some(KeySource::Keychain(key)) => {
                    if self.store.read(cx).vault.data.key(key).is_none() {
                        return Err("That key is no longer in the keychain".into());
                    }
                    Auth::Keychain { key }
                }
                Some(KeySource::File) => {
                    let path = self.key_path.read(cx).text().trim().to_string();
                    if path.is_empty() {
                        return Err("Choose a private key file".into());
                    }
                    Auth::Key {
                        path,
                        passphrase: optional(&self.passphrase),
                    }
                }
                None => return Err("Choose a key".into()),
            },
        })
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                let shown = home_relative(&path);
                input.update(cx, |input, cx| input.set_text(&shown, cx)).ok();
            }
        })
        .detach();
    }

    fn pick_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.kind = kind;
        self.picking = false;
        let data = &self.store.read(cx).vault.data;
        if kind == Kind::Key && self.source.is_none() {
            self.source = Some(match data.keys.first() {
                Some(k) => KeySource::Keychain(k.id),
                None => KeySource::File,
            });
        }
        if kind == Kind::Login && self.login.is_none() {
            self.login = data.identities.first().map(|i| i.id);
        }
        cx.notify();
    }

    /// A box that shows the current choice and opens the list under it.
    fn picker(&self, id: &'static str, glyph: Icon, label: String, detail: Option<String>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex_1()
            .min_w_0()
            .h(px(30.))
            .px(px(9.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(7.))
            .bg(Palette::field())
            .border_1()
            .border_color(if self.picking { Palette::accent_fill() } else { Palette::border() })
            .cursor_pointer()
            .hover(|s| s.border_color(Palette::border_strong()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.picking = !this.picking;
                cx.notify();
            }))
            .child(icon(glyph).size(px(14.)).text_color(Palette::accent()))
            .child(div().min_w_0().truncate().text_color(Palette::text()).child(label))
            .when_some(detail, |d, detail| {
                d.child(div().min_w_0().truncate().text_color(Palette::text_muted()).child(detail))
            })
            .child(div().flex_1())
            .child(icon(Icon::ChevronDown).size(px(14.)))
    }

    fn render_key(&self, cx: &mut Context<Self>) -> gpui::Div {
        let data = &self.store.read(cx).vault.data;
        let keys: Vec<_> = data
            .keys
            .iter()
            .map(|k| (k.id, k.name.clone(), k.algorithm.clone()))
            .collect();
        let (label, detail) = match self.source {
            Some(KeySource::Keychain(id)) => match keys.iter().find(|k| k.0 == id) {
                Some((_, name, algorithm)) => (name.clone(), Some(format!("· {algorithm}"))),
                None => ("Missing key".to_string(), None),
            },
            Some(KeySource::File) => ("Key file on disk".to_string(), None),
            None => ("Choose a key".to_string(), None),
        };

        let mut rows = div().flex().flex_col().gap(px(10.)).child(form_row(
            "Key",
            self.picker("key-picker", Icon::Key, label, detail, cx),
        ));
        if self.picking {
            let mut list = choice_list().children(keys.iter().cloned().map(|(id, name, algorithm)| {
                choice_row(
                    SharedString::from(format!("auth-key-{id}")),
                    Icon::Key,
                    name,
                    Some(algorithm.into()),
                    self.source == Some(KeySource::Keychain(id)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.source = Some(KeySource::Keychain(id));
                    this.picking = false;
                    cx.notify();
                }))
            }));
            list = list.child(
                choice_row(
                    "auth-key-file",
                    Icon::File,
                    "Key file on disk",
                    Some("Read from a path each time you connect".into()),
                    self.source == Some(KeySource::File),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.source = Some(KeySource::File);
                    this.picking = false;
                    cx.notify();
                })),
            );
            rows = rows.child(form_note(list));
            if keys.is_empty() {
                rows = rows.child(form_note(hint(
                    "Your keychain is empty. Generate or import keys on the Keychain page.",
                )));
            }
        }
        if self.source == Some(KeySource::File) {
            rows = rows
                .child(form_row(
                    "Key file",
                    div()
                        .flex_1()
                        .flex()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(self.key_path.clone()))
                        .child(
                            button("auth-browse", "Browse…", Tone::Secondary)
                                .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                        ),
                ))
                .child(form_row("Passphrase", self.passphrase.clone()));
        }
        rows
    }

    fn render_login(&self, cx: &mut Context<Self>) -> gpui::Div {
        let data = &self.store.read(cx).vault.data;
        let logins: Vec<_> = data
            .identities
            .iter()
            .map(|i| (i.id, i.display_name().to_string(), format!("{} · {}", i.username, data.describe(&i.auth))))
            .collect();
        if logins.is_empty() {
            return div().child(form_note(hint(
                "No saved logins yet. Save one in the Keychain to share a user name and sign-in method between hosts.",
            )));
        }
        let (label, detail) = match self.login.and_then(|id| logins.iter().find(|l| l.0 == id)) {
            Some((_, name, detail)) => (name.clone(), Some(detail.clone())),
            None => ("Choose a login".to_string(), None),
        };
        let mut rows = div().flex().flex_col().gap(px(10.)).child(form_row(
            "Login",
            self.picker("login-picker", Icon::User, label, detail, cx),
        ));
        if self.picking {
            rows = rows.child(form_note(choice_list().children(logins.into_iter().map(
                |(id, name, detail)| {
                    choice_row(
                        SharedString::from(format!("auth-login-{id}")),
                        Icon::User,
                        name,
                        Some(detail.into()),
                        self.login == Some(id),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.login = Some(id);
                        this.picking = false;
                        cx.notify();
                    }))
                },
            ))));
        } else {
            rows = rows.child(form_note(hint(
                "The user name and sign-in method come from this login.",
            )));
        }
        rows
    }
}

pub fn home_relative(path: &std::path::Path) -> String {
    let home = std::env::home_dir();
    match home.as_ref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

impl Render for AuthFields {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut kinds = vec![
            (Kind::Auto, "Automatic"),
            (Kind::Password, "Password"),
            (Kind::Key, "Key"),
        ];
        if self.offer_logins {
            kinds.push((Kind::Login, "Saved login"));
        }
        let segments = segmented().flex_1().children(kinds.into_iter().map(|(kind, label)| {
            segment(label, label, self.kind == kind)
                .on_click(cx.listener(move |this, _, _, cx| this.pick_kind(kind, cx)))
        }));

        let rows = match self.kind {
            Kind::Auto => div().child(form_note(hint(
                "Tries your SSH agent, then id_ed25519, id_ecdsa and id_rsa in ~/.ssh, then asks for a password.",
            ))),
            Kind::Password => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(form_row("Password", self.password.clone()))
                .child(form_note(hint("Leave it empty to be asked each time you connect."))),
            Kind::Key => self.render_key(cx),
            Kind::Login => self.render_login(cx),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(form_row("Sign in with", segments))
            .child(rows)
    }
}
