//! Identities: a username and login method shared by several hosts.

use gpui::{
    Context, Entity, FocusHandle, Focusable, FontWeight, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use uuid::Uuid;

use super::auth::{AuthFields, AuthFieldsEvent};
use super::hosts::Store;
use super::input::{InputEvent, TextInput};
use super::{
    Tone, body, button, error_text, field, hint, icon, icon_button, page_header, section_label,
    side_panel,
};
use crate::assets::Icon;
use crate::theme::{Palette, avatar_color};
use crate::vault::{Auth, Identity};

struct Editor {
    id: Option<Uuid>,
    label: Entity<TextInput>,
    username: Entity<TextInput>,
    auth: Entity<AuthFields>,
    confirm_delete: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

pub struct IdentitiesPage {
    store: Entity<Store>,
    focus: FocusHandle,
    editor: Option<Editor>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for IdentitiesPage {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl IdentitiesPage {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![cx.observe(&store, |_, _, cx| cx.notify())];
        Self {
            store,
            focus: cx.focus_handle(),
            editor: None,
            _subscriptions: subscriptions,
        }
    }

    fn open(&mut self, identity: Option<Identity>, window: &mut Window, cx: &mut Context<Self>) {
        let i = identity.as_ref();
        let label = cx.new(|cx| {
            TextInput::new("Production deploy", 1, cx)
                .with_text(&i.map(|i| i.label.clone()).unwrap_or_default())
        });
        let username = cx.new(|cx| {
            TextInput::new("root", 2, cx).with_text(&i.map(|i| i.username.clone()).unwrap_or_default())
        });
        let store = self.store.clone();
        let auth = cx.new(|cx| AuthFields::new(store, i.map(|i| &i.auth), 3, cx));
        let mut subscriptions = Vec::new();
        for input in [&label, &username] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, _, cx| {
                    if let InputEvent::Submit = event {
                        this.save(cx);
                    }
                },
            ));
        }
        subscriptions.push(cx.subscribe(&auth, |this, _, _: &AuthFieldsEvent, cx| this.save(cx)));
        window.focus(&label.read(cx).focus_handle(cx));
        self.editor = Some(Editor {
            id: i.map(|i| i.id),
            label,
            username,
            auth,
            confirm_delete: false,
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor = None;
        window.focus(&self.focus);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else { return };
        let username = editor.username.read(cx).text().trim().to_string();
        if username.is_empty() {
            editor.error = Some("Enter a username".into());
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
            self.editor = None;
        } else if let Some(editor) = self.editor.as_mut() {
            editor.error = self.store.read(cx).error.clone();
        }
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else { return };
        let Some(id) = editor.id else { return };
        if !editor.confirm_delete {
            editor.confirm_delete = true;
            cx.notify();
            return;
        }
        if self.store.update(cx, |s, cx| s.delete_identity(id, cx)) {
            self.editor = None;
        }
        cx.notify();
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let editor = self.editor.as_ref()?;
        let editing = editor.id.is_some();
        let used_by = editor
            .id
            .map_or(0, |id| self.store.read(cx).vault.data.identity_usage(id));
        let (panel, header) = side_panel(
            "identity-editor",
            if editing { "Edit identity" } else { "New identity" },
        );
        Some(
            panel
                .child(header.child(
                    icon_button("close-identity", Icon::X)
                        .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                ))
                .child(
                    div()
                        .id("identity-body")
                        .flex_1()
                        .overflow_y_scroll()
                        .p(px(20.))
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .child(field("Label", editor.label.clone()))
                        .child(field("Username", editor.username.clone()))
                        .child(div().h(px(6.)))
                        .child(section_label("AUTHENTICATION"))
                        .child(editor.auth.clone())
                        .when(used_by > 0, |d| {
                            d.child(hint(format!(
                                "Changes apply to the {used_by} host{} using this identity.",
                                if used_by == 1 { "" } else { "s" }
                            )))
                        })
                        .when_some(editor.error.clone(), |d, e| d.child(error_text(e))),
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
                                    "delete-identity",
                                    if editor.confirm_delete { "Confirm delete" } else { "Delete" },
                                    Tone::Danger,
                                )
                                .px(px(10.))
                                .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
                            )
                        })
                        .child(div().flex_1())
                        .child(
                            button("save-identity", "Save", Tone::Primary)
                                .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn avatar(name: &str) -> gpui::Div {
    let tint = avatar_color(name);
    let mut soft = tint;
    soft.a = 0.15;
    div()
        .size(px(34.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(soft)
        .child(icon(Icon::User).size(px(16.)).text_color(tint))
}

impl Render for IdentitiesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = &self.store.read(cx).vault.data;
        let identities: Vec<(Identity, String, usize)> = data
            .identities
            .iter()
            .map(|i| (i.clone(), data.describe(&i.auth), data.identity_usage(i.id)))
            .collect();
        let suggestions: Vec<(Vec<Uuid>, String, String, String)> = data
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
                let user = if first.username.is_empty() {
                    "(your user name)".to_string()
                } else {
                    first.username.clone()
                };
                let label = match &first.auth {
                    Auth::Auto => first.username.clone(),
                    _ => format!("{} · {}", first.username, method.to_lowercase()),
                };
                Some((ids, label, format!("{user} · {method}"), names.join(", ")))
            })
            .collect();
        let selected = self.editor.as_ref().and_then(|e| e.id);

        let header = page_header("Identities", Some(identities.len())).child(
            button("new-identity", "New identity", Tone::Primary)
                .child(icon(Icon::Plus).text_color(Palette::accent_text()))
                .on_click(cx.listener(|this, _, window, cx| this.open(None, window, cx))),
        );

        let suggestion_box = (!suggestions.is_empty()).then(|| {
            div()
                .p(px(14.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .rounded(px(8.))
                .border_1()
                .border_color(Palette::border())
                .bg(Palette::sidebar())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon(Icon::Sparkle).size(px(14.)).text_color(Palette::accent()))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(Palette::text_muted())
                                .child("These hosts log in the same way. Turn each group into one identity?"),
                        ),
                )
                .children(suggestions.into_iter().enumerate().map(|(i, (ids, label, title, hosts))| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(div().text_size(px(13.)).truncate().child(title))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(Palette::text_faint())
                                        .truncate()
                                        .child(hosts),
                                ),
                        )
                        .child(
                            button(SharedString::from(format!("merge-{i}")), "Create identity", Tone::Secondary)
                                .h(px(28.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.store
                                        .update(cx, |s, cx| s.merge_identity(&ids, label.clone(), cx));
                                })),
                        )
                }))
        });

        let cards: Vec<_> = identities
            .into_iter()
            .map(|(identity, method, used)| {
                let name = identity.display_name().to_string();
                let is_selected = selected == Some(identity.id);
                let open = identity.clone();
                div()
                    .id(SharedString::from(format!("identity-{}", identity.id)))
                    .w(px(272.))
                    .h(px(60.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .cursor_pointer()
                    .map(|d| {
                        if is_selected {
                            d.bg(Palette::surface_hover()).border_color(Palette::border_strong())
                        } else {
                            d.bg(Palette::surface())
                                .border_color(Palette::border())
                                .hover(|s| s.bg(Palette::surface_hover()).border_color(Palette::border_strong()))
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.open(Some(open.clone()), window, cx)))
                    .child(avatar(&name))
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
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(Palette::text_faint())
                                    .truncate()
                                    .child(format!("{} · {method}", identity.username)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(Palette::text_faint())
                            .child(format!("{used} host{}", if used == 1 { "" } else { "s" })),
                    )
            })
            .collect();
        let empty = cards.is_empty();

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
                    .child(
                        div()
                            .id("identity-list")
                            .flex_1()
                            .overflow_y_scroll()
                            .px(px(28.))
                            .pb(px(28.))
                            .flex()
                            .flex_col()
                            .gap(px(18.))
                            .children(suggestion_box)
                            .when(empty, |d| {
                                d.child(
                                    div()
                                        .pt(px(40.))
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .gap(px(12.))
                                        .child(super::badge(Icon::User, Palette::text_muted()))
                                        .child(
                                            div()
                                                .text_size(px(15.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child("No identities yet"),
                                        )
                                        .child(body(
                                            "An identity is a username with a password or key. Link it to many hosts and change it in one place.",
                                        )),
                                )
                            })
                            .child(div().flex().flex_wrap().gap(px(10.)).children(cards)),
                    ),
            )
            .children(self.render_editor(cx))
    }
}
