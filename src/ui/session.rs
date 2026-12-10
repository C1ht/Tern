use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    Pixels, Point, SharedString, Subscription, Task, Window, actions, anchored, deferred, div,
    prelude::*, px,
};

actions!(session, [FindInTerminal, FindPrev, CloseFind]);

pub fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-f", FindInTerminal, Some("Terminal")),
        KeyBinding::new("ctrl-shift-f", FindInTerminal, Some("TerminalFind")),
        KeyBinding::new("shift-enter", FindPrev, Some("TerminalFind")),
        KeyBinding::new("escape", CloseFind, Some("TerminalFind")),
    ]);
}

/// The find bar over the terminal.
struct FindBar {
    input: Entity<TextInput>,
    case_sensitive: bool,
    regex: bool,
    _subscription: Subscription,
}

use super::files::{FilesEvent, FilesPanel, Layout};
use super::hosts::Store;
use super::input::{InputEvent, TextInput};
use super::{
    Tone, body, button, button_icon, dialog, dialog_body, dialog_footer, dialog_intro, hint, icon,
    menu, menu_item, menu_separator, modal, mono_box, section_label, spinner, value_box,
};
use crate::assets::Icon;
use crate::ssh::{self, Command, Event, HostKeyQuestion, Prompt, PtySize};
use crate::terminal::view::{TerminalEvent, TerminalView};
use crate::theme::{MONO_FONT, Palette};
use crate::vault::{Host, Secret, Snippet};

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
    /// Signed in; the host's "last connected" time should be updated.
    Connected,
    System(&'static str),
    /// A key was installed on this host and should be used to log in from now on.
    UseKey(uuid::Uuid),
    /// Open a terminal on this host in this folder (from the SFTP page).
    OpenTerminal(String),
    /// Open the Quick Connect palette, to pick a snippet.
    QuickConnect,
}

/// The values a snippet asks for before it runs.
struct SnippetPrompt {
    snippet: Snippet,
    inputs: Vec<(String, Entity<TextInput>)>,
    /// Paste the command without pressing Enter.
    paste_only: bool,
    _subscriptions: Vec<Subscription>,
}

/// Something to do once the session is connected.
pub enum AfterConnect {
    OpenFiles,
    /// Change to this folder in the shell.
    ChangeDir(String),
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
    /// Only the file view is shown, for the SFTP page; the terminal stays hidden.
    files_only: bool,
    pending_key: Option<uuid::Uuid>,
    notice: Option<(bool, String)>,
    _notice_timer: Option<Task<()>>,
    /// Reconnection attempts since the connection was lost; 0 when healthy.
    attempt: u32,
    _reconnect_timer: Option<Task<()>>,
    _pump: Option<Task<()>>,
    /// What happened while connecting, with the local time, for the connecting screen.
    log: Vec<(String, String)>,
    /// Where the terminal's right-click menu is open.
    menu: Option<Point<Pixels>>,
    /// A name for the tab chosen by the user, instead of the host's.
    pub title: Option<String>,
    snippet_prompt: Option<SnippetPrompt>,
    find: Option<FindBar>,
    _terminal_events: Subscription,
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
        let terminal = cx.new(TerminalView::new);
        let terminal_events = cx.subscribe(&terminal, |this, _, event: &TerminalEvent, cx| {
            let TerminalEvent::ContextMenu(position) = event;
            this.menu = Some(*position);
            cx.notify();
        });
        let mut view = Self {
            host,
            store,
            terminal,
            focus: cx.focus_handle(),
            session: None,
            state: State::Connecting(String::new()),
            was_connected: false,
            after_connect,
            files: None,
            files_open: false,
            files_only: false,
            pending_key: None,
            notice: None,
            _notice_timer: None,
            attempt: 0,
            _reconnect_timer: None,
            _pump: None,
            log: Vec::new(),
            menu: None,
            title: None,
            snippet_prompt: None,
            find: None,
            _terminal_events: terminal_events,
        };
        view.connect(window, cx);
        view
    }

    /// Makes this a session for the SFTP page: files only, no terminal.
    pub fn files_only(mut self) -> Self {
        self.files_only = true;
        self.after_connect.push(AfterConnect::OpenFiles);
        self
    }

    fn open_find(&mut self, _: &FindInTerminal, window: &mut Window, cx: &mut Context<Self>) {
        if self.files_cover(cx) || !self.was_connected {
            return;
        }
        if let Some(find) = &self.find {
            window.focus(&find.input.read(cx).focus_handle(cx));
            return;
        }
        // Start with the selected text, if any.
        let selected = self
            .terminal
            .read(cx)
            .terminal
            .selection_text()
            .filter(|t| !t.contains('\n'))
            .unwrap_or_default();
        let input = cx.new(|cx| TextInput::new("Find", 0, cx).filled().with_text(&selected));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| match event {
            InputEvent::Changed => this.run_find(cx),
            // Enter goes up, to older output, like most terminals.
            InputEvent::Submit => this.terminal.update(cx, |t, cx| t.search_step(false, cx)),
        });
        window.focus(&input.read(cx).focus_handle(cx));
        self.find = Some(FindBar {
            input,
            case_sensitive: false,
            regex: false,
            _subscription: subscription,
        });
        self.run_find(cx);
        cx.notify();
    }

    fn run_find(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        let query = find.input.read(cx).text().to_string();
        let (case, regex) = (find.case_sensitive, find.regex);
        self.terminal.update(cx, |t, cx| {
            if query.is_empty() {
                t.clear_search(cx);
            } else {
                t.set_search(&query, case, regex, cx);
            }
        });
        cx.notify();
    }

    fn close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.terminal.update(cx, |t, cx| t.clear_search(cx));
        window.focus(&self.terminal.read(cx).focus_handle(cx));
        cx.notify();
    }

    fn render_find(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let find = self.find.as_ref()?;
        let terminal = self.terminal.read(cx);
        let (count, current, error) = match &terminal.search {
            Some(search) => (search.matches.len(), search.current(), search.error.clone()),
            None => (0, None, None),
        };
        let has_query = !find.input.read(cx).text().is_empty();
        let status = match (&error, current) {
            (Some(error), _) => error.clone(),
            _ if !has_query => String::new(),
            (None, Some(i)) => format!(
                "{} of {}{}",
                i + 1,
                count,
                if count >= crate::terminal::MAX_MATCHES { "+" } else { "" }
            ),
            (None, None) => "No results".into(),
        };
        let toggle = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .h(px(24.))
                .min_w(px(26.))
                .px(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .text_size(px(12.))
                .font_family(MONO_FONT)
                .cursor_pointer()
                .map(|d| {
                    if on {
                        d.bg(Palette::accent_soft()).text_color(Palette::accent())
                    } else {
                        d.text_color(Palette::text_muted()).hover(|s| s.bg(Palette::surface_hover()))
                    }
                })
                .child(label)
        };
        Some(
            div()
                .absolute()
                .top(px(10.))
                .right(px(18.))
                .key_context("TerminalFind")
                .on_action(cx.listener(|this, _: &FindPrev, _, cx| {
                    this.terminal.update(cx, |t, cx| t.search_step(true, cx))
                }))
                .on_action(cx.listener(Self::close_find))
                .flex()
                .items_center()
                .gap(px(4.))
                .p(px(5.))
                .rounded(px(10.))
                .bg(Palette::popover())
                .border_1()
                .border_color(Palette::border_strong())
                .shadow_lg()
                .child(
                    div()
                        .w(px(220.))
                        .relative()
                        .child(find.input.clone())
                        .child(div().absolute().left(px(9.)).top(px(8.)).child(icon(Icon::Search).size(px(14.)))),
                )
                .child(
                    div()
                        .w(px(78.))
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(if error.is_some() { Palette::danger() } else { Palette::text_muted() })
                        .truncate()
                        .child(status),
                )
                .child(
                    toggle("find-case", "Aa", find.case_sensitive).on_click(cx.listener(|this, _, _, cx| {
                        if let Some(find) = &mut this.find {
                            find.case_sensitive = !find.case_sensitive;
                        }
                        this.run_find(cx);
                    })),
                )
                .child(toggle("find-regex", ".*", find.regex).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(find) = &mut this.find {
                        find.regex = !find.regex;
                    }
                    this.run_find(cx);
                })))
                .child(
                    super::icon_button("find-up", Icon::ArrowUp)
                        .size(px(24.))
                        .on_click(cx.listener(|this, _, _, cx| this.terminal.update(cx, |t, cx| t.search_step(false, cx)))),
                )
                .child(
                    super::icon_button("find-down", Icon::ArrowDown)
                        .size(px(24.))
                        .on_click(cx.listener(|this, _, _, cx| this.terminal.update(cx, |t, cx| t.search_step(true, cx)))),
                )
                .child(
                    button(SharedString::from("find-done"), "Done", Tone::Secondary)
                        .h(px(24.))
                        .px(px(8.))
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(&CloseFind, window, cx))),
                ),
        )
    }

    /// Runs a snippet in this terminal, asking for its values first if it has any.
    pub fn run_snippet(&mut self, snippet: Snippet, window: &mut Window, cx: &mut Context<Self>) {
        if self.status() != Status::Connected {
            self.show_notice(false, format!("Can't run “{}”: not connected", snippet.display_name()), window, cx);
            return;
        }
        let names = snippet.placeholders();
        if names.is_empty() {
            let run = !snippet.ask_first;
            self.terminal.update(cx, |t, cx| t.type_command(&snippet.command, run, cx));
            window.focus(&self.terminal.read(cx).focus_handle(cx));
            return;
        }
        let mut inputs = Vec::new();
        let mut subscriptions = Vec::new();
        for (i, name) in names.into_iter().enumerate() {
            let default = snippet.defaults.get(&name).cloned().unwrap_or_default();
            let input = cx.new(|cx| TextInput::new(name.clone(), i as isize + 1, cx).mono().with_text(&default));
            subscriptions.push(cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Submit => this.finish_snippet(true, window, cx),
                InputEvent::Changed => cx.notify(),
            }));
            inputs.push((name, input));
        }
        if let Some((_, first)) = inputs.first() {
            window.focus(&first.read(cx).focus_handle(cx));
        }
        self.snippet_prompt = Some(SnippetPrompt {
            paste_only: snippet.ask_first,
            snippet,
            inputs,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn snippet_values(prompt: &SnippetPrompt, cx: &gpui::App) -> std::collections::BTreeMap<String, String> {
        prompt
            .inputs
            .iter()
            .map(|(name, input)| (name.clone(), input.read(cx).text().to_string()))
            .collect()
    }

    fn finish_snippet(&mut self, run: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.snippet_prompt.take() else { return };
        if run {
            let command = prompt.snippet.fill(&Self::snippet_values(&prompt, cx));
            let enter = !prompt.paste_only;
            self.terminal.update(cx, |t, cx| t.type_command(&command, enter, cx));
        }
        self.focus(window, cx);
        cx.notify();
    }

    fn render_snippet_prompt(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let prompt = self.snippet_prompt.as_ref()?;
        let preview = prompt.snippet.fill(&Self::snippet_values(prompt, cx));
        let count = prompt.inputs.len();
        let paste_only = prompt.paste_only;
        Some(
            dialog(500.)
                .key_context("Editor")
                .on_action(cx.listener(|this, _: &super::hosts::CloseEditor, window, cx| {
                    this.finish_snippet(false, window, cx)
                }))
                .child(dialog_intro(
                    Icon::Terminal,
                    Palette::accent(),
                    prompt.snippet.display_name().to_string(),
                    format!(
                        "Runs in {}. Fill in {}.",
                        self.tab_title(),
                        if count == 1 { "the value" } else { "the values" }
                    ),
                ))
                .child(
                    dialog_body()
                        .children(prompt.inputs.iter().map(|(name, input)| {
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(section_label(name.clone()))
                                .child(input.clone())
                        }))
                        .child(mono_box(preview).bg(Palette::sidebar()).border_0())
                        .child(
                            super::checkbox(
                                "snippet-paste-only",
                                "Paste without running, so I can edit it first",
                                paste_only,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(prompt) = &mut this.snippet_prompt {
                                    prompt.paste_only = !prompt.paste_only;
                                }
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    dialog_footer()
                        .child(div().flex_1())
                        .child(
                            button("snippet-cancel", "Cancel", Tone::Secondary)
                                .on_click(cx.listener(|this, _, window, cx| this.finish_snippet(false, window, cx))),
                        )
                        .child(
                            button("snippet-run", if paste_only { "Paste" } else { "Run" }, Tone::Primary)
                                .child(button_icon(Icon::Play, Tone::Primary))
                                .on_click(cx.listener(|this, _, window, cx| this.finish_snippet(true, window, cx))),
                        ),
                )
                .into_any_element(),
        )
    }

    /// What the button that gives up on this session says.
    fn close_label(&self) -> &'static str {
        if self.files_only { "Back to Hosts" } else { "Close Tab" }
    }

    /// Whether the file view covers the terminal.
    fn files_cover(&self, cx: &gpui::App) -> bool {
        self.files_open
            && self
                .files
                .as_ref()
                .is_some_and(|f| f.read(cx).layout() != Layout::Side)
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
            State::Connected if self.files_cover(cx) => {
                if let Some(files) = &self.files {
                    window.focus(&files.read(cx).focus_handle(cx));
                }
            }
            State::Connected => window.focus(&self.terminal.read(cx).focus_handle(cx)),
            State::Prompt { inputs, .. } if !inputs.is_empty() => {
                window.focus(&inputs[0].read(cx).focus_handle(cx))
            }
            _ => window.focus(&self.focus),
        }
    }

    /// The name shown on the tab.
    pub fn tab_title(&self) -> String {
        self.title
            .clone()
            .unwrap_or_else(|| self.host.display_name().to_string())
    }

    /// Drops the connection, if any, and connects again from scratch.
    fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal.update(cx, |t, _| t.detach());
        self.session = None;
        self.attempt = 0;
        self._reconnect_timer = None;
        if let Some(files) = &self.files {
            files.update(cx, |f, cx| f.disconnected(cx));
        }
        self.connect(window, cx);
    }

    /// Writes the whole scrollback to a file the user picks.
    fn save_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.terminal.read(cx).terminal.all_text();
        let dir = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let name = format!("{}.txt", self.host.display_name().replace('/', "_"));
        let picked = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else { return };
            let result = {
                use std::io::Write;
                use std::os::unix::fs::OpenOptionsExt;
                std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&path)
                    .and_then(|mut f| f.write_all(text.as_bytes()))
            };
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => this.show_notice(true, format!("Saved to {}", super::auth::home_relative(&path)), window, cx),
                Err(err) => this.show_notice(false, format!("Couldn’t save the output: {err}"), window, cx),
            })
            .ok();
        })
        .detach();
    }

    fn render_menu(&self, position: Point<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let connected = self.status() == Status::Connected;
        let has_selection = self.terminal.read(cx).has_selection();
        let dim = |d: gpui::Stateful<gpui::Div>, on: bool| if on { d } else { d.opacity(0.45) };
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.menu = None;
            cx.notify();
        };
        let panel = menu("terminal-menu")
            .min_w(px(240.))
            .on_mouse_down_out(cx.listener(move |this, _, _, cx| close(this, cx)))
            .child(dim(
                menu_item("t-copy", "Copy", Some("Ctrl Shift C"), false).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.terminal.update(cx, |t, cx| t.copy_selection(cx));
                        close(this, cx);
                    },
                )),
                has_selection,
            ))
            .child(dim(
                menu_item("t-paste", "Paste", Some("Ctrl Shift V"), false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.terminal.update(cx, |t, cx| t.paste_clipboard(cx));
                        close(this, cx);
                        this.focus(window, cx);
                    },
                )),
                connected,
            ))
            .child(
                menu_item("t-all", "Select All", None, false).on_click(cx.listener(move |this, _, _, cx| {
                    this.terminal.update(cx, |t, cx| t.select_all(cx));
                    close(this, cx);
                })),
            )
            .child(menu_separator())
            .child(
                menu_item("t-clear", "Clear Scrollback", None, false).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.terminal.update(cx, |t, cx| t.clear_scrollback(cx));
                        close(this, cx);
                    },
                )),
            )
            .child(
                menu_item("t-find", "Find…", Some("Ctrl Shift F"), false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        close(this, cx);
                        this.open_find(&FindInTerminal, window, cx);
                    },
                )),
            )
            .child(menu_separator())
            .child(dim(
                menu_item("t-files", "Browse Files", Some("Ctrl Shift E"), false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        close(this, cx);
                        if this.status() == Status::Connected && !this.files_open {
                            this.toggle_files(window, cx);
                        }
                    },
                )),
                connected,
            ))
            .child(dim(
                menu_item("t-snippet", "Run Snippet…", Some("Ctrl Shift K"), false).on_click(cx.listener(
                    move |this, _, _, cx| {
                        close(this, cx);
                        cx.emit(SessionEvent::QuickConnect);
                    },
                )),
                connected,
            ))
            .child(
                menu_item("t-save", "Save Output…", None, false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        close(this, cx);
                        this.save_output(window, cx);
                    },
                )),
            )
            .child(
                menu_item("t-reconnect", "Reconnect", None, false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        close(this, cx);
                        this.restart(window, cx);
                    },
                )),
            )
            .child(
                menu_item("t-close", "Close Session", Some("Ctrl Shift W"), true).on_click(cx.listener(
                    move |this, _, _, cx| {
                        close(this, cx);
                        cx.emit(SessionEvent::Close);
                    },
                )),
            );
        deferred(
            anchored()
                .position(position)
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        )
        .with_priority(1)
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
        let first = format!("Connecting to {} port {}", self.host.hostname, self.host.port);
        self.log = vec![(clock(), first.clone())];
        self.state = State::Connecting(first);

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
                    if self.log.last().is_none_or(|(_, last)| *last != text) {
                        self.log.push((clock(), text.clone()));
                    }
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
                    cx.emit(SessionEvent::Connected);
                    if let Some(session) = &self.session {
                        let writer = session.writer();
                        self.terminal.update(cx, |t, _| t.attach(writer));
                    }
                    for task in std::mem::take(&mut self.after_connect) {
                        match task {
                            AfterConnect::OpenFiles => self.files_open = true,
                            AfterConnect::ChangeDir(path) => {
                                if let Some(session) = &self.session {
                                    let line = format!("cd -- {}\n", super::files::shell_quote(&path));
                                    session.send(Command::Input(line.into_bytes()));
                                }
                            }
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
                    if let Some(reason) = &reason {
                        self.log.push((clock(), reason.clone()));
                    }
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
        if self.files_only {
            return;
        }
        self.files_open = !self.files_open;
        if self.files_open {
            self.request_files(window, cx);
            if let Some(files) = &self.files {
                window.focus(&files.read(cx).focus_handle(cx));
            }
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
                let host = self.host.clone();
                let layout = if self.files_only { Layout::Page } else { Layout::Side };
                let files = cx.new(|cx| FilesPanel::new(&host, layout, window, cx));
                cx.subscribe_in(&files, window, |this, files, event: &FilesEvent, window, cx| {
                    match event {
                        FilesEvent::Relayout => {
                            if files.read(cx).layout() == Layout::Side {
                                this.focus(window, cx);
                            }
                        }
                        FilesEvent::Close if this.files_only => cx.emit(SessionEvent::Close),
                        FilesEvent::Close => {
                            this.files_open = false;
                            this.focus(window, cx);
                        }
                        FilesEvent::OpenTerminal(path) if this.files_only => {
                            cx.emit(SessionEvent::OpenTerminal(path.clone()))
                        }
                        FilesEvent::OpenTerminal(path) => {
                            if let Some(session) = &this.session {
                                let line = format!("cd -- {}\n", super::files::shell_quote(path));
                                session.send(Command::Input(line.into_bytes()));
                            }
                            // The side panel can stay next to the terminal.
                            if this.files_cover(cx) {
                                this.files_open = false;
                            }
                            window.focus(&this.terminal.read(cx).focus_handle(cx));
                        }
                    }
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
                        .rounded(px(10.))
                        .bg(Palette::popover())
                        .border_1()
                        .border_color(Palette::border_strong())
                        .shadow_lg()
                        .child(
                            icon(if ok { Icon::Check } else { Icon::Alert })
                                .size(px(15.))
                                .text_color(if ok { Palette::success() } else { Palette::danger() }),
                        )
                        .child(div().text_size(px(13.)).child(text)),
                ),
        )
    }

    fn target(&self) -> String {
        let user = if self.host.username.is_empty() {
            String::new()
        } else {
            format!("{}@", self.host.username)
        };
        format!("{user}{}", self.host.hostname)
    }

    fn copy_log(&mut self, cx: &mut Context<Self>) {
        let text: Vec<String> = self.log.iter().map(|(t, line)| format!("{t}  {line}")).collect();
        cx.write_to_clipboard(ClipboardItem::new_string(text.join("\n")));
    }

    fn render_log(&self) -> gpui::Div {
        let start = self.log.len().saturating_sub(8);
        div()
            .w_full()
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .rounded(px(8.))
            .bg(Palette::sidebar())
            .font_family(MONO_FONT)
            .text_size(px(12.))
            .line_height(px(18.))
            .children(self.log[start..].iter().map(|(time, line)| {
                div()
                    .w_full()
                    .flex()
                    .gap(px(14.))
                    .child(div().flex_none().text_color(Palette::text_faint()).child(time.clone()))
                    .child(div().flex_1().min_w_0().text_color(Palette::text_muted()).child(line.clone()))
            }))
    }

    /// The screens shown in place of the terminal before the first sign-in.
    fn render_screen(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.was_connected {
            return None;
        }
        let name = self.host.display_name().to_string();
        // A fixed width, and children stretched to it: shrink-to-fit sizing here once
        // measured the log at its narrowest and stacked it one character per line.
        let column = || div().w(px(460.)).flex_none().flex().flex_col().gap(px(14.));
        let screen = |content: gpui::Div| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(24.))
                .bg(Palette::app())
                .child(content)
                .into_any_element()
        };
        match &self.state {
            State::Connected | State::Waiting { .. } => None,
            State::Closed(reason) => {
                let reason = reason.clone().unwrap_or_else(|| "The connection closed.".into());
                let (heading, advice): (String, &[&str]) = failure_advice(&name, &reason);
                Some(screen(
                    column()
                        .child(
                            div()
                                .size(px(44.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(10.))
                                .bg(Palette::control())
                                .child(icon(Icon::Alert).size(px(20.)).text_color(Palette::danger())),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(19.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(Palette::text())
                                        .child(heading),
                                )
                                .child(body(format!("{} on port {}.", self.target(), self.host.port))),
                        )
                        .child(mono_box(reason).bg(Palette::sidebar()).border_0())
                        .when(!advice.is_empty(), |d| {
                            d.child(div().flex().flex_col().gap(px(4.)).children(advice.iter().map(|line| {
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .text_size(px(13.))
                                    .text_color(Palette::text_secondary())
                                    .child("•")
                                    .child(*line)
                            })))
                        })
                        .child(
                            div()
                                .pt(px(4.))
                                .flex()
                                .gap(px(8.))
                                .child(
                                    button("retry", "Try Again", Tone::Primary)
                                        .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
                                )
                                .child(
                                    button("close-failed", self.close_label(), Tone::Secondary)
                                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Close))),
                                )
                                .child(
                                    button("copy-log", "Copy Log", Tone::Secondary)
                                        .child(button_icon(Icon::Copy, Tone::Secondary))
                                        .on_click(cx.listener(|this, _, _, cx| this.copy_log(cx))),
                                ),
                        ),
                ))
            }
            // Connecting, and behind the trust and password dialogs.
            _ => Some(screen(
                column()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(10.))
                            .child(spinner("connecting-spinner", 18., Palette::accent()))
                            .child(
                                div()
                                    .text_size(px(17.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Palette::text())
                                    .child(format!("Connecting to {name}")),
                            ),
                    )
                    .child(self.render_log())
                    .child(
                        div()
                            .flex()
                            .justify_center()
                            .gap(px(8.))
                            .child(
                                button("cancel", "Cancel", Tone::Secondary)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Close))),
                            )
                            .child(
                                button("copy-log-connecting", "Copy Log", Tone::Secondary)
                                    .child(button_icon(Icon::Copy, Tone::Secondary))
                                    .on_click(cx.listener(|this, _, _, cx| this.copy_log(cx))),
                            ),
                    ),
            )),
        }
    }

    /// Questions that need an answer before the session can go on.
    fn render_dialog(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let name = self.host.display_name().to_string();
        let target = if self.host.port == 22 {
            self.host.hostname.clone()
        } else {
            format!("{}:{}", self.host.hostname, self.host.port)
        };
        let element = match &self.state {
            State::HostKey(question) => {
                let fingerprint = question.fingerprint.clone();
                dialog(520.)
                    .child(dialog_intro(
                        Icon::Shield,
                        Palette::accent(),
                        format!("Connect to {name} for the first time?"),
                        format!(
                            "Tern hasn't connected to {target} before. Compare the fingerprint below with one from a source you trust, such as your hosting dashboard."
                        ),
                    ))
                    .child(dialog_body().child(value_box(
                        format!("{} fingerprint", question.algorithm),
                        question.fingerprint.clone(),
                    )))
                    .child(
                        dialog_footer()
                            .child(
                                button("copy-fingerprint", "Copy Fingerprint", Tone::Secondary)
                                    .child(button_icon(Icon::Copy, Tone::Secondary))
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(fingerprint.clone()))
                                    }),
                            )
                            .child(div().flex_1())
                            .child(
                                button("distrust", "Cancel", Tone::Secondary)
                                    .on_click(cx.listener(|this, _, _, cx| this.answer_host_key(false, cx))),
                            )
                            .child(
                                button("trust", "Trust and Save", Tone::Primary)
                                    .on_click(cx.listener(|this, _, _, cx| this.answer_host_key(true, cx))),
                            ),
                    )
                    .into_any_element()
            }
            State::HostKeyChanged {
                algorithm,
                fingerprint,
                file,
                line,
            } => dialog(540.)
                .child(dialog_intro(
                    Icon::Alert,
                    Palette::danger(),
                    format!("{name} presented a different key"),
                    format!(
                        "The key for {target} does not match the one saved in {}, line {line}. Someone could be intercepting the connection, or the server was reinstalled. Tern did not connect.",
                        file.display()
                    ),
                ))
                .child(
                    dialog_body()
                        .child(value_box(format!("New {algorithm} fingerprint"), fingerprint.clone()))
                        .child(hint(
                            "If you know the server was reinstalled, remove the old key on the Known Hosts page and connect again.",
                        )),
                )
                .child(
                    dialog_footer().child(div().flex_1()).child(
                        button("close-changed", self.close_label(), Tone::Primary)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Close))),
                    ),
                )
                .into_any_element(),
            State::Prompt { prompt, inputs, .. } => {
                let labels: Vec<String> = prompt.fields.iter().map(|f| f.label.clone()).collect();
                let detail = if prompt.detail.is_empty() {
                    format!("{} asks you to sign in.", self.target())
                } else {
                    prompt.detail.clone()
                };
                dialog(460.)
                    .child(dialog_intro(Icon::Lock, Palette::accent(), prompt.title.clone(), detail))
                    .child(dialog_body().children(inputs.iter().zip(labels).map(|(input, label)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(section_label(label))
                            .child(input.clone())
                    })))
                    .child(
                        dialog_footer()
                            .child(div().flex_1())
                            .child(
                                button("prompt-cancel", "Cancel", Tone::Secondary)
                                    .on_click(cx.listener(|this, _, window, cx| this.answer_prompt(false, window, cx))),
                            )
                            .child(
                                button("prompt-ok", "Sign In", Tone::Primary)
                                    .on_click(cx.listener(|this, _, window, cx| this.answer_prompt(true, window, cx))),
                            ),
                    )
                    .into_any_element()
            }
            _ => return self.render_snippet_prompt(cx),
        };
        Some(element)
    }

    /// The strip above the terminal while reconnecting or after the session ended.
    fn render_banner(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !self.was_connected {
            return None;
        }
        let name = self.host.display_name().to_string();
        let strip = || {
            div()
                .h(px(44.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .bg(Palette::sidebar())
                .border_b_1()
                .border_color(Palette::border())
                .text_size(px(13.))
        };
        let message = |strong_text: String, rest: String| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(Palette::text())
                        .child(strong_text),
                )
                .child(div().min_w_0().truncate().text_color(Palette::text_muted()).child(rest))
        };
        match &self.state {
            State::Waiting { seconds_left, .. } => Some(
                strip()
                    .child(spinner("reconnect-spinner", 15., Palette::warning()))
                    .child(message(
                        format!("Connection to {name} lost"),
                        format!(
                            "Trying again in {seconds_left} second{}. Attempt {} of {MAX_ATTEMPTS}.",
                            if *seconds_left == 1 { "" } else { "s" },
                            self.attempt
                        ),
                    ))
                    .child(
                        button("banner-now", "Reconnect Now", Tone::Secondary)
                            .on_click(cx.listener(|this, _, window, cx| this.reconnect_now(window, cx))),
                    )
                    .child(self.stop_button(cx)),
            ),
            State::Connecting(status) if self.attempt > 0 => Some(
                strip()
                    .child(spinner("reconnect-spinner", 15., Palette::warning()))
                    .child(message(
                        format!("Reconnecting to {name}"),
                        format!("{status}. Attempt {} of {MAX_ATTEMPTS}.", self.attempt),
                    ))
                    .child(self.stop_button(cx)),
            ),
            State::Closed(reason) => Some(
                strip()
                    .child(icon(Icon::Power).size(px(15.)))
                    .child(message(
                        "Session ended".into(),
                        reason.clone().unwrap_or_else(|| "The server closed the connection.".into()),
                    ))
                    .child(
                        button("banner-reconnect", "Reconnect", Tone::Primary)
                            .child(button_icon(Icon::Refresh, Tone::Primary))
                            .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
                    )
                    .child(
                        button("banner-close", self.close_label(), Tone::Secondary)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Close))),
                    ),
            ),
            _ => None,
        }
    }

    fn stop_button(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        button("banner-stop", "Stop", Tone::Secondary).on_click(cx.listener(|this, _, _, cx| {
            this.session = None;
            this.stop_reconnecting(cx);
            if matches!(this.state, State::Connecting(_)) {
                this.state = State::Closed(Some("Reconnecting stopped".into()));
            }
            cx.notify();
        }))
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (glyph, label, color) = match &self.state {
            State::Connected => (None, "Connected", Palette::success()),
            State::Waiting { .. } => (Some(true), "Reconnecting", Palette::warning()),
            State::Connecting(_) if self.attempt > 0 => (Some(true), "Reconnecting", Palette::warning()),
            State::Connecting(_) | State::HostKey(_) | State::Prompt { .. } => {
                (Some(true), "Connecting", Palette::accent())
            }
            State::HostKeyChanged { .. } => (Some(false), "Key changed", Palette::danger()),
            State::Closed(_) if self.was_connected => (None, "Disconnected", Palette::text_muted()),
            State::Closed(_) => (Some(false), "Failed", Palette::danger()),
        };
        let size = self.terminal.read(cx).pty_size();
        let mut port = String::new();
        if self.host.port != 22 {
            port = format!(":{}", self.host.port);
        }
        div()
            .h(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(14.))
            .px(px(14.))
            .border_t_1()
            .border_color(Palette::border())
            .bg(Palette::app())
            .text_size(px(12.5))
            .text_color(Palette::text_muted())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_color(color)
                    .font_weight(FontWeight::MEDIUM)
                    .child(match glyph {
                        None => div().size(px(7.)).rounded_full().bg(color).into_any_element(),
                        Some(true) => spinner("status-spinner", 12., color).into_any_element(),
                        Some(false) => icon(Icon::Alert).size(px(13.)).text_color(color).into_any_element(),
                    })
                    .child(label),
            )
            .child(div().min_w_0().truncate().child(format!("{}{port}", self.target())))
            .when_some(size.filter(|_| self.was_connected), |d, size| {
                d.child(format!("{} × {}", size.cols, size.rows)).child("UTF-8")
            })
            .child(div().flex_1())
            .child("xterm-256color")
    }
}

/// A title and suggestions that fit the error a connection failed with.
fn failure_advice(name: &str, reason: &str) -> (String, &'static [&'static str]) {
    let lower = reason.to_lowercase();
    if lower.contains("timed out") || lower.contains("timeout") {
        (
            format!("{name} didn’t respond"),
            &[
                "Check that you’re on the right network or VPN.",
                "The server may be down, or a firewall may be dropping the connection.",
            ],
        )
    } else if lower.contains("refused") {
        (
            format!("{name} refused the connection"),
            &[
                "Check the port. SSH usually listens on 22.",
                "The SSH server may not be running.",
            ],
        )
    } else if lower.contains("resolve") || lower.contains("lookup") || lower.contains("name or service") {
        (
            format!("Couldn’t find {name}"),
            &["Check the spelling of the address.", "Your DNS or VPN may not know this name."],
        )
    } else if lower.contains("permission denied") || lower.contains("authentication") || lower.contains("rejected") {
        (
            format!("{name} didn’t accept the sign-in"),
            &[
                "Check the user name and the sign-in method in the host’s settings.",
                "If you use a key, make sure it is in the server’s authorized_keys.",
            ],
        )
    } else {
        (format!("Couldn’t connect to {name}"), &[])
    }
}

/// The local time as HH:MM:SS.
fn clock() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    super::local_time(now)
        .map(|tm| format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec))
        .unwrap_or_default()
}

impl Render for SessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = self.render_screen(cx);
        let dialog = self.render_dialog(cx);
        let banner = self.render_banner(cx);
        let files = self
            .files
            .clone()
            .filter(|_| self.files_open && self.was_connected);
        let notice = self.render_notice();
        let side = files.is_some() && !self.files_cover(cx);
        // The file view covers the terminal (or the session has no visible terminal).
        let showing_files = files.is_some() && !side;
        let terminal_menu = self
            .menu
            .filter(|_| !showing_files && !self.files_only)
            .map(|position| self.render_menu(position, cx));
        let terminal_area = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            // The terminal stays laid out under the file view so it keeps its size.
            .child(self.terminal.clone())
            .when(self.files_only, |d| {
                // The SFTP page never shows the shell behind the file view.
                d.child(div().absolute().inset_0().occlude().bg(Palette::app()))
            })
            .when_some(screen.filter(|_| !showing_files), |d, screen| {
                d.child(div().absolute().inset_0().occlude().child(screen))
            })
            .children(self.render_find(cx).filter(|_| !showing_files));

        div()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::open_find))
            .size_full()
            .flex()
            .flex_col()
            .children(banner)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .child(terminal_area)
                    .when_some(files, |d, files| {
                        if side {
                            d.child(
                                div()
                                    .w(px(420.))
                                    .flex_none()
                                    .h_full()
                                    .border_l_1()
                                    .border_color(Palette::border())
                                    .child(files),
                            )
                        } else {
                            d.child(div().absolute().inset_0().occlude().child(files))
                        }
                    })
                    .children(notice),
            )
            .when(!showing_files && !self.files_only, |d| d.child(self.render_status_bar(cx)))
            .children(terminal_menu)
            .when_some(dialog, |d, dialog| d.child(modal("session-dialog", window, dialog)))
    }
}
