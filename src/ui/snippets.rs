//! The Snippets page: saved commands to run in a terminal.

use std::collections::BTreeMap;
use std::time::Duration;

use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, SharedString, Subscription,
    Task, Window, div, prelude::*, px,
};
use uuid::Uuid;

use super::hosts::Store;
use super::input::{InputEvent, TextInput};
use super::{
    Table, Tone, button, button_icon, checkbox, chip, empty_state, error_text, hint, icon, mono,
    page_header, section_label,
};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::vault::{Snippet, placeholders};

const TABLE: Table = Table {
    widths: &[0.3, 0.5, 0.2],
};

pub enum SnippetsEvent {
    /// Run this snippet in the terminal named by the page's target.
    Run(Snippet),
}

/// The form for the snippet being edited.
struct Form {
    id: Uuid,
    name: Entity<TextInput>,
    command: Entity<TextInput>,
    /// One field per `<name>` in the command, for the value it starts with.
    defaults: Vec<(String, Entity<TextInput>)>,
    runs_on: String,
    ask_first: bool,
    in_quick_connect: bool,
    confirm_delete: bool,
}

pub struct SnippetsPage {
    store: Entity<Store>,
    focus: FocusHandle,
    form: Option<Form>,
    /// The connected terminal a snippet would run in, by name.
    pub target: Option<String>,
    _save: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SnippetsEvent> for SnippetsPage {}

impl Focusable for SnippetsPage {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SnippetsPage {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![cx.observe(&store, |_, _, cx| cx.notify())];
        Self {
            store,
            focus: cx.focus_handle(),
            form: None,
            target: None,
            _save: None,
            _subscriptions: subscriptions,
        }
    }

    fn snippet(&self, id: Uuid, cx: &gpui::App) -> Option<Snippet> {
        self.store.read(cx).vault.data.snippets.iter().find(|s| s.id == id).cloned()
    }

    fn select(&mut self, snippet: Snippet, focus_name: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.flush(cx);
        let name = cx.new(|cx| TextInput::new("Restart service", 1, cx).with_text(&snippet.name));
        let command = cx.new(|cx| {
            TextInput::new("sudo systemctl restart <service>", 2, cx)
                .mono()
                .with_text(&snippet.command)
        });
        let mut subscriptions = Vec::new();
        for input in [&name, &command] {
            subscriptions.push(cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::Changed = event {
                    this.sync_defaults(window, cx);
                    this.schedule_save(cx);
                }
            }));
        }
        window.focus(&(if focus_name { &name } else { &command }).read(cx).focus_handle(cx));
        self.form = Some(Form {
            id: snippet.id,
            name,
            command,
            defaults: Vec::new(),
            runs_on: snippet.runs_on.clone(),
            ask_first: snippet.ask_first,
            in_quick_connect: snippet.in_quick_connect,
            confirm_delete: false,
        });
        self._subscriptions.truncate(1);
        self._subscriptions.extend(subscriptions);
        self.sync_defaults_from(&snippet.defaults, window, cx);
        cx.notify();
    }

    /// Keeps one default field per placeholder in the command.
    fn sync_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current: BTreeMap<String, String> = self
            .form
            .as_ref()
            .map(|f| {
                f.defaults
                    .iter()
                    .map(|(n, i)| (n.clone(), i.read(cx).text().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        self.sync_defaults_from(&current, window, cx);
    }

    fn sync_defaults_from(&mut self, values: &BTreeMap<String, String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        let names = placeholders(form.command.read(cx).text());
        if names.len() == form.defaults.len() && names.iter().zip(&form.defaults).all(|(a, (b, _))| a == b) {
            return;
        }
        let mut old: Vec<(String, Entity<TextInput>)> = std::mem::take(&mut form.defaults);
        for (i, name) in names.into_iter().enumerate() {
            let input = match old.iter().position(|(n, _)| *n == name) {
                Some(at) => old.remove(at).1,
                None => {
                    let value = values.get(&name).cloned().unwrap_or_default();
                    let input = cx.new(|cx| TextInput::new("Optional", 10 + i as isize, cx).mono().with_text(&value));
                    self._subscriptions.push(cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
                        if let InputEvent::Changed = event {
                            this.schedule_save(cx);
                        }
                    }));
                    input
                }
            };
            form.defaults.push((name, input));
        }
        cx.notify();
    }

    fn build(&self, cx: &gpui::App) -> Option<Snippet> {
        let form = self.form.as_ref()?;
        let mut snippet = self.snippet(form.id, cx)?;
        snippet.name = form.name.read(cx).text().trim().to_string();
        snippet.command = form.command.read(cx).text().to_string();
        snippet.runs_on = form.runs_on.clone();
        snippet.ask_first = form.ask_first;
        snippet.in_quick_connect = form.in_quick_connect;
        snippet.defaults = form
            .defaults
            .iter()
            .map(|(n, i)| (n.clone(), i.read(cx).text().to_string()))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        Some(snippet)
    }

    /// Saves a moment after the last change, so typing doesn't write the vault on every key.
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self._save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            this.update(cx, |this, cx| this.flush(cx)).ok();
        }));
        cx.notify();
    }

    /// Saves pending changes now.
    fn flush(&mut self, cx: &mut Context<Self>) {
        self._save = None;
        let Some(snippet) = self.build(cx) else { return };
        let unchanged = self.snippet(snippet.id, cx).is_some_and(|saved| {
            saved.name == snippet.name
                && saved.command == snippet.command
                && saved.runs_on == snippet.runs_on
                && saved.ask_first == snippet.ask_first
                && saved.in_quick_connect == snippet.in_quick_connect
                && saved.defaults == snippet.defaults
        });
        if !unchanged {
            self.store.update(cx, |s, cx| s.save_snippet(snippet, cx));
        }
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush(cx);
        let snippet = Snippet::new();
        if self.store.update(cx, |s, cx| s.save_snippet(snippet.clone(), cx)) {
            self.select(snippet, true, window, cx);
        }
    }

    fn duplicate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush(cx);
        let Some(mut copy) = self.form.as_ref().and_then(|f| self.snippet(f.id, cx)) else { return };
        copy.id = Uuid::new_v4();
        copy.name = format!("{} copy", copy.display_name());
        if self.store.update(cx, |s, cx| s.save_snippet(copy.clone(), cx)) {
            self.select(copy, true, window, cx);
        }
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        if !form.confirm_delete {
            form.confirm_delete = true;
            cx.notify();
            return;
        }
        let id = form.id;
        self._save = None;
        self.form = None;
        self.store.update(cx, |s, cx| s.delete_snippet(id, cx));
        cx.notify();
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        self.flush(cx);
        if let Some(snippet) = self.build(cx).filter(|s| !s.command.trim().is_empty()) {
            cx.emit(SnippetsEvent::Run(snippet));
        }
    }

    fn render_row(&self, snippet: &Snippet, selected: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let picked = snippet.clone();
        let runs_on = if snippet.runs_on.trim().is_empty() {
            "Any host".to_string()
        } else {
            snippet.runs_on.clone()
        };
        TABLE
            .row(
                SharedString::from(format!("snippet-{}", snippet.id)),
                vec![
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .min_w_0()
                        .child(icon(Icon::Terminal).size(px(15.)).text_color(Palette::accent()))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(Palette::text())
                                .child(if snippet.name.trim().is_empty() {
                                    "Untitled".to_string()
                                } else {
                                    snippet.name.clone()
                                }),
                        )
                        .into_any_element(),
                    mono(snippet.command.clone()).text_size(px(12.)).truncate().into_any_element(),
                    div().truncate().child(runs_on).into_any_element(),
                ],
                selected,
            )
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| this.select(picked.clone(), false, window, cx)))
    }

    fn render_form(&self, form: &Form, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let groups: Vec<String> = {
            let mut groups: Vec<String> = self
                .store
                .read(cx)
                .vault
                .data
                .hosts
                .iter()
                .map(|h| h.group.trim().to_string())
                .filter(|g| !g.is_empty())
                .collect();
            groups.sort();
            groups.dedup();
            if !form.runs_on.is_empty() && !groups.contains(&form.runs_on) {
                groups.push(form.runs_on.clone());
            }
            groups
        };
        let count = form.defaults.len();
        let summary = match count {
            0 => "Runs as written".to_string(),
            1 => "Asks for 1 value when run".to_string(),
            n => format!("Asks for {n} values when run"),
        };
        let title = {
            let name = form.name.read(cx).text().trim().to_string();
            if name.is_empty() { "New snippet".to_string() } else { name }
        };
        let runs_choice = |id: String, label: String, value: String, on: bool| {
            div()
                .id(SharedString::from(id))
                .h(px(26.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .text_size(px(12.5))
                .cursor_pointer()
                .map(|d| {
                    if on {
                        d.bg(Palette::accent_soft())
                            .border_color(Palette::accent_fill())
                            .text_color(Palette::accent())
                    } else {
                        d.border_color(Palette::border())
                            .text_color(Palette::text_muted())
                            .hover(|s| s.text_color(Palette::text()))
                    }
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(form) = &mut this.form {
                        form.runs_on = value.clone();
                    }
                    this.schedule_save(cx);
                }))
        };
        let target = self.target.clone();
        let runnable = target.is_some() && !form.command.read(cx).text().trim().is_empty();

        div()
            .w(px(380.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(Palette::border())
            .bg(Palette::sidebar())
            .child(
                div()
                    .px(px(20.))
                    .pt(px(18.))
                    .pb(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .border_b_1()
                    .border_color(Palette::border())
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(div().text_size(px(12.5)).text_color(Palette::text_muted()).child(summary)),
            )
            .child(
                div()
                    .id("snippet-form")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(20.))
                    .py(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(field("Name", form.name.clone().into_any_element()))
                    .child(
                        field("Command", form.command.clone().into_any_element()).child(hint(
                            "Type a name in angle brackets, like <service>, to ask for a value when it runs.",
                        )),
                    )
                    .children(form.defaults.iter().map(|(name, input)| {
                        field_owned(format!("Default for “{name}”"), input.clone().into_any_element())
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(section_label("Runs on"))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(runs_choice(
                                        "runs-any".into(),
                                        "Any host".into(),
                                        String::new(),
                                        form.runs_on.is_empty(),
                                    ))
                                    .children(groups.into_iter().map(|g| {
                                        let on = form.runs_on == g;
                                        runs_choice(format!("runs-{g}"), g.clone(), g, on)
                                    })),
                            )
                            .child(hint("A snippet for one group only shows up in Quick Connect on that group's hosts.")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(toggle(
                                checkbox("snippet-ask", "Ask before running", form.ask_first).on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if let Some(form) = &mut this.form {
                                            form.ask_first = !form.ask_first;
                                        }
                                        this.schedule_save(cx);
                                    },
                                )),
                                "Type the full command and wait for Enter.",
                            ))
                            .child(toggle(
                                checkbox("snippet-quick", "Show in Quick Connect", form.in_quick_connect).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        if let Some(form) = &mut this.form {
                                            form.in_quick_connect = !form.in_quick_connect;
                                        }
                                        this.schedule_save(cx);
                                    }),
                                ),
                                "Find this snippet from the Ctrl K palette.",
                            )),
                    )
                    .when_some(self.store.read(cx).error.clone(), |d, e| d.child(error_text(e))),
            )
            .child(
                div()
                    .px(px(20.))
                    .py(px(14.))
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(Palette::border())
                    .child(
                        button(
                            "snippet-run",
                            match &target {
                                Some(name) => format!("Run in {name}"),
                                None => "Run".to_string(),
                            },
                            Tone::Primary,
                        )
                        .child(button_icon(Icon::Play, Tone::Primary))
                        .when(!runnable, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| this.run(cx))),
                    )
                    .child(
                        button("snippet-duplicate", "Duplicate", Tone::Secondary)
                            .on_click(cx.listener(|this, _, window, cx| this.duplicate(window, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        button(
                            "snippet-delete",
                            if form.confirm_delete { "Click Again to Delete" } else { "Delete…" },
                            Tone::Danger,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
                    ),
            )
            .when(target.is_none(), |d| {
                d.child(
                    div()
                        .px(px(20.))
                        .pb(px(14.))
                        .child(hint("Open a terminal to run snippets from here, or press Ctrl Shift K in one.")),
                )
            })
    }
}

fn field(label: &'static str, control: gpui::AnyElement) -> gpui::Div {
    div().flex().flex_col().gap(px(6.)).child(section_label(label)).child(control)
}

fn field_owned(label: String, control: gpui::AnyElement) -> gpui::Div {
    div().flex().flex_col().gap(px(6.)).child(section_label(label)).child(control)
}

fn toggle(control: impl IntoElement, note: &'static str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(control)
        .child(div().pl(px(24.)).text_size(px(12.)).text_color(Palette::text_muted()).child(note))
}

impl Render for SnippetsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The snippet being edited may have been deleted elsewhere.
        if let Some(form) = &self.form
            && self.snippet(form.id, cx).is_none()
        {
            self.form = None;
        }
        let snippets = self.store.read(cx).vault.data.snippets.clone();
        let selected = self.form.as_ref().map(|f| f.id);
        let rows: Vec<_> = snippets
            .iter()
            .map(|s| self.render_row(s, Some(s.id) == selected, cx).into_any_element())
            .collect();
        let count = rows.len();
        let form = self.form.as_ref().map(|f| self.render_form(f, cx));

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .bg(Palette::app())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        page_header("Snippets", Some(count.to_string())).child(div().flex_1()).child(
                            button("new-snippet", "New Snippet", Tone::Primary)
                                .child(button_icon(Icon::Plus, Tone::Primary))
                                .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                        ),
                    )
                    .child(
                        div()
                            .id("snippet-list")
                            .flex_1()
                            .overflow_y_scroll()
                            .px(px(28.))
                            .pt(px(20.))
                            .pb(px(28.))
                            .flex()
                            .flex_col()
                            .gap(px(16.))
                            .map(|d| {
                                if rows.is_empty() {
                                    d.child(empty_state(
                                        "No snippets yet",
                                        "Save commands you run often, then run them in any terminal from the Ctrl K palette or the terminal's right-click menu.",
                                    ))
                                } else {
                                    d.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .child(TABLE.header(&["Name", "Command", "Runs on"]))
                                            .children(rows),
                                    )
                                }
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(12.5))
                                    .text_color(Palette::text_muted())
                                    .child("Placeholders like")
                                    .child(chip("<service>"))
                                    .child("ask for a value each time the snippet runs."),
                            ),
                    ),
            )
            .children(form)
    }
}
