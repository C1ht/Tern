use std::path::PathBuf;

use gpui::{
    Context, Entity, EventEmitter, Focusable, FontWeight, Subscription, Window, div, prelude::*, px,
};

use super::input::{InputEvent, TextInput};
use super::{Tone, button, error_text, icon};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::vault::{UnlockError, Vault};

pub enum Unlocked {
    /// The vault is open: take it with [`UnlockView::take_vault`].
    Opened,
    /// The vault was erased after a forgotten password; nothing from it is valid any more.
    Erased,
}

pub struct UnlockView {
    path: PathBuf,
    creating: bool,
    /// Showing the "erase and start over" confirmation.
    resetting: bool,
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
        let password = cx.new(|cx| TextInput::new(if creating { "Master password" } else { "Vault password" }, 1, cx).masked().height(36.));
        let confirm = cx.new(|cx| TextInput::new("Repeat the password", 2, cx).masked().height(36.));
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
            resetting: false,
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
                        cx.emit(Unlocked::Opened);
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

impl UnlockView {
    fn show_reset(&mut self, resetting: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.resetting = resetting;
        self.error = None;
        if !resetting {
            window.focus(&self.password.focus_handle(cx));
        }
        cx.notify();
    }

    /// Deletes the vault and goes to creating a new one.
    fn erase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(err) = Vault::erase(&self.path) {
            self.error = Some(format!("{err:#}"));
            cx.notify();
            return;
        }
        self.resetting = false;
        self.creating = true;
        self.error = None;
        self.password.update(cx, |i, cx| {
            i.clear(cx);
            i.set_placeholder("Master password", cx);
        });
        self.confirm.update(cx, |i, cx| i.clear(cx));
        window.focus(&self.password.focus_handle(cx));
        cx.emit(Unlocked::Erased);
        cx.notify();
    }

    fn render_reset(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .w(px(380.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .child(
                div()
                    .size(px(56.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(14.))
                    .bg(Palette::danger_soft())
                    .child(icon(Icon::Alert).size(px(28.)).text_color(Palette::danger())),
            )
            .child(
                div()
                    .pt(px(4.))
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Palette::text())
                    .child("Reset your password?"),
            )
            .child(
                div()
                    .text_center()
                    .text_size(px(13.5))
                    .line_height(px(20.))
                    .text_color(Palette::text_muted())
                    .child(
                        "Your vault is encrypted with your password, so it can't be recovered without it. \
                         Resetting deletes the vault and everything in it: all your hosts, keys and saved logins.",
                    ),
            )
            .child(
                div()
                    .w_full()
                    .text_center()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(Palette::text_muted())
                    .child("This can't be undone. Files outside Tern, like your keys in ~/.ssh, are not touched."),
            )
            .when_some(self.error.clone(), |d, e| d.child(error_text(e)))
            .child(
                div()
                    .w_full()
                    .pt(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        button("reset-erase", "Erase Everything and Start Over", Tone::DangerFilled)
                            .w_full()
                            .h(px(34.))
                            .on_click(cx.listener(|this, _, window, cx| this.erase(window, cx))),
                    )
                    .child(
                        button("reset-cancel", "Cancel", Tone::Secondary)
                            .w_full()
                            .h(px(34.))
                            .on_click(cx.listener(|this, _, window, cx| this.show_reset(false, window, cx))),
                    ),
            )
    }
}

impl Render for UnlockView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.resetting {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .bg(Palette::sidebar())
                .child(self.render_reset(cx));
        }
        let (heading, sub, action, note) = if self.creating {
            (
                "Create your vault",
                "Choose a master password. It encrypts your hosts, keys and logins, and never leaves this device.",
                "Create Vault",
                "If you forget it, the vault can only be erased and started over. Encrypted with Argon2id and XChaCha20-Poly1305.",
            )
        } else {
            (
                "Tern is locked",
                "Enter your vault password to continue.",
                "Unlock",
                "Your hosts, keys and logins stay encrypted on this device until you unlock.",
            )
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(Palette::sidebar())
            .child(
                div()
                    .w(px(340.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(14.))
                    .child(
                        div()
                            .size(px(56.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(14.))
                            .bg(Palette::logo())
                            .child(icon(Icon::ChevronRight).size(px(30.)).text_color(Palette::sidebar())),
                    )
                    .child(
                        div()
                            .pt(px(4.))
                            .flex()
                            .flex_col()
                            .items_center()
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
                                    .text_center()
                                    .text_size(px(13.5))
                                    .line_height(px(20.))
                                    .text_color(Palette::text_muted())
                                    .child(sub),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .pt(px(8.))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(self.password.clone())
                            .when(self.creating, |d| d.child(self.confirm.clone()))
                            .when_some(self.error.clone(), |d, e| d.child(error_text(e)))
                            .child(
                                button("unlock", if self.busy { "Working…" } else { action }, Tone::Primary)
                                    .w_full()
                                    .h(px(34.))
                                    .when(self.busy, |b| b.opacity(0.7))
                                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                            )
                            .when(!self.creating, |d| {
                                d.child(div().pt(px(2.)).flex().justify_center().child(
                                    div()
                                        .id("forgot-password")
                                        .text_size(px(12.5))
                                        .text_color(Palette::accent())
                                        .cursor_pointer()
                                        .hover(|s| s.underline())
                                        .child("Forgot your password?")
                                        .on_click(cx.listener(|this, _, window, cx| this.show_reset(true, window, cx))),
                                ))
                            }),
                    )
                    .child(
                        div()
                            .pt(px(10.))
                            .text_center()
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(Palette::text_muted())
                            .child(note),
                    ),
            )
    }
}
