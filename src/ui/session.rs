use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, Context, Entity, EventEmitter, FocusHandle, Focusable, Subscription,
    Task, Window, div, prelude::*, pulsating_between, px,
};

use super::files::{FilesEvent, FilesPanel};
use super::hosts::Store;
use super::input::{InputEvent, TextInput};
use super::{Tone, badge, body, button, card, error_text, mono_box, title};
use crate::assets::Icon;
use crate::ssh::{self, Command, Event, HostKeyQuestion, Prompt, PtySize};
use crate::terminal::view::TerminalView;
use crate::theme::Palette;
use crate::vault::{Host, Secret};

#[derive(Clone, Copy, PartialEq)]
pub enum Status {
    Connecting,
    NeedsInput,
    Connected,
    Closed,
}

enum State {
    Connecting(String),
    HostKey(HostKeyQuestion),
    HostKeyChanged {
        algorithm: String,
        fingerprint: String,
        file: PathBuf,
        line: usize,
    },
    Prompt {
        prompt: Prompt,
        inputs: Vec<Entity<TextInput>>,
        _subscriptions: Vec<Subscription>,
    },
    Connected,
    Closed(Option<String>),
    /// The connection dropped; another attempt starts when the countdown ends.
    Waiting {
        reason: String,
        seconds_left: u64,
    },
}

/// Delays between reconnection attempts, in seconds. The last one repeats.
const BACKOFF: [u64; 6] = [1, 2, 4, 8, 15, 30];
/// Give up after this many attempts in a row (about ten minutes).
const MAX_ATTEMPTS: u32 = 25;

/// Failures that another attempt would not fix.
fn is_permanent(reason: &str) -> bool {
    let reason = reason.to_lowercase();
    ["cancelled", "permission denied", "rejected", "host key", "not trusted", "deleted", "no longer"]
        .iter()
        .any(|word| reason.contains(word))
}

pub enum SessionEvent {
    Close,
    System(&'static str),
    /// A key was installed on this host and should be used to log in from now on.
    UseKey(uuid::Uuid),
}

/// Something to do once the session is connected.
pub enum AfterConnect {
    OpenFiles,
    InstallKey {
        public: String,
        /// Switch the host to this keychain key if the install works.
        use_key: Option<uuid::Uuid>,
    },
}

pub struct SessionView {
    pub host: Host,
    store: Entity<Store>,
    terminal: Entity<TerminalView>,
    focus: FocusHandle,
    session: Option<ssh::Session>,
    state: State,
    was_connected: bool,
    after_connect: Vec<AfterConnect>,
    files: Option<Entity<FilesPanel>>,
    files_open: bool,
    pending_key: Option<uuid::Uuid>,
    notice: Option<(bool, String)>,
    _notice_timer: Option<Task<()>>,
    /// Reconnection attempts since the connection was lost; 0 when healthy.
    attempt: u32,
    _reconnect_timer: Option<Task<()>>,
    _pump: Option<Task<()>>,
}

impl EventEmitter<SessionEvent> for SessionView {}

impl Focusable for SessionView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SessionView {
    pub fn new(
        host: Host,
        store: Entity<Store>,
        after_connect: Vec<AfterConnect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            host,
            store,
            terminal: cx.new(TerminalView::new),
            focus: cx.focus_handle(),
            session: None,
            state: State::Connecting(String::new()),
            was_connected: false,
            after_connect,
            files: None,
            files_open: false,
            pending_key: None,
            notice: None,
            _notice_timer: None,
            attempt: 0,
            _reconnect_timer: None,
            _pump: None,
        };
        view.connect(window, cx);
        view
    }

    pub fn status(&self) -> Status {
        match self.state {
            State::Connecting(_) => Status::Connecting,
            State::HostKey(_) | State::Prompt { .. } => Status::NeedsInput,
            State::Connected => Status::Connected,
            State::Waiting { .. } => Status::Connecting,
            State::HostKeyChanged { .. } | State::Closed(_) => Status::Closed,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.state {
            State::Connected => window.focus(&self.terminal.read(cx).focus_handle(cx)),
            State::Prompt { inputs, .. } if !inputs.is_empty() => {
                window.focus(&inputs[0].read(cx).focus_handle(cx))
            }
            _ => window.focus(&self.focus),
        }
    }

    /// Reconnects right away, from the banner's button or the error card.
    fn reconnect_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._reconnect_timer = None;
        self.connect(window, cx);
    }

    /// Stops trying, leaving the session closed.
    fn stop_reconnecting(&mut self, cx: &mut Context<Self>) {
        self._reconnect_timer = None;
        self.attempt = 0;
        if let State::Waiting { reason, .. } = &self.state {
            self.state = State::Closed(Some(reason.clone()));
        }
        cx.notify();
    }

    fn schedule_reconnect(&mut self, reason: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.attempt >= MAX_ATTEMPTS {
            self.attempt = 0;
            self.state = State::Closed(Some(format!("{reason}. Gave up reconnecting.")));
            return;
        }
        let delay = BACKOFF[(self.attempt as usize).min(BACKOFF.len() - 1)];
        self.attempt += 1;
        self.state = State::Waiting {
            reason,
            seconds_left: delay,
        };
        self._reconnect_timer = Some(cx.spawn_in(window, async move |this, cx| {
            for left in (0..delay).rev() {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let still_waiting = this
                    .update(cx, |this, cx| match &mut this.state {
                        State::Waiting { seconds_left, .. } => {
                            *seconds_left = left;
                            cx.notify();
                            true
                        }
                        _ => false,
                    })
                    .unwrap_or(false);
                if !still_waiting {
                    return;
                }
            }
            this.update_in(cx, |this, window, cx| this.connect(window, cx)).ok();
        }));
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let size = self.terminal.read(cx).pty_size().unwrap_or(PtySize {
            cols: 100,
            rows: 30,
            width: 0,
            height: 0,
        });
        if self.was_connected {
            self.terminal.update(cx, |t, cx| t.feed(b"\r\n", cx));
        }
        // Pick up edits made since the tab was opened.
        let data = &self.store.read(cx).vault.data;
        if let Some(host) = data.host(self.host.id) {
            self.host = host.clone();
        }
        let credentials = data.credentials(&self.host);
        let session = ssh::connect(self.host.clone(), credentials, size);
        let events = session.events.clone();
        self.session = Some(session);
        self.state = State::Connecting(format!("Connecting to {}", self.host.hostname));

        self._pump = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < 256 {
                    match events.try_recv() {
                        Ok(event) => batch.push(event),
                        Err(_) => break,
                    }
                }
                let alive = this.update_in(cx, |this, window, cx| this.handle(batch, window, cx));
                if alive.is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn handle(&mut self, batch: Vec<Event>, window: &mut Window, cx: &mut Context<Self>) {
        // Only move focus around when this session is the one the user is looking at.
        let owns_focus = self.focus.contains_focused(window, cx);
        let status = self.status();
        let mut output = Vec::new();
        let flush = |output: &mut Vec<u8>, this: &mut Self, cx: &mut Context<Self>| {
            if !output.is_empty() {
                let bytes = std::mem::take(output);
                this.terminal.update(cx, |t, cx| t.feed(&bytes, cx));
            }
        };
        for event in batch {
            if !matches!(event, Event::Output(_)) {
                flush(&mut output, self, cx);
            }
            match event {
                Event::Output(bytes) => output.extend_from_slice(&bytes),
                Event::Status(text) => {
                    if matches!(self.state, State::Connecting(_)) {
                        self.state = State::Connecting(text);
                    }
                }
                Event::HostKeyUnknown(question) => {
                    self.state = State::HostKey(question);
                }
                Event::HostKeyChanged {
                    algorithm,
                    fingerprint,
                    file,
                    line,
                } => {
                    self.state = State::HostKeyChanged {
                        algorithm,
                        fingerprint,
                        file,
                        line,
                    };
                }
                Event::Prompt(prompt) => self.show_prompt(prompt, window, cx),
                Event::Connected => {
                    if self.attempt > 0 {
                        self.attempt = 0;
                        self.show_notice(true, "Reconnected".into(), window, cx);
                    }
                    self.state = State::Connected;
                    self.was_connected = true;
                    if let Some(session) = &self.session {
                        let writer = session.writer();
                        self.terminal.update(cx, |t, _| t.attach(writer));
                    }
                    for task in std::mem::take(&mut self.after_connect) {
                        match task {
                            AfterConnect::OpenFiles => self.files_open = true,
                            AfterConnect::InstallKey { public, use_key } => {
                                self.pending_key = use_key;
                                if let Some(session) = &self.session {
                                    session.send(Command::InstallKey(public));
                                }
                            }
                        }
                    }
                    if self.files_open {
                        self.request_files(window, cx);
                    }
                }
                Event::Sftp(result) => {
                    if let Some(files) = &self.files {
                        files.update(cx, |f, cx| f.set_session(result, window, cx));
                    }
                }
                Event::Notice { ok, text } => {
                    if let Some(key) = self.pending_key.take()
                        && ok
                    {
                        cx.emit(SessionEvent::UseKey(key));
                    }
                    self.show_notice(ok, text, window, cx);
                }
                Event::System(slug) => {
                    self.host.os = Some(slug.to_string());
                    cx.emit(SessionEvent::System(slug));
                }
                Event::Lost(reason) => {
                    self.terminal.update(cx, |t, _| t.detach());
                    self.session = None;
                    if let Some(files) = &self.files {
                        files.update(cx, |f, cx| f.disconnected(cx));
                    }
                    self.schedule_reconnect(reason, window, cx);
                }
                Event::Closed(Some(reason))
                    if self.attempt > 0
                        && matches!(self.state, State::Connecting(_))
                        && !is_permanent(&reason) =>
                {
                    // A reconnection attempt failed, probably because the network is
                    // still down. Try again later.
                    self.session = None;
                    self.schedule_reconnect(reason, window, cx);
                }
                Event::Closed(reason) => {
                    self.attempt = 0;
                    self.terminal.update(cx, |t, _| t.detach());
                    self.session = None;
                    if let Some(files) = &self.files {
                        files.update(cx, |f, cx| f.disconnected(cx));
                    }
                    if !matches!(self.state, State::HostKeyChanged { .. }) {
                        self.state = State::Closed(reason);
                    }
                }
            }
        }
        flush(&mut output, self, cx);
        let fresh_inputs = matches!(self.state, State::Prompt { .. });
        if owns_focus && (self.status() != status || fresh_inputs) {
            self.focus(window, cx);
        }
        cx.notify();
    }

    pub fn files_open(&self) -> bool {
        self.files_open
    }

    pub fn toggle_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files_open = !self.files_open;
        if self.files_open {
            self.request_files(window, cx);
        } else {
            self.focus(window, cx);
        }
        cx.notify();
    }

    /// Creates the file panel if needed and asks the server for an SFTP channel.
    fn request_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files = match &self.files {
            Some(files) => files.clone(),
            None => {
                let files = cx.new(|cx| FilesPanel::new(window, cx));
                cx.subscribe_in(&files, window, |this, _, event: &FilesEvent, window, cx| {
                    let FilesEvent::Close = event;
                    this.files_open = false;
                    this.focus(window, cx);
                    cx.notify();
                })
                .detach();
                // Brand new panels start out waiting, so make sure a request goes out.
                files.update(cx, |f, cx| f.disconnected(cx));
                self.files = Some(files.clone());
                files
            }
        };
        let connected = self.status() == Status::Connected;
        if connected && files.read(cx).needs_session() {
            files.update(cx, |f, cx| f.waiting(cx));
            if let Some(session) = &self.session {
                session.send(Command::OpenSftp);
            }
        }
    }

    fn show_notice(&mut self, ok: bool, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = Some((ok, text));
        self._notice_timer = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(8)).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn render_notice(&self) -> Option<gpui::Div> {
        let (ok, text) = self.notice.clone()?;
        Some(
            div()
                .absolute()
                .top(px(14.))
                .left(px(0.))
                .right(px(0.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(14.))
                        .py(px(9.))
                        .rounded(px(8.))
                        .bg(Palette::surface())
                        .border_1()
                        .border_color(Palette::border_strong())
                        .shadow_lg()
                        .child(
                            super::icon(if ok { Icon::Check } else { Icon::Alert })
                                .size(px(15.))
                                .text_color(if ok { Palette::accent() } else { Palette::danger() }),
                        )
                        .child(div().text_size(px(13.)).child(text)),
                ),
        )
    }

    fn show_prompt(&mut self, prompt: Prompt, window: &mut Window, cx: &mut Context<Self>) {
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
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::Submit = event {
                        this.answer_prompt(true, window, cx);
                    }
                })
            })
            .collect();
        self.state = State::Prompt {
            prompt,
            inputs,
            _subscriptions: subscriptions,
        };
    }

    fn answer_prompt(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        let state = std::mem::replace(&mut self.state, State::Connecting("Authenticating".into()));
        let State::Prompt { prompt, inputs, .. } = state else {
            self.state = state;
            return;
        };
        let values: Option<Vec<Secret>> =
            accept.then(|| inputs.iter().map(|i| i.read(cx).secret()).collect());
        for input in &inputs {
            input.update(cx, |i, cx| i.clear(cx));
        }
        prompt.answer(values);
        window.focus(&self.focus);
        cx.notify();
    }

    fn answer_host_key(&mut self, trust: bool, cx: &mut Context<Self>) {
        let state = std::mem::replace(&mut self.state, State::Connecting("Verifying".into()));
        if let State::HostKey(question) = state {
            question.answer(trust);
        } else {
            self.state = state;
        }
        cx.notify();
    }

    fn render_dialog(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let host_name = self.host.display_name().to_string();
        let target = if self.host.port == 22 {
            self.host.hostname.clone()
        } else {
            format!("{}:{}", self.host.hostname, self.host.port)
        };
        let actions = || div().flex().justify_end().gap(px(8.));

        let element = match &self.state {
            State::Connected => return None,
            State::Closed(_) if self.was_connected => return None,
            // Reconnection is shown in the banner, so the terminal stays readable.
            State::Waiting { .. } => return None,
            State::Connecting(_) if self.attempt > 0 => return None,
            State::Connecting(status) => card(380.)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .size(px(8.))
                                .rounded_full()
                                .bg(Palette::accent())
                                .with_animation(
                                    "connecting",
                                    Animation::new(Duration::from_millis(1200))
                                        .repeat()
                                        .with_easing(pulsating_between(0.25, 1.0)),
                                    |d, t| d.opacity(t),
                                ),
                        )
                        .child(title(host_name)),
                )
                .child(body(status.clone()))
                .child(
                    actions().child(
                        button("cancel", "Cancel", Tone::Secondary)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Close))),
                    ),
                )
                .into_any_element(),
            State::HostKey(question) => card(460.)
                .child(badge(Icon::Shield, Palette::warning()))
                .child(title("Verify this server"))
                .child(body(format!(
                    "This is the first connection to {target}. Compare the fingerprint below with the one your server administrator or provider shows before you trust it."
                )))
                .child(mono_box(format!("{}\n{}", question.algorithm, question.fingerprint)))
                .child(
                    actions()
                        .child(
                            button("distrust", "Cancel", Tone::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| this.answer_host_key(false, cx))),
                        )
                        .child(
                            button("trust", "Trust and connect", Tone::Primary)
                                .on_click(cx.listener(|this, _, _, cx| this.answer_host_key(true, cx))),
                        ),
                )
                .into_any_element(),
            State::HostKeyChanged {
                algorithm,
                fingerprint,
                file,
                line,
            } => card(480.)
                .child(badge(Icon::Alert, Palette::danger()))
                .child(title("Host key changed"))
                .child(body(format!(
                    "{target} presented a different key than the one recorded in {}, line {line}. Someone could be intercepting the connection, or the server was reinstalled. The connection was refused.",
                    file.display()
                )))
                .child(mono_box(format!("{algorithm}\n{fingerprint}")))
                .child(body(
                    "If you are sure the change is expected, remove the old key from Known hosts (or with ssh-keygen -R) and connect again.",
                ))
                .child(
                    actions().child(
                        button("close-changed", "Close", Tone::Secondary)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Close))),
                    ),
                )
                .into_any_element(),
            State::Prompt { prompt, inputs, .. } => {
                let mut c = card(400.).child(title(prompt.title.clone()));
                if !prompt.detail.is_empty() {
                    c = c.child(body(prompt.detail.clone()));
                }
                let labels: Vec<String> = prompt.fields.iter().map(|f| f.label.clone()).collect();
                c.children(inputs.iter().zip(labels).map(|(input, label)| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(Palette::text_muted())
                                .child(label),
                        )
                        .child(input.clone())
                }))
                .child(
                    actions()
                        .child(
                            button("prompt-cancel", "Cancel", Tone::Secondary)
                                .on_click(cx.listener(|this, _, window, cx| this.answer_prompt(false, window, cx))),
                        )
                        .child(
                            button("prompt-ok", "Continue", Tone::Primary)
                                .on_click(cx.listener(|this, _, window, cx| this.answer_prompt(true, window, cx))),
                        ),
                )
                .into_any_element()
            }
            State::Closed(reason) => card(420.)
                .child(badge(Icon::Power, Palette::text_muted()))
                .child(title(format!("Could not connect to {host_name}")))
                .child(error_text(reason.clone().unwrap_or_else(|| "The connection closed.".into())))
                .child(
                    actions()
                        .child(
                            button("close-failed", "Close", Tone::Secondary)
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Close))),
                        )
                        .child(
                            button("retry", "Try again", Tone::Primary)
                                .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
                        ),
                )
                .into_any_element(),
        };
        Some(element)
    }

    fn render_banner(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !self.was_connected {
            return None;
        }
        // While reconnecting: what happened, what is next, and a way out.
        let reconnecting = match &self.state {
            State::Waiting { reason, seconds_left } => Some(format!(
                "{reason}. Reconnecting in {seconds_left} s (attempt {} of {MAX_ATTEMPTS})",
                self.attempt
            )),
            State::Connecting(status) if self.attempt > 0 => {
                Some(format!("{status}… (attempt {} of {MAX_ATTEMPTS})", self.attempt))
            }
            _ => None,
        };
        if let Some(message) = reconnecting {
            let waiting = matches!(self.state, State::Waiting { .. });
            return Some(
                div()
                    .absolute()
                    .bottom(px(16.))
                    .left(px(0.))
                    .right(px(0.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .occlude()
                            .flex()
                            .items_center()
                            .gap(px(14.))
                            .pl(px(16.))
                            .pr(px(8.))
                            .py(px(8.))
                            .rounded(px(8.))
                            .bg(Palette::surface())
                            .border_1()
                            .border_color(Palette::border_strong())
                            .shadow_lg()
                            .child(
                                div()
                                    .size(px(7.))
                                    .rounded_full()
                                    .bg(Palette::warning())
                                    .with_animation(
                                        "reconnecting",
                                        Animation::new(Duration::from_millis(1200))
                                            .repeat()
                                            .with_easing(pulsating_between(0.3, 1.0)),
                                        |d, t| d.opacity(t),
                                    ),
                            )
                            .child(div().text_size(px(13.)).child(message))
                            .child(
                                button("banner-stop", "Stop", Tone::Ghost)
                                    .h(px(28.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.session = None;
                                        this.stop_reconnecting(cx);
                                        if matches!(this.state, State::Connecting(_)) {
                                            this.state = State::Closed(Some("Reconnecting stopped".into()));
                                        }
                                        cx.notify();
                                    })),
                            )
                            .when(waiting, |d| {
                                d.child(
                                    button("banner-now", "Reconnect now", Tone::Primary)
                                        .h(px(28.))
                                        .on_click(cx.listener(|this, _, window, cx| this.reconnect_now(window, cx))),
                                )
                            }),
                    ),
            );
        }
        let State::Closed(reason) = &self.state else {
            return None;
        };
        let message = reason.clone().unwrap_or_else(|| "Session ended".into());
        Some(
            div()
                .absolute()
                .bottom(px(16.))
                .left(px(0.))
                .right(px(0.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .occlude()
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .pl(px(16.))
                        .pr(px(8.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(Palette::surface())
                        .border_1()
                        .border_color(Palette::border_strong())
                        .shadow_lg()
                        .child(div().size(px(7.)).rounded_full().bg(Palette::text_faint()))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(Palette::text())
                                .child(message),
                        )
                        .child(
                            button("banner-close", "Close", Tone::Ghost)
                                .h(px(28.))
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Close))),
                        )
                        .child(
                            button("banner-reconnect", "Reconnect", Tone::Primary)
                                .h(px(28.))
                                .child(
                                    super::icon(Icon::Refresh)
                                        .size(px(14.))
                                        .text_color(Palette::accent_text()),
                                )
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.connect(window, cx)),
                                ),
                        ),
                ),
        )
    }
}

impl Render for SessionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dialog = self.render_dialog(cx);
        let banner = self.render_banner(cx);
        let mut backdrop = Palette::app();
        if self.was_connected {
            backdrop.a = 0.86;
        }

        let files = self
            .files
            .clone()
            .filter(|_| self.files_open && self.was_connected);
        let notice = self.render_notice();

        div()
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .relative()
                    .child(self.terminal.clone())
                    .children(notice),
            )
            .children(files)
            .when_some(dialog, |d, dialog| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(backdrop)
                        .child(dialog),
                )
            })
            .children(banner)
    }
}
