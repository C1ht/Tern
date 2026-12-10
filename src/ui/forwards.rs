//! The Port Forwarding page, and the forwards running behind it.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui::{
    ClipboardItem, Context, Entity, FocusHandle, Focusable, FontWeight, MouseButton, MouseDownEvent,
    Pixels, Point, SharedString, Subscription, Task, Window, anchored, deferred, div, prelude::*, px,
};
use uuid::Uuid;

use super::hosts::{HostsPage, Store};
use super::input::{InputEvent, TextInput};
use super::{
    Table, Tone, button, button_icon, checkbox, chip, dialog, dialog_body, dialog_footer,
    dialog_header, dialog_intro, empty_state, error_text, form, form_row, hint, icon, menu,
    menu_item, modal, mono, page_header, section_label, segment, segmented, value_box,
};
use crate::assets::Icon;
use crate::forward;
use crate::ssh::{Command, Event, HostKeyQuestion, Prompt};
use crate::theme::Palette;
use crate::vault::{Forward, ForwardKind, Secret};

const TABLE: Table = Table {
    widths: &[0.22, 0.11, 0.18, 0.21, 0.16, 0.12],
};

/// Seconds between reconnection attempts; the last one repeats.
const BACKOFF: [u64; 6] = [2, 5, 10, 20, 30, 60];

enum State {
    Starting(String),
    HostKey(HostKeyQuestion),
    Prompt {
        prompt: Prompt,
        inputs: Vec<Entity<TextInput>>,
        focused: bool,
        _subscriptions: Vec<Subscription>,
    },
    Active(Instant),
    Retrying {
        reason: String,
        seconds_left: u64,
    },
    Failed(String),
}

struct Runner {
    running: forward::Running,
    state: State,
    attempt: u32,
    _pump: Task<()>,
    _retry: Option<Task<()>>,
}

/// The new or edit forward dialog.
struct Editor {
    id: Option<Uuid>,
    name: Entity<TextInput>,
    kind: ForwardKind,
    listen_host: Entity<TextInput>,
    listen_port: Entity<TextInput>,
    target_host: Entity<TextInput>,
    target_port: Entity<TextInput>,
    host: Option<Uuid>,
    auto_start: bool,
    allow_lan: bool,
    host_menu: Option<Point<Pixels>>,
    confirm_delete: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

pub struct ForwardsPage {
    store: Entity<Store>,
    focus: FocusHandle,
    runners: HashMap<Uuid, Runner>,
    selected: Option<Uuid>,
    editor: Option<Editor>,
    _tick: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for ForwardsPage {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    match secs {
        0..60 => "less than a minute".into(),
        60..3600 => format!("{} min", secs / 60),
        3600..86400 => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
        _ => format!("{} days", secs / 86400),
    }
}

impl ForwardsPage {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        // Keeps "active for N min" and connection counts fresh.
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                if this.update(cx, |this, cx| if !this.runners.is_empty() { cx.notify() }).is_err() {
                    break;
                }
            }
        });
        let subscriptions = vec![cx.observe(&store, |_, _, cx| cx.notify())];
        let mut page = Self {
            store,
            focus: cx.focus_handle(),
            runners: HashMap::new(),
            selected: None,
            editor: None,
            _tick: tick,
            _subscriptions: subscriptions,
        };
        let auto: Vec<Uuid> = page
            .store
            .read(cx)
            .vault
            .data
            .forwards
            .iter()
            .filter(|f| f.auto_start)
            .map(|f| f.id)
            .collect();
        for id in auto {
            page.start(id, cx);
        }
        page
    }

    /// Forwards that wait for an answer (a password or a host key).
    pub fn needs_attention(&self) -> bool {
        self.runners
            .values()
            .any(|r| matches!(r.state, State::HostKey(_) | State::Prompt { .. } | State::Failed(_)))
    }

    pub fn active_count(&self) -> usize {
        self.runners.values().filter(|r| matches!(r.state, State::Active(_))).count()
    }

    fn forward(&self, id: Uuid, cx: &gpui::App) -> Option<Forward> {
        self.store.read(cx).vault.data.forwards.iter().find(|f| f.id == id).cloned()
    }

    fn start(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let attempt = self.runners.get(&id).map_or(0, |r| r.attempt);
        self.runners.remove(&id);
        let Some(forward) = self.forward(id, cx) else { return };
        let data = &self.store.read(cx).vault.data;
        let Some(host) = data.host(forward.host).cloned() else {
            self.runners.remove(&id);
            return;
        };
        let credentials = data.credentials(&host);
        let running = forward::start(host.clone(), credentials, forward);
        let events = running.session.events.clone();
        let pump = cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this.update(cx, |this, cx| this.handle(id, event, cx)).is_err() {
                    break;
                }
            }
        });
        self.runners.insert(
            id,
            Runner {
                running,
                state: State::Starting(format!("Connecting to {}", host.display_name())),
                attempt,
                _pump: pump,
                _retry: None,
            },
        );
        cx.notify();
    }

    fn stop(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(runner) = self.runners.remove(&id) {
            runner.running.session.send(Command::Close);
        }
        cx.notify();
    }

    fn toggle(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.runners.contains_key(&id) {
            self.stop(id, cx);
        } else {
            self.start(id, cx);
        }
    }

    fn handle(&mut self, id: Uuid, event: Event, cx: &mut Context<Self>) {
        let Some(runner) = self.runners.get_mut(&id) else { return };
        match event {
            Event::Status(text) => runner.state = State::Starting(text),
            Event::HostKeyUnknown(question) => runner.state = State::HostKey(question),
            Event::HostKeyChanged { .. } => {
                runner.state = State::Failed(
                    "The server's host key has changed. Connect from a terminal tab to review it.".into(),
                )
            }
            Event::Prompt(prompt) => {
                let inputs: Vec<Entity<TextInput>> = prompt
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        cx.new(|cx| {
                            let input = TextInput::new("", i as isize + 1, cx);
                            if f.echo { input } else { input.masked() }
                        })
                    })
                    .collect();
                let subscriptions = inputs
                    .iter()
                    .map(|input| {
                        cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                            if let InputEvent::Submit = event {
                                this.answer_prompt(id, true, cx);
                            }
                        })
                    })
                    .collect();
                runner.state = State::Prompt {
                    prompt,
                    inputs,
                    focused: false,
                    _subscriptions: subscriptions,
                };
                self.selected = Some(id);
            }
            Event::Connected => {
                runner.attempt = 0;
                runner.state = State::Active(Instant::now());
            }
            Event::Lost(reason) => self.retry(id, reason, cx),
            Event::Closed(Some(reason)) if runner.attempt > 0 && !permanent(&reason) => {
                self.retry(id, reason, cx)
            }
            Event::Closed(reason) => {
                runner.state = State::Failed(reason.unwrap_or_else(|| "Stopped".into()));
            }
            _ => {}
        }
        cx.notify();
    }

    fn retry(&mut self, id: Uuid, reason: String, cx: &mut Context<Self>) {
        let Some(runner) = self.runners.get_mut(&id) else { return };
        let delay = BACKOFF[(runner.attempt as usize).min(BACKOFF.len() - 1)];
        runner.attempt += 1;
        runner.state = State::Retrying {
            reason,
            seconds_left: delay,
        };
        runner._retry = Some(cx.spawn(async move |this, cx| {
            for left in (0..delay).rev() {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let waiting = this
                    .update(cx, |this, cx| match this.runners.get_mut(&id).map(|r| &mut r.state) {
                        Some(State::Retrying { seconds_left, .. }) => {
                            *seconds_left = left;
                            cx.notify();
                            true
                        }
                        _ => false,
                    })
                    .unwrap_or(false);
                if !waiting {
                    return;
                }
            }
            this.update(cx, |this, cx| this.start(id, cx)).ok();
        }));
    }

    fn answer_host_key(&mut self, id: Uuid, trust: bool, cx: &mut Context<Self>) {
        let Some(runner) = self.runners.get_mut(&id) else { return };
        let state = std::mem::replace(&mut runner.state, State::Starting("Verifying".into()));
        if let State::HostKey(question) = state {
            question.answer(trust);
        }
        cx.notify();
    }

    fn answer_prompt(&mut self, id: Uuid, accept: bool, cx: &mut Context<Self>) {
        let Some(runner) = self.runners.get_mut(&id) else { return };
        let state = std::mem::replace(&mut runner.state, State::Starting("Signing in".into()));
        if let State::Prompt { prompt, inputs, .. } = state {
            let values: Option<Vec<Secret>> = accept.then(|| inputs.iter().map(|i| i.read(cx).secret()).collect());
            for input in &inputs {
                input.update(cx, |i, cx| i.clear(cx));
            }
            prompt.answer(values);
        }
        cx.notify();
    }

    fn open_editor(&mut self, existing: Option<Forward>, window: &mut Window, cx: &mut Context<Self>) {
        let f = existing.as_ref();
        let name = cx.new(|cx| TextInput::new("Postgres", 1, cx).with_text(&f.map(|f| f.name.clone()).unwrap_or_default()));
        let listen_host = cx.new(|cx| {
            TextInput::new("localhost", 2, cx)
                .mono()
                .with_text(&f.map(|f| f.listen_host.clone()).unwrap_or_else(|| "localhost".into()))
        });
        let listen_port = cx.new(|cx| {
            TextInput::new("5432", 3, cx)
                .mono()
                .with_text(&f.map(|f| f.listen_port.to_string()).unwrap_or_default())
        });
        let target_host = cx.new(|cx| {
            TextInput::new("10.0.4.12 or localhost", 4, cx)
                .mono()
                .with_text(&f.map(|f| f.target_host.clone()).unwrap_or_default())
        });
        let target_port = cx.new(|cx| {
            TextInput::new("5432", 5, cx)
                .mono()
                .with_text(&f.map(|f| if f.target_port == 0 { String::new() } else { f.target_port.to_string() }).unwrap_or_default())
        });
        let mut subscriptions = Vec::new();
        for input in [&name, &listen_host, &listen_port, &target_host, &target_port] {
            subscriptions.push(cx.subscribe_in(input, window, |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Submit => this.save(cx),
                InputEvent::Changed => cx.notify(),
            }));
        }
        window.focus(&name.read(cx).focus_handle(cx));
        let first_host = self.store.read(cx).vault.data.hosts.first().map(|h| h.id);
        self.editor = Some(Editor {
            id: f.map(|f| f.id),
            name,
            kind: f.map_or(ForwardKind::Local, |f| f.kind),
            listen_host,
            listen_port,
            target_host,
            target_port,
            host: f.map(|f| f.host).or(first_host),
            auto_start: f.is_some_and(|f| f.auto_start),
            allow_lan: f.is_some_and(|f| f.allow_lan),
            host_menu: None,
            confirm_delete: false,
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn build(&self, cx: &gpui::App) -> Result<Forward, String> {
        let editor = self.editor.as_ref().ok_or("No editor")?;
        let port = |input: &Entity<TextInput>, what: &str| -> Result<u16, String> {
            input
                .read(cx)
                .text()
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or_else(|| format!("{what} must be a number between 1 and 65535"))
        };
        let host = editor.host.ok_or("Pick the host to go through")?;
        let listen_port = port(&editor.listen_port, "The listening port")?;
        let (target_host, target_port) = if editor.kind == ForwardKind::Dynamic {
            (String::new(), 0)
        } else {
            let target = editor.target_host.read(cx).text().trim().to_string();
            if target.is_empty() || target.contains(char::is_whitespace) {
                return Err("Enter the address to forward to".into());
            }
            (target, port(&editor.target_port, "The destination port")?)
        };
        let listen_host = editor.listen_host.read(cx).text().trim().to_string();
        let mut name = editor.name.read(cx).text().trim().to_string();
        if name.is_empty() {
            name = match editor.kind {
                ForwardKind::Dynamic => format!("SOCKS proxy {listen_port}"),
                _ => format!("{target_host}:{target_port}"),
            };
        }
        Ok(Forward {
            id: editor.id.unwrap_or_else(Uuid::new_v4),
            name,
            kind: editor.kind,
            host,
            listen_host: if listen_host.is_empty() { "localhost".into() } else { listen_host },
            listen_port,
            target_host,
            target_port,
            auto_start: editor.auto_start,
            allow_lan: editor.allow_lan,
        })
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let forward = match self.build(cx) {
            Ok(forward) => forward,
            Err(err) => {
                if let Some(editor) = &mut self.editor {
                    editor.error = Some(err);
                }
                cx.notify();
                return;
            }
        };
        let clash = self.store.read(cx).vault.data.forwards.iter().any(|f| {
            f.id != forward.id
                && f.kind != ForwardKind::Remote
                && forward.kind != ForwardKind::Remote
                && f.listen_port == forward.listen_port
        });
        if clash {
            if let Some(editor) = &mut self.editor {
                editor.error = Some(format!("Another forward already listens on port {}", forward.listen_port));
            }
            cx.notify();
            return;
        }
        let id = forward.id;
        let was_running = self.runners.contains_key(&id);
        let is_new = self.editor.as_ref().is_some_and(|e| e.id.is_none());
        if self.store.update(cx, |s, cx| s.save_forward(forward, cx)) {
            self.editor = None;
            self.selected = Some(id);
            // New forwards start right away; running ones restart with the changes.
            if is_new || was_running {
                if let Some(runner) = self.runners.get_mut(&id) {
                    runner.attempt = 0;
                }
                self.stop(id, cx);
                self.start(id, cx);
            }
        } else if let Some(editor) = &mut self.editor {
            editor.error = self.store.read(cx).error.clone();
        }
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.editor else { return };
        let Some(id) = editor.id else { return };
        if !editor.confirm_delete {
            editor.confirm_delete = true;
            cx.notify();
            return;
        }
        self.stop(id, cx);
        self.editor = None;
        self.store.update(cx, |s, cx| s.delete_forward(id, cx));
        cx.notify();
    }

    /// One line about what a forward is doing.
    fn status(&self, id: Uuid) -> (String, gpui::Hsla) {
        match self.runners.get(&id).map(|r| &r.state) {
            None => ("Stopped".into(), Palette::text_muted()),
            Some(State::Starting(text)) => (format!("{text}…"), Palette::warning()),
            Some(State::HostKey(_)) => ("Waiting for you to trust the server".into(), Palette::warning()),
            Some(State::Prompt { .. }) => ("Waiting for you to sign in".into(), Palette::warning()),
            Some(State::Active(since)) => {
                let connections = self.runners[&id].running.connections.load(Ordering::Relaxed);
                let mut text = format!("Active for {}", format_duration(since.elapsed()));
                if connections > 0 {
                    text.push_str(&format!(
                        " · {connections} connection{}",
                        if connections == 1 { "" } else { "s" }
                    ));
                }
                (text, Palette::success())
            }
            Some(State::Retrying { reason, seconds_left }) => {
                (format!("{reason}. Retrying in {seconds_left} s"), Palette::warning())
            }
            Some(State::Failed(reason)) => (reason.clone(), Palette::danger()),
        }
    }

    fn render_switch(&self, id: Uuid, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let on = self.runners.contains_key(&id);
        div()
            .id(SharedString::from(format!("switch-{id}")))
            .w(px(32.))
            .h(px(18.))
            .flex_none()
            .rounded_full()
            .p(px(2.))
            .flex()
            .cursor_pointer()
            .bg(if on { Palette::accent_fill() } else { Palette::control() })
            .when(on, |d| d.justify_end())
            .child(div().size(px(14.)).rounded_full().bg(gpui::white()).shadow_sm())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle(id, cx);
            }))
    }

    fn render_detail(&self, forward: &Forward, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = forward.id;
        let data = &self.store.read(cx).vault.data;
        let host = data.host(forward.host).cloned();
        let host_name = host.as_ref().map_or("Deleted host".to_string(), |h| h.display_name().to_string());
        let host_address = host.as_ref().map_or(String::new(), |h| {
            if h.port == 22 { h.hostname.clone() } else { format!("{}:{}", h.hostname, h.port) }
        });
        // Name the destination after a saved host with that address, if there is one.
        let target_name = data
            .hosts
            .iter()
            .find(|h| h.hostname == forward.target_host.trim())
            .map(|h| h.display_name().to_string());
        let running = self.runners.contains_key(&id);
        let (status, color) = self.status(id);
        let address = match forward.kind {
            ForwardKind::Dynamic => format!("socks5://{}", forward.listen_address()),
            _ => forward.listen_address(),
        };

        let node = |title: String, detail: String, glyph: Icon| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(12.))
                .py(px(10.))
                .rounded(px(9.))
                .bg(Palette::app())
                .border_1()
                .border_color(Palette::border())
                .child(icon(glyph).size(px(16.)).text_color(Palette::accent()))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().text_size(px(12.5)).text_color(Palette::text_muted()).child(title))
                        .child(mono(detail).text_size(px(12.5)).truncate().text_color(Palette::text())),
                )
        };
        let arrow = || icon(Icon::ChevronRight).size(px(16.)).flex_none().text_color(Palette::text_faint());
        let path: Vec<gpui::Div> = match forward.kind {
            ForwardKind::Local => vec![
                node("This computer".into(), forward.listen_address(), Icon::Monitor),
                node(host_name.clone(), host_address.clone(), Icon::Server),
                node(target_name.unwrap_or_else(|| "Destination".into()), forward.target_address(), Icon::Server),
            ],
            ForwardKind::Remote => vec![
                node(format!("{host_name} listens"), forward.listen_address(), Icon::Server),
                node("Through the tunnel".into(), host_address.clone(), Icon::Lock),
                node("This computer reaches".into(), forward.target_address(), Icon::Monitor),
            ],
            ForwardKind::Dynamic => vec![
                node("SOCKS proxy here".into(), forward.listen_address(), Icon::Monitor),
                node(host_name.clone(), host_address.clone(), Icon::Server),
                node("Any destination".into(), "chosen by each app".into(), Icon::Sparkle),
            ],
        };
        let mut path_row = div().flex().items_center().gap(px(8.));
        let count = path.len();
        for (i, n) in path.into_iter().enumerate() {
            path_row = path_row.child(n);
            if i + 1 < count {
                path_row = path_row.child(arrow());
            }
        }
        let edit = forward.clone();
        let reach = if forward.allow_lan {
            "Accepts connections from your network"
        } else {
            "Accepts connections from this computer only"
        };

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(18.))
            .rounded(px(12.))
            .bg(Palette::surface())
            .border_1()
            .border_color(Palette::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_baseline()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(forward.name.clone()),
                            )
                            .child(div().min_w_0().truncate().text_size(px(12.5)).text_color(color).child(status)),
                    )
                    .child(
                        button("forward-copy", "Copy Address", Tone::Secondary)
                            .child(button_icon(Icon::Copy, Tone::Secondary))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
                            })),
                    )
                    .child(
                        button("forward-edit", "Edit", Tone::Secondary)
                            .on_click(cx.listener(move |this, _, window, cx| this.open_editor(Some(edit.clone()), window, cx))),
                    )
                    .child(
                        button("forward-toggle", if running { "Stop" } else { "Start" }, if running { Tone::Secondary } else { Tone::Primary })
                            .child(button_icon(if running { Icon::Pause } else { Icon::Play }, if running { Tone::Secondary } else { Tone::Primary }))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle(id, cx))),
                    ),
            )
            .child(path_row)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(chip(if forward.auto_start { "Starts when Tern unlocks" } else { "Starts when you turn it on" }))
                    .child(chip("Reconnects automatically"))
                    .child(chip(reach)),
            )
    }

    fn render_row(&self, forward: &Forward, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = forward.id;
        let through = self
            .store
            .read(cx)
            .vault
            .data
            .host(forward.host)
            .map_or("Deleted host".to_string(), |h| h.display_name().to_string());
        let (status, color) = self.status(id);
        let running = self.runners.contains_key(&id);
        let selected = self.selected == Some(id);
        TABLE
            .row(
                SharedString::from(format!("forward-{id}")),
                vec![
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().text_color(Palette::text()).child(forward.name.clone()))
                        .when(running, |d| {
                            d.child(div().truncate().text_size(px(11.5)).text_color(color).child(status))
                        })
                        .into_any_element(),
                    div().child(forward.kind.label()).into_any_element(),
                    mono(forward.listen_address()).text_size(px(12.)).truncate().into_any_element(),
                    mono(forward.target_address()).text_size(px(12.)).truncate().into_any_element(),
                    div().truncate().child(through).into_any_element(),
                    self.render_switch(id, cx).into_any_element(),
                ],
                selected,
            )
            .h(px(46.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(id);
                cx.notify();
            }))
    }

    fn render_editor(&self, editor: &Editor, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let kind = editor.kind;
        let data = &self.store.read(cx).vault.data;
        let host = editor.host.and_then(|id| data.host(id)).cloned();
        let listen = format!(
            "{}:{}",
            {
                let h = editor.listen_host.read(cx).text().trim();
                if h.is_empty() { "localhost".to_string() } else { h.to_string() }
            },
            {
                let p = editor.listen_port.read(cx).text().trim();
                if p.is_empty() { "…".to_string() } else { p.to_string() }
            }
        );
        let target = format!(
            "{}:{}",
            {
                let h = editor.target_host.read(cx).text().trim();
                if h.is_empty() { "…".to_string() } else { h.to_string() }
            },
            {
                let p = editor.target_port.read(cx).text().trim();
                if p.is_empty() { "…".to_string() } else { p.to_string() }
            }
        );
        let through = host.as_ref().map_or("…".to_string(), |h| h.display_name().to_string());
        let explain = match kind {
            ForwardKind::Local => format!("Opening {listen} on this computer will reach {target} through {through}."),
            ForwardKind::Remote => format!("Opening {listen} on {through} will reach {target} on this computer."),
            ForwardKind::Dynamic => format!(
                "Apps set to use the SOCKS proxy {listen} will reach any address through {through}."
            ),
        };
        let kind_segment = |id: &'static str, label: &'static str, value: ForwardKind| {
            segment(id, label, kind == value).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(editor) = &mut this.editor {
                    editor.kind = value;
                }
                cx.notify();
            }))
        };
        let port_pair = |host_input: &Entity<TextInput>, port_input: &Entity<TextInput>| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().child(host_input.clone()))
                .child(div().text_size(px(12.5)).text_color(Palette::text_muted()).child("Port"))
                .child(div().w(px(84.)).flex_none().child(port_input.clone()))
        };
        let host_button = div()
            .id("forward-host")
            .h(px(30.))
            .px(px(9.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(7.))
            .bg(Palette::field())
            .border_1()
            .border_color(Palette::border())
            .cursor_pointer()
            .map(|d| match &host {
                Some(h) => d
                    .child(HostsPage::tile(h, 18.))
                    .child(div().flex_1().min_w_0().truncate().child(h.display_name().to_string()))
                    .child(mono(h.address()).text_size(px(12.)).text_color(Palette::text_muted())),
                None => d.child(div().flex_1().text_color(Palette::text_muted()).child("Pick a host")),
            })
            .child(icon(Icon::ChevronDown).size(px(14.)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if let Some(editor) = &mut this.editor {
                        editor.host_menu = match editor.host_menu {
                            Some(_) => None,
                            None => Some(event.position),
                        };
                    }
                    cx.notify();
                }),
            );
        let editing = editor.id.is_some();
        let running = editor.id.is_some_and(|id| self.runners.contains_key(&id));

        dialog(540.)
            .key_context("Editor")
            .on_action(cx.listener(|this, _: &super::hosts::CloseEditor, _, cx| {
                this.editor = None;
                cx.notify();
            }))
            .child(dialog_header(
                Icon::Shield,
                Palette::accent(),
                if editing { "Edit port forward" } else { "New port forward" },
                None,
            ))
            .child(
                dialog_body().child(
                    form()
                        .child(form_row("Name", editor.name.clone()))
                        .child(form_row(
                            "Type",
                            segmented()
                                .child(kind_segment("kind-local", "Local", ForwardKind::Local))
                                .child(kind_segment("kind-remote", "Remote", ForwardKind::Remote))
                                .child(kind_segment("kind-dynamic", "Dynamic", ForwardKind::Dynamic)),
                        ))
                        .child(form_row(
                            if kind == ForwardKind::Remote { "Server listens on" } else { "Listen on" },
                            port_pair(&editor.listen_host, &editor.listen_port),
                        ))
                        .when(kind != ForwardKind::Dynamic, |d| {
                            d.child(form_row(
                                if kind == ForwardKind::Remote { "Forward to (here)" } else { "Forward to" },
                                port_pair(&editor.target_host, &editor.target_port),
                            ))
                        })
                        .child(form_row("Through", host_button))
                        .child(form_row(
                            "Start",
                            checkbox("forward-auto", "When Tern unlocks", editor.auto_start).on_click(cx.listener(
                                |this, _, _, cx| {
                                    if let Some(editor) = &mut this.editor {
                                        editor.auto_start = !editor.auto_start;
                                    }
                                    cx.notify();
                                },
                            )),
                        ))
                        .child(form_row(
                            "Sharing",
                            checkbox(
                                "forward-lan",
                                if kind == ForwardKind::Remote {
                                    "Let other machines reach the server's port"
                                } else {
                                    "Allow other devices on my network"
                                },
                                editor.allow_lan,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(editor) = &mut this.editor {
                                    editor.allow_lan = !editor.allow_lan;
                                }
                                cx.notify();
                            })),
                        )),
                )
                .child(hint(explain))
                .when_some(editor.error.clone(), |d, e| d.child(error_text(e))),
            )
            .child(
                dialog_footer()
                    .when(editing, |d| {
                        d.child(
                            button(
                                "forward-delete",
                                if editor.confirm_delete { "Click Again to Delete" } else { "Delete" },
                                Tone::Danger,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(button("forward-cancel", "Cancel", Tone::Secondary).on_click(cx.listener(|this, _, _, cx| {
                        this.editor = None;
                        cx.notify();
                    })))
                    .child(
                        button(
                            "forward-save",
                            match (editing, running) {
                                (false, _) => "Create and Start",
                                (true, true) => "Save and Restart",
                                (true, false) => "Save",
                            },
                            Tone::Primary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }

    fn render_host_menu(&self, position: Point<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let hosts = self.store.read(cx).vault.data.hosts.clone();
        let items: Vec<_> = hosts
            .into_iter()
            .map(|h| {
                let id = h.id;
                menu_item(SharedString::from(format!("through-{id}")), h.display_name().to_string(), None, false)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(editor) = &mut this.editor {
                            editor.host = Some(id);
                            editor.host_menu = None;
                        }
                        cx.notify();
                    }))
            })
            .collect();
        deferred(
            anchored().position(position).snap_to_window_with_margin(px(8.)).child(
                menu("through-menu")
                    .max_h(px(320.))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        if let Some(editor) = &mut this.editor {
                            editor.host_menu = None;
                        }
                        cx.notify();
                    }))
                    .children(items),
            ),
        )
        .with_priority(3)
    }

    /// The question a forward is waiting on, if any.
    fn render_question(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (id, runner) = self
            .runners
            .iter_mut()
            .find(|(_, r)| matches!(r.state, State::HostKey(_) | State::Prompt { .. }))?;
        let id = *id;
        let name = self
            .store
            .read(cx)
            .vault
            .data
            .forwards
            .iter()
            .find(|f| f.id == id)
            .map_or("a forward".to_string(), |f| f.name.clone());
        match &mut runner.state {
            State::HostKey(question) => Some(
                dialog(500.)
                    .child(dialog_intro(
                        Icon::Shield,
                        Palette::accent(),
                        "Trust this server?".to_string(),
                        format!(
                            "The port forward “{name}” connects to a server Tern hasn't seen before. Compare the fingerprint with one from a source you trust."
                        ),
                    ))
                    .child(dialog_body().child(value_box(
                        format!("{} fingerprint", question.algorithm),
                        question.fingerprint.clone(),
                    )))
                    .child(
                        dialog_footer()
                            .child(div().flex_1())
                            .child(
                                button("fwd-key-no", "Cancel", Tone::Secondary)
                                    .on_click(cx.listener(move |this, _, _, cx| this.answer_host_key(id, false, cx))),
                            )
                            .child(
                                button("fwd-key-yes", "Trust and Connect", Tone::Primary)
                                    .on_click(cx.listener(move |this, _, _, cx| this.answer_host_key(id, true, cx))),
                            ),
                    )
                    .into_any_element(),
            ),
            State::Prompt { prompt, inputs, focused, .. } => {
                if !*focused {
                    *focused = true;
                    if let Some(first) = inputs.first() {
                        window.focus(&first.read(cx).focus_handle(cx));
                    }
                }
                let labels: Vec<String> = prompt.fields.iter().map(|f| f.label.clone()).collect();
                let detail = if prompt.detail.is_empty() {
                    format!("The port forward “{name}” needs you to sign in.")
                } else {
                    prompt.detail.clone()
                };
                Some(
                    dialog(460.)
                        .child(dialog_intro(Icon::Lock, Palette::accent(), prompt.title.clone(), detail))
                        .child(dialog_body().children(inputs.iter().zip(labels).map(|(input, label)| {
                            div().flex().flex_col().gap(px(6.)).child(section_label(label)).child(input.clone())
                        })))
                        .child(
                            dialog_footer()
                                .child(div().flex_1())
                                .child(
                                    button("fwd-prompt-no", "Cancel", Tone::Secondary)
                                        .on_click(cx.listener(move |this, _, _, cx| this.answer_prompt(id, false, cx))),
                                )
                                .child(
                                    button("fwd-prompt-yes", "Sign In", Tone::Primary)
                                        .on_click(cx.listener(move |this, _, _, cx| this.answer_prompt(id, true, cx))),
                                ),
                        )
                        .into_any_element(),
                )
            }
            _ => None,
        }
    }
}

/// Failures another attempt won't fix.
fn permanent(reason: &str) -> bool {
    let reason = reason.to_lowercase();
    ["cancelled", "permission denied", "rejected", "host key", "not trusted", "already in use", "refused to listen", "administrator"]
        .iter()
        .any(|word| reason.contains(word))
}

impl Render for ForwardsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let forwards = self.store.read(cx).vault.data.forwards.clone();
        // Forget forwards that were deleted.
        self.runners.retain(|id, _| forwards.iter().any(|f| f.id == *id));
        if self.selected.is_none_or(|id| !forwards.iter().any(|f| f.id == id)) {
            self.selected = forwards
                .iter()
                .find(|f| self.runners.contains_key(&f.id))
                .or(forwards.first())
                .map(|f| f.id);
        }
        let detail = self
            .selected
            .and_then(|id| forwards.iter().find(|f| f.id == id))
            .map(|f| self.render_detail(f, cx));
        let rows: Vec<_> = forwards.iter().map(|f| self.render_row(f, cx).into_any_element()).collect();
        let no_hosts = self.store.read(cx).vault.data.hosts.is_empty();
        let editor_view = self.editor.as_ref().map(|e| self.render_editor(e, cx));
        let host_menu = self
            .editor
            .as_ref()
            .and_then(|e| e.host_menu)
            .map(|p| self.render_host_menu(p, cx));
        let question = self.render_question(window, cx);

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(Palette::app())
            .child(
                page_header("Port Forwarding", Some(forwards.len().to_string())).child(div().flex_1()).child(
                    button("new-forward", "New Forward", Tone::Primary)
                        .child(button_icon(Icon::Plus, Tone::Primary))
                        .when(no_hosts, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !no_hosts {
                                this.open_editor(None, window, cx);
                            }
                        })),
                ),
            )
            .child(
                div()
                    .id("forward-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(28.))
                    .pt(px(20.))
                    .pb(px(28.))
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .map(|d| {
                        if forwards.is_empty() {
                            d.child(empty_state(
                                "No port forwards yet",
                                if no_hosts {
                                    "Add a host first. Then forward a port to reach a database, dashboard or anything else behind it as if it were on this computer."
                                } else {
                                    "Reach a database, dashboard or anything else behind a server as if it were on this computer, or share a local port with the server."
                                },
                            ))
                        } else {
                            d.children(detail).child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(TABLE.header(&["Name", "Type", "Listens on", "Forwards to", "Through", "Active"]))
                                    .children(rows),
                            )
                        }
                    })
                    .child(hint(
                        "Each forward has its own connection, so it keeps running when you close terminal tabs. Forwards stop when Tern quits or the vault locks.",
                    )),
            )
            .when_some(editor_view, |d, view| d.child(modal("forward-editor", window, view)))
            .children(host_menu)
            .when_some(question, |d, view| d.child(modal("forward-question", window, view)))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn durations_read_naturally() {
        use std::time::Duration;
        assert_eq!(super::format_duration(Duration::from_secs(30)), "less than a minute");
        assert_eq!(super::format_duration(Duration::from_secs(14 * 60)), "14 min");
        assert_eq!(super::format_duration(Duration::from_secs(3 * 3600 + 120)), "3 h 2 min");
    }
}
