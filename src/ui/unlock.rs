use std::path::PathBuf;

use gpui::{
    Context, Entity, EventEmitter, Focusable, FontWeight, Subscription, Window, div, prelude::*, px,
};

use super::input::{InputEvent, TextInput};
use super::{Tone, badge, button, error_text, field, hint};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::vault::{UnlockError, Vault};

pub struct Unlocked;

pub struct UnlockView {
    path: PathBuf,
    creating: bool,
    password: Entity<TextInput>,
    confirm: Entity<TextInput>,
    error: Option<String>,
    busy: bool,
    vault: Option<Vault>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Unlocked> for UnlockView {}

impl UnlockView {
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let creating = !Vault::exists(&path);
        let password = cx.new(|cx| TextInput::new("Master password", 1, cx).masked());
        let confirm = cx.new(|cx| TextInput::new("Repeat it", 2, cx).masked());
        let on_submit = |this: &mut Self,
                         _: &Entity<TextInput>,
                         event: &InputEvent,
                         window: &mut Window,
                         cx: &mut Context<Self>| {
            if let InputEvent::Submit = event {
                this.submit(window, cx);
            }
        };
        let subscriptions = vec![
            cx.subscribe_in(&password, window, on_submit),
            cx.subscribe_in(&confirm, window, on_submit),
        ];
        window.focus(&password.focus_handle(cx));
        Self {
            path,
            creating,
            password,
            confirm,
            error: None,
            busy: false,
            vault: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn take_vault(&mut self) -> Option<Vault> {
        self.vault.take()
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let password = self.password.read(cx).secret();
        if password.is_empty() {
            self.error = Some("Enter a password".into());
            cx.notify();
            return;
        }
        if self.creating {
            if password.chars().count() < 8 {
                self.error = Some("Use at least 8 characters".into());
                cx.notify();
                return;
            }
            if *password != *self.confirm.read(cx).secret() {
                self.error = Some("The passwords do not match".into());
                cx.notify();
                return;
            }
        }

        self.busy = true;
        self.error = None;
        cx.notify();

        let path = self.path.clone();
        let creating = self.creating;
        let work = cx.background_executor().spawn(async move {
            if creating {
                Vault::create(path, &password).map_err(UnlockError::Other)
            } else {
                Vault::unlock(path, &password)
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(vault) => {
                        this.password.update(cx, |i, cx| i.clear(cx));
                        this.confirm.update(cx, |i, cx| i.clear(cx));
                        this.vault = Some(vault);
                        cx.emit(Unlocked);
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                        this.password.update(cx, |i, cx| i.clear(cx));
                        window.focus(&this.password.focus_handle(cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for UnlockView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (heading, sub, action) = if self.creating {
            (
                "Create your vault",
                "Hosts and credentials are encrypted with a master password that never leaves this device.",
                "Create vault",
            )
        } else {
            (
                "Unlock Tern",
                "Enter your master password to continue.",
                "Unlock",
            )
        };

        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(Palette::app())
            .child(
                div()
                    .w(px(360.))
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .child(badge(Icon::Lock, Palette::accent()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Palette::text())
                                    .child(heading),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(19.))
                                    .text_color(Palette::text_muted())
                                    .child(sub),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(field("Master password", self.password.clone()))
                            .when(self.creating, |d| {
                                d.child(field("Confirm", self.confirm.clone()))
                            })
                            .when_some(self.error.clone(), |d, e| d.child(error_text(e))),
                    )
                    .child(
                        button("unlock", if self.busy { "Working…" } else { action }, Tone::Primary)
                            .w_full()
                            .h(px(36.))
                            .when(self.busy, |b| b.opacity(0.7))
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    )
                    .when(self.creating, |d| {
                        d.child(hint(
                            "There is no recovery if you forget it. Encryption uses Argon2id and XChaCha20-Poly1305.",
                        ))
                    }),
            )
    }
}
