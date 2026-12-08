//! The login method form shared by the host and identity editors.

use gpui::{
    Context, Entity, EventEmitter, FontWeight, PathPromptOptions, Subscription, Window, div,
    prelude::*, px,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::hosts::Store;
use super::input::{InputEvent, TextInput};
use super::{Tone, button, choice_list, choice_row, field, hint};
use crate::assets::Icon;
use crate::theme::{MONO_FONT, Palette};
use crate::vault::Auth;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Auto,
    Password,
    Key,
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
    password: Entity<TextInput>,
    key_path: Entity<TextInput>,
    passphrase: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AuthFieldsEvent> for AuthFields {}

impl AuthFields {
    /// `tab` is the tab index of the first field.
    pub fn new(store: Entity<Store>, auth: Option<&Auth>, tab: isize, cx: &mut Context<Self>) -> Self {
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
        let text = |s: Option<Zeroizing<String>>| s.map(|s| s.to_string()).unwrap_or_default();
        let password_text = Zeroizing::new(text(password));
        let passphrase_text = Zeroizing::new(text(passphrase));
        let password = cx.new(|cx| {
            TextInput::new("Ask every time", tab, cx)
                .masked()
                .with_text(&password_text)
        });
        let key_path = cx.new(|cx| {
            TextInput::new("~/.ssh/id_ed25519", tab, cx).with_text(&path.unwrap_or_default())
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
            password,
            key_path,
            passphrase,
            _subscriptions: subscriptions,
        }
    }

    pub fn build(&self, cx: &gpui::App) -> Result<Auth, String> {
        let optional = |input: &Entity<TextInput>| {
            let secret = input.read(cx).secret();
            (!secret.is_empty()).then_some(secret)
        };
        Ok(match self.kind {
            Kind::Auto => Auth::Auto,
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

    fn segment(&self, kind: Kind, label: &'static str, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let active = self.kind == kind;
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
                this.kind = kind;
                if kind == Kind::Key && this.source.is_none() {
                    this.source = this
                        .store
                        .read(cx)
                        .vault
                        .data
                        .keys
                        .first()
                        .map(|k| KeySource::Keychain(k.id));
                }
                cx.notify();
            }))
            .child(label)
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
        let segments = div()
            .p(px(3.))
            .flex()
            .gap(px(2.))
            .rounded(px(7.))
            .bg(Palette::field())
            .border_1()
            .border_color(Palette::border())
            .child(self.segment(Kind::Auto, "Automatic", cx))
            .child(self.segment(Kind::Password, "Password", cx))
            .child(self.segment(Kind::Key, "Key", cx));

        let fields = match self.kind {
            Kind::Auto => div().child(hint(
                "Tries your ssh-agent, then id_ed25519, id_ecdsa and id_rsa in ~/.ssh, then asks for a password.",
            )),
            Kind::Password => div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(field("Password", self.password.clone()))
                .child(hint("Leave empty to be asked when connecting.")),
            Kind::Key => {
                let keys: Vec<_> = self
                    .store
                    .read(cx)
                    .vault
                    .data
                    .keys
                    .iter()
                    .map(|k| (k.id, k.name.clone(), k.algorithm.clone()))
                    .collect();
                let empty = keys.is_empty();
                let mut list = choice_list().children(keys.into_iter().map(|(id, name, algorithm)| {
                    choice_row(
                        gpui::SharedString::from(format!("auth-key-{id}")),
                        Icon::Key,
                        name,
                        Some(algorithm.into()),
                        self.source == Some(KeySource::Keychain(id)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.source = Some(KeySource::Keychain(id));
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
                        cx.notify();
                    })),
                );
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(list)
                    .when(empty, |d| {
                        d.child(hint(
                            "Your keychain is empty. Generate or import keys on the Keychain page.",
                        ))
                    })
                    .when(self.source == Some(KeySource::File), |d| {
                        d.child(field(
                            "Private key",
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(div().flex_1().font_family(MONO_FONT).child(self.key_path.clone()))
                                .child(
                                    button("auth-browse", "Browse", Tone::Secondary)
                                        .h(px(34.))
                                        .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                                ),
                        ))
                        .child(field("Passphrase", self.passphrase.clone()))
                    })
            }
        };

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(segments)
            .child(fields)
    }
}
