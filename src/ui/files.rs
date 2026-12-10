//! The SFTP view of a session: this computer on the left, the server on the right and
//! the transfer queue below. Files move between the panes with the toolbar buttons, a
//! double-click, or by dragging them across.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui::{
    ClipboardItem, Context, DragMoveEvent, Entity, EventEmitter, ExternalPaths, FocusHandle,
    Focusable, FontWeight, KeyBinding, MouseButton, MouseDownEvent, PathPromptOptions, Pixels,
    Point, SharedString, Subscription, Task, Window, actions, anchored, deferred, div,
    prelude::*, px, relative,
};

use super::editor::{EditorEvent, RemoteEditor};
use super::input::{InputEvent, TextInput};
use super::{
    Table, Tone, button, button_icon, capitalized, checkbox, dialog, dialog_footer, dialog_header,
    dialog_intro, error_text, format_bytes, icon, icon_button, long_date, menu, menu_item,
    menu_separator, modal, short_date, time_left,
};
use crate::assets::Icon;
use crate::sftp::{self, Conflict, FileEntry, IdNames, Progress, Sftp};
use crate::theme::{MONO_FONT, Palette};
use crate::vault::Host;

actions!(
    files,
    [
        OpenSelected,
        RenameSelected,
        DeleteSelected,
        InfoSelected,
        NewFolder,
        EditSelected,
        GoUp,
        SelectAllFiles,
        SelectPrev,
        SelectNext,
        SwitchPane,
        Dismiss,
    ]
);

pub fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([
        KeyBinding::new("enter", OpenSelected, Some("Files")),
        KeyBinding::new("f2", RenameSelected, Some("Files")),
        KeyBinding::new("delete", DeleteSelected, Some("Files")),
        KeyBinding::new("ctrl-i", InfoSelected, Some("Files")),
        KeyBinding::new("ctrl-shift-n", NewFolder, Some("Files")),
        KeyBinding::new("ctrl-e", EditSelected, Some("Files")),
        KeyBinding::new("backspace", GoUp, Some("Files")),
        KeyBinding::new("ctrl-a", SelectAllFiles, Some("Files")),
        KeyBinding::new("up", SelectPrev, Some("Files")),
        KeyBinding::new("down", SelectNext, Some("Files")),
        KeyBinding::new("tab", SwitchPane, Some("Files")),
        KeyBinding::new("escape", Dismiss, Some("Files")),
    ]);
}

const LOCAL_TABLE: Table = Table {
    widths: &[0.56, 0.17, 0.27],
};
const REMOTE_TABLE: Table = Table {
    widths: &[0.44, 0.13, 0.19, 0.24],
};
/// The server's files in the narrow panel beside a terminal.
const SIDE_TABLE: Table = Table {
    widths: &[0.58, 0.17, 0.25],
};
/// Transfers that run at the same time; the rest wait their turn.
const PARALLEL: usize = 2;
/// The largest file the editor opens.
const EDIT_LIMIT: u64 = 4 * 1024 * 1024;

pub enum FilesEvent {
    /// Back to the terminal, or away from the host on the SFTP page.
    Close,
    /// A terminal in this remote folder.
    OpenTerminal(String),
    /// The panel switched between the side panel and the full view.
    Relayout,
}

/// Where the file view is shown.
#[derive(Clone, Copy, PartialEq)]
pub enum Layout {
    /// A narrow panel beside the terminal, with only the server's files.
    Side,
    /// Both sides, covering the terminal of a session.
    Wide,
    /// Both sides, on the SFTP page, with no terminal behind it.
    Page,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Local,
    Remote,
}

impl Side {
    fn other(self) -> Self {
        match self {
            Side::Local => Side::Remote,
            Side::Remote => Side::Local,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Side::Local => "l",
            Side::Remote => "r",
        }
    }
}

enum Link {
    Waiting,
    Ready(Sftp),
    Failed(String),
    Disconnected,
}

/// One side of the browser.
struct Pane {
    cwd: String,
    entries: Vec<FileEntry>,
    loading: bool,
    error: Option<String>,
    /// Selected paths, in the order they were picked.
    selected: Vec<String>,
    /// Where a shift-click range starts.
    anchor: Option<String>,
    /// Bumped on every listing so a slow, stale answer is ignored.
    generation: u64,
    show_hidden: bool,
}

impl Pane {
    fn new() -> Self {
        Self {
            cwd: String::new(),
            entries: Vec::new(),
            loading: false,
            error: None,
            selected: Vec::new(),
            anchor: None,
            generation: 0,
            show_hidden: true,
        }
    }

    fn visible(&self) -> Vec<&FileEntry> {
        self.entries
            .iter()
            .filter(|e| self.show_hidden || !e.name.starts_with('.'))
            .collect()
    }

    fn selection(&self) -> Vec<FileEntry> {
        self.selected
            .iter()
            .filter_map(|p| self.entries.iter().find(|e| &e.path == p).cloned())
            .collect()
    }

    fn is_selected(&self, path: &str) -> bool {
        self.selected.iter().any(|p| p == path)
    }

    fn select_only(&mut self, path: &str) {
        self.selected = vec![path.to_string()];
        self.anchor = Some(path.to_string());
    }
}

/// One file or folder to copy.
#[derive(Clone)]
struct Job {
    upload: bool,
    source: FileEntry,
    /// The folder it goes into: a remote path for uploads, a local one for downloads.
    into: String,
    conflict: Conflict,
}

enum TransferState {
    Waiting,
    Running,
    Done(String),
    Failed(String),
    Cancelled,
}

struct Transfer {
    id: u64,
    job: Job,
    progress: Arc<Progress>,
    state: TransferState,
    /// Bytes per second, smoothed.
    speed: f64,
    sample: (Instant, u64),
}

impl Transfer {
    fn finished(&self) -> bool {
        matches!(
            self.state,
            TransferState::Done(_) | TransferState::Failed(_) | TransferState::Cancelled
        )
    }
}

/// What a drag between the panes carries.
#[derive(Clone)]
struct Dragged {
    side: Side,
    entries: Vec<FileEntry>,
}

struct DragPreview {
    name: String,
    count: usize,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(32.))
            .px(px(12.))
            .rounded(px(8.))
            .bg(Palette::popover())
            .border_1()
            .border_color(Palette::border_strong())
            .font_family(crate::theme::UI_FONT)
            .text_size(px(13.))
            .text_color(Palette::text())
            .child(icon(Icon::File).size(px(14.)))
            .child(div().max_w(px(240.)).truncate().child(self.name.clone()))
            .when(self.count > 1, |d| {
                d.child(
                    div()
                        .min_w(px(18.))
                        .h(px(18.))
                        .px(px(5.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(Palette::accent_fill())
                        .text_color(Palette::accent_text())
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.count.to_string()),
                )
            })
    }
}

enum NameKind {
    NewFolder,
    Rename(FileEntry),
    MoveTo(Vec<FileEntry>),
}

struct Info {
    side: Side,
    entry: FileEntry,
    mode: u32,
    input: Entity<TextInput>,
    error: Option<String>,
    busy: bool,
    _subscription: Subscription,
}

enum Dialog {
    Naming {
        side: Side,
        kind: NameKind,
        error: Option<String>,
    },
    Delete {
        side: Side,
        entries: Vec<FileEntry>,
    },
    Info(Info),
}

struct FileMenu {
    side: Side,
    position: Point<Pixels>,
    /// The entries it acts on; empty for the menu of the folder itself.
    entries: Vec<FileEntry>,
}

pub struct FilesPanel {
    focus: FocusHandle,
    layout: Layout,
    host_label: String,
    user: String,
    hostname: String,
    port: u16,
    link: Link,
    local: Pane,
    remote: Pane,
    active: Side,
    menu: Option<FileMenu>,
    dialog: Option<Dialog>,
    name_input: Entity<TextInput>,
    /// Transfers whose target already exists, waiting for an answer one at a time.
    conflicts: VecDeque<(Job, FileEntry)>,
    apply_to_all: bool,
    transfers: Vec<Transfer>,
    next_transfer: u64,
    /// The pane a drag from the other side is over.
    drop_side: Option<Side>,
    drop_count: usize,
    remote_names: Option<IdNames>,
    local_names: Option<IdNames>,
    editor: Option<Entity<RemoteEditor>>,
    _poll: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FilesEvent> for FilesPanel {}

impl Focusable for FilesPanel {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        match &self.editor {
            Some(editor) => editor.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

fn home_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

fn local_parent(path: &str) -> Option<String> {
    Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
}

/// Wraps a path in single quotes for a POSIX shell.
pub fn shell_quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', r"'\''"))
}

/// A plain description of a file from its name, for the info dialog.
fn kind_of(entry: &FileEntry) -> &'static str {
    if entry.is_dir {
        return "Folder";
    }
    let lower = entry.name.to_lowercase();
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "sh" | "bash" | "zsh" => "Shell script",
        "zst" => "Zstandard archive",
        "gz" | "tgz" => "Gzip archive",
        "xz" => "XZ archive",
        "bz2" => "Bzip2 archive",
        "zip" => "Zip archive",
        "tar" => "Tar archive",
        "7z" | "rar" => "Archive",
        "txt" | "md" | "log" => "Text file",
        "json" => "JSON file",
        "yml" | "yaml" => "YAML file",
        "toml" | "ini" | "conf" | "cfg" | "env" => "Configuration file",
        "sql" => "SQL file",
        "py" => "Python script",
        "rs" => "Rust source",
        "js" | "ts" => "Script",
        "html" | "htm" => "Web page",
        "css" => "Stylesheet",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" => "Image",
        "pdf" => "PDF document",
        "iso" | "img" => "Disk image",
        "deb" | "rpm" => "Package",
        _ if entry.name.starts_with('.') => "Hidden file",
        _ => "File",
    }
}

/// Runs a short program without waiting for it, reaping it when it ends.
fn launch(program: &str, arg: &str) {
    if let Ok(mut child) = std::process::Command::new(program)
        .arg(arg)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

impl FilesPanel {
    pub fn new(host: &Host, layout: Layout, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name_input = cx.new(|cx| TextInput::new("Name", 1, cx));
        let subscriptions = vec![cx.subscribe_in(
            &name_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::Submit = event {
                    this.finish_naming(window, cx);
                }
            },
        )];
        let mut panel = Self {
            focus: cx.focus_handle(),
            layout,
            host_label: host.label.clone(),
            user: host.username.clone(),
            hostname: host.hostname.clone(),
            port: host.port,
            link: Link::Waiting,
            local: Pane::new(),
            remote: Pane::new(),
            active: Side::Remote,
            menu: None,
            dialog: None,
            name_input,
            conflicts: VecDeque::new(),
            apply_to_all: false,
            transfers: Vec::new(),
            next_transfer: 0,
            drop_side: None,
            drop_count: 0,
            remote_names: None,
            local_names: None,
            editor: None,
            _poll: None,
            _subscriptions: subscriptions,
        };
        // The side panel has no local pane, so downloads go somewhere obvious.
        let downloads = home_dir().join("Downloads");
        let start = if layout == Layout::Side && downloads.is_dir() {
            downloads
        } else {
            home_dir()
        };
        panel.navigate(Side::Local, start.to_string_lossy().into_owned(), cx);
        panel
    }

    pub fn layout(&self) -> Layout {
        self.layout
    }

    fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        self.layout = layout;
        if layout == Layout::Side {
            self.active = Side::Remote;
            if self.menu.as_ref().is_some_and(|m| m.side == Side::Local) {
                self.menu = None;
            }
        }
        cx.emit(FilesEvent::Relayout);
        cx.notify();
    }

    /// The table and column names of one side, for the current layout.
    fn table(&self, side: Side) -> (&'static Table, &'static [&'static str]) {
        match side {
            Side::Local => (&LOCAL_TABLE, &["Name", "Size", "Modified"]),
            Side::Remote if self.layout == Layout::Side => (&SIDE_TABLE, &["Name", "Size", "Modified"]),
            Side::Remote => (&REMOTE_TABLE, &["Name", "Size", "Modified", "Permissions"]),
        }
    }

    pub fn needs_session(&self) -> bool {
        matches!(self.link, Link::Disconnected | Link::Failed(_))
    }

    pub fn waiting(&mut self, cx: &mut Context<Self>) {
        self.link = Link::Waiting;
        cx.notify();
    }

    pub fn disconnected(&mut self, cx: &mut Context<Self>) {
        self.link = Link::Disconnected;
        if self.menu.as_ref().is_some_and(|m| m.side == Side::Remote) {
            self.menu = None;
        }
        cx.notify();
    }

    pub fn set_session(&mut self, result: Result<Sftp, String>, window: &mut Window, cx: &mut Context<Self>) {
        match result {
            Err(err) => self.link = Link::Failed(err),
            Ok(sftp) => {
                self.link = Link::Ready(sftp.clone());
                if self.remote.cwd.is_empty() {
                    let home = sftp.home();
                    cx.spawn_in(window, async move |this, cx| {
                        let home = home.await.unwrap_or_else(|_| "/".into());
                        this.update(cx, |this, cx| this.navigate(Side::Remote, home, cx))
                            .ok();
                    })
                    .detach();
                } else {
                    self.refresh(Side::Remote, cx);
                }
                self.pump(cx);
            }
        }
        cx.notify();
    }

    fn sftp(&self) -> Option<Sftp> {
        match &self.link {
            Link::Ready(sftp) => Some(sftp.clone()),
            _ => None,
        }
    }

    fn pane(&self, side: Side) -> &Pane {
        match side {
            Side::Local => &self.local,
            Side::Remote => &self.remote,
        }
    }

    fn pane_mut(&mut self, side: Side) -> &mut Pane {
        match side {
            Side::Local => &mut self.local,
            Side::Remote => &mut self.remote,
        }
    }

    // ----- Browsing -----

    fn navigate(&mut self, side: Side, path: String, cx: &mut Context<Self>) {
        let listing: Task<anyhow::Result<Vec<FileEntry>>> = match side {
            Side::Local => {
                let dir = PathBuf::from(&path);
                cx.background_spawn(async move { sftp::list_local(&dir) })
            }
            Side::Remote => {
                let Some(sftp) = self.sftp() else { return };
                cx.background_spawn(sftp.list(path.clone()))
            }
        };
        let pane = self.pane_mut(side);
        pane.generation += 1;
        let generation = pane.generation;
        pane.loading = true;
        self.menu = None;
        cx.spawn(async move |this, cx| {
            let result = listing.await;
            this.update(cx, |this, cx| {
                let pane = this.pane_mut(side);
                if pane.generation != generation {
                    return;
                }
                pane.loading = false;
                match result {
                    Ok(entries) => {
                        if pane.cwd != path {
                            pane.selected.clear();
                            pane.anchor = None;
                        }
                        pane.cwd = path;
                        pane.selected.retain(|p| entries.iter().any(|e| &e.path == p));
                        pane.entries = entries;
                        pane.error = None;
                    }
                    Err(err) => pane.error = Some(format!("Couldn’t open {path}: {err:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn refresh(&mut self, side: Side, cx: &mut Context<Self>) {
        let cwd = self.pane(side).cwd.clone();
        if !cwd.is_empty() {
            self.navigate(side, cwd, cx);
        }
    }

    fn go_up(&mut self, side: Side, cx: &mut Context<Self>) {
        let cwd = &self.pane(side).cwd;
        let parent = match side {
            Side::Local => local_parent(cwd),
            Side::Remote => sftp::parent(cwd),
        };
        if let Some(parent) = parent {
            self.navigate(side, parent, cx);
        }
    }

    /// Double-click or Enter: folders open, files go to the other side.
    fn open_entry(&mut self, side: Side, entry: FileEntry, cx: &mut Context<Self>) {
        if entry.is_dir {
            self.navigate(side, entry.path, cx);
        } else {
            self.send_across(side, vec![entry], cx);
        }
    }

    fn click_row(
        &mut self,
        side: Side,
        entry: &FileEntry,
        event: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus);
        self.active = side;
        self.menu = None;
        let modifiers = event.modifiers();
        let visible: Vec<String> = self.pane(side).visible().iter().map(|e| e.path.clone()).collect();
        let pane = self.pane_mut(side);
        if modifiers.shift
            && let Some(anchor) = pane.anchor.clone()
            && let (Some(a), Some(b)) = (
                visible.iter().position(|p| *p == anchor),
                visible.iter().position(|p| *p == entry.path),
            )
        {
            let (from, to) = if a <= b { (a, b) } else { (b, a) };
            pane.selected = visible[from..=to].to_vec();
        } else if modifiers.control {
            if let Some(i) = pane.selected.iter().position(|p| *p == entry.path) {
                pane.selected.remove(i);
            } else {
                pane.selected.push(entry.path.clone());
            }
            pane.anchor = Some(entry.path.clone());
        } else {
            pane.select_only(&entry.path);
        }
        if event.click_count() >= 2 && !modifiers.shift && !modifiers.control {
            self.open_entry(side, entry.clone(), cx);
        }
        cx.notify();
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let side = self.active;
        let visible: Vec<String> = self.pane(side).visible().iter().map(|e| e.path.clone()).collect();
        if visible.is_empty() {
            return;
        }
        let pane = self.pane_mut(side);
        let current = pane
            .selected
            .last()
            .and_then(|p| visible.iter().position(|v| v == p));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, visible.len() as isize - 1) as usize,
            None if delta > 0 => 0,
            None => visible.len() - 1,
        };
        pane.select_only(&visible[next]);
        cx.notify();
    }

    // ----- Transfers -----

    /// Copies entries from one side into the current folder of the other.
    fn send_across(&mut self, from: Side, entries: Vec<FileEntry>, cx: &mut Context<Self>) {
        let into = self.pane(from.other()).cwd.clone();
        if into.is_empty() {
            return;
        }
        self.transfer(from, entries, into, cx);
    }

    /// Queues copies of `entries` into the folder `into` on the other side, asking
    /// first about any that already exist there.
    fn transfer(&mut self, from: Side, entries: Vec<FileEntry>, into: String, cx: &mut Context<Self>) {
        if entries.is_empty() || (from == Side::Local && self.sftp().is_none()) {
            return;
        }
        let jobs: Vec<Job> = entries
            .into_iter()
            .map(|source| Job {
                upload: from == Side::Local,
                source,
                into: into.clone(),
                conflict: Conflict::Fail,
            })
            .collect();
        let target = self.pane(from.other());
        if target.cwd == into && !target.loading {
            let existing = target.entries.clone();
            self.resolve(jobs, &existing, cx);
            return;
        }
        let listing: Task<anyhow::Result<Vec<FileEntry>>> = match from {
            Side::Remote => {
                let dir = PathBuf::from(&into);
                cx.background_spawn(async move { sftp::list_local(&dir) })
            }
            Side::Local => match self.sftp() {
                Some(sftp) => cx.background_spawn(sftp.list(into)),
                None => return,
            },
        };
        cx.spawn(async move |this, cx| {
            let existing = listing.await.unwrap_or_default();
            this.update(cx, |this, cx| this.resolve(jobs, &existing, cx)).ok();
        })
        .detach();
    }

    fn resolve(&mut self, jobs: Vec<Job>, existing: &[FileEntry], cx: &mut Context<Self>) {
        for job in jobs {
            match existing.iter().find(|e| e.name == job.source.name) {
                Some(found) => self.conflicts.push_back((job, found.clone())),
                None => self.enqueue(job, cx),
            }
        }
        self.apply_to_all = false;
        cx.notify();
    }

    /// Answers the conflict at the front: `None` skips it.
    fn answer_conflict(&mut self, choice: Option<Conflict>, cx: &mut Context<Self>) {
        let count = if self.apply_to_all { self.conflicts.len() } else { 1 };
        for _ in 0..count {
            let Some((mut job, _)) = self.conflicts.pop_front() else { break };
            if let Some(conflict) = choice {
                job.conflict = conflict;
                self.enqueue(job, cx);
            }
        }
        self.apply_to_all = false;
        cx.notify();
    }

    fn enqueue(&mut self, job: Job, cx: &mut Context<Self>) {
        self.next_transfer += 1;
        self.transfers.push(Transfer {
            id: self.next_transfer,
            job,
            progress: Arc::new(Progress::default()),
            state: TransferState::Waiting,
            speed: 0.,
            sample: (Instant::now(), 0),
        });
        self.pump(cx);
    }

    /// Starts waiting transfers while there is room.
    fn pump(&mut self, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp() else { return };
        loop {
            let running = self
                .transfers
                .iter()
                .filter(|t| matches!(t.state, TransferState::Running))
                .count();
            if running >= PARALLEL {
                break;
            }
            let Some(t) = self
                .transfers
                .iter_mut()
                .find(|t| matches!(t.state, TransferState::Waiting))
            else {
                break;
            };
            t.state = TransferState::Running;
            t.sample = (Instant::now(), 0);
            let id = t.id;
            let job = t.job.clone();
            let progress = t.progress.clone();
            let work: Task<anyhow::Result<String>> = if job.upload {
                let into = job.into.clone();
                let run = sftp.upload(PathBuf::from(&job.source.path), job.into.clone(), job.conflict, progress);
                cx.background_spawn(async move {
                    run.await?;
                    Ok(format!("Uploaded to {into}"))
                })
            } else {
                let run = sftp.download(job.source.clone(), PathBuf::from(&job.into), job.conflict, progress);
                cx.background_spawn(async move {
                    let saved = run.await?;
                    let dir = saved.parent().map(super::auth::home_relative).unwrap_or_default();
                    Ok(format!("Downloaded to {dir}"))
                })
            };
            cx.spawn(async move |this, cx| {
                let result = work.await;
                this.update(cx, |this, cx| this.finish_transfer(id, result, cx)).ok();
            })
            .detach();
        }
        self.ensure_polling(cx);
    }

    fn finish_transfer(&mut self, id: u64, result: anyhow::Result<String>, cx: &mut Context<Self>) {
        let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) else { return };
        let done = t.progress.done.load(Ordering::Relaxed);
        let total = t.progress.total.load(Ordering::Relaxed);
        t.state = match result {
            Ok(text) => TransferState::Done(format!("{text} · {}", format_bytes(total))),
            Err(_) if t.progress.cancelled.load(Ordering::Relaxed) => TransferState::Cancelled,
            Err(err) if done > 0 => TransferState::Failed(format!(
                "Stopped at {} of {}. {err:#}",
                format_bytes(done),
                format_bytes(total)
            )),
            Err(err) => TransferState::Failed(format!("{err:#}")),
        };
        let side = if t.job.upload { Side::Remote } else { Side::Local };
        let into = t.job.into.clone();
        if self.pane(side).cwd == into {
            self.refresh(side, cx);
        }
        self.pump(cx);
        cx.notify();
    }

    fn retry(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
            t.progress = Arc::new(Progress::default());
            t.state = TransferState::Waiting;
            t.speed = 0.;
        }
        self.pump(cx);
        cx.notify();
    }

    fn retry_all(&mut self, cx: &mut Context<Self>) {
        let failed: Vec<u64> = self
            .transfers
            .iter()
            .filter(|t| matches!(t.state, TransferState::Failed(_)))
            .map(|t| t.id)
            .collect();
        for id in failed {
            self.retry(id, cx);
        }
    }

    fn cancel(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
            match t.state {
                TransferState::Waiting => t.state = TransferState::Cancelled,
                TransferState::Running => {
                    t.progress.paused.store(false, Ordering::Relaxed);
                    t.progress.cancelled.store(true, Ordering::Relaxed);
                }
                _ => {}
            }
        }
        cx.notify();
    }

    /// Redraws while transfers run, so progress bars and speeds move.
    fn ensure_polling(&mut self, cx: &mut Context<Self>) {
        if self._poll.is_some() {
            return;
        }
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let running = this
                    .update(cx, |this, cx| {
                        let now = Instant::now();
                        for t in &mut this.transfers {
                            if !matches!(t.state, TransferState::Running) {
                                continue;
                            }
                            let elapsed = now.duration_since(t.sample.0).as_secs_f64();
                            if elapsed >= 0.75 {
                                let done = t.progress.done.load(Ordering::Relaxed);
                                let rate = done.saturating_sub(t.sample.1) as f64 / elapsed;
                                t.speed = if t.speed == 0. { rate } else { t.speed * 0.6 + rate * 0.4 };
                                t.sample = (now, done);
                            }
                        }
                        cx.notify();
                        let running = this
                            .transfers
                            .iter()
                            .any(|t| matches!(t.state, TransferState::Running));
                        if !running {
                            this._poll = None;
                        }
                        running
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        }));
    }

    fn pick_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update(cx, |this, cx| this.upload_paths(paths, cx)).ok();
            }
        })
        .detach();
    }

    /// Uploads files from outside the browser (the file picker or a file manager).
    fn upload_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let entries: Vec<FileEntry> = paths
            .into_iter()
            .filter_map(|path| {
                let meta = std::fs::metadata(&path).ok()?;
                Some(FileEntry {
                    name: path.file_name()?.to_string_lossy().into_owned(),
                    path: path.to_string_lossy().into_owned(),
                    is_dir: meta.is_dir(),
                    is_link: false,
                    size: if meta.is_dir() { 0 } else { meta.len() },
                    modified: None,
                    permissions: None,
                    uid: None,
                    gid: None,
                })
            })
            .collect();
        self.send_across(Side::Local, entries, cx);
    }

    fn download_to(&mut self, entries: Vec<FileEntry>, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download Here".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut dirs))) = picked.await
                && let Some(dir) = dirs.pop()
            {
                let into = dir.to_string_lossy().into_owned();
                this.update(cx, |this, cx| this.transfer(Side::Remote, entries, into, cx)).ok();
            }
        })
        .detach();
    }

    // ----- File operations -----

    /// Runs an operation, then shows its error or refreshes the side it changed.
    fn run(&mut self, side: Side, job: Task<anyhow::Result<()>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                this.pane_mut(side).error = result.err().map(|e| format!("{e:#}"));
                this.refresh(side, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        window.focus(&self.focus);
        cx.notify();
    }

    fn start_naming(&mut self, side: Side, kind: NameKind, window: &mut Window, cx: &mut Context<Self>) {
        if side == Side::Remote && self.sftp().is_none() {
            return;
        }
        let text = match &kind {
            NameKind::NewFolder => String::new(),
            NameKind::Rename(entry) => entry.name.clone(),
            NameKind::MoveTo(_) => self.pane(side).cwd.clone(),
        };
        self.name_input.update(cx, |i, cx| i.set_text(&text, cx));
        window.focus(&self.name_input.read(cx).focus_handle(cx));
        self.dialog = Some(Dialog::Naming { side, kind, error: None });
        self.menu = None;
        cx.notify();
    }

    fn finish_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Naming { side, kind, .. }) = &self.dialog else { return };
        let side = *side;
        let text = self.name_input.read(cx).text().trim().to_string();
        let moving = matches!(kind, NameKind::MoveTo(_));
        let invalid = text.is_empty()
            || (!moving && (text.contains('/') || text == "." || text == ".."))
            || (moving && !text.starts_with('/'));
        if invalid {
            if let Some(Dialog::Naming { error, .. }) = &mut self.dialog {
                *error = Some(if moving {
                    "Enter a full path, starting with /".into()
                } else {
                    "Enter a name without slashes".into()
                });
            }
            cx.notify();
            return;
        }
        let Some(Dialog::Naming { kind, .. }) = self.dialog.take() else { return };
        window.focus(&self.focus);
        let cwd = self.pane(side).cwd.clone();
        let join = |dir: &str, name: &str| match side {
            Side::Local => Path::new(dir).join(name).to_string_lossy().into_owned(),
            Side::Remote => sftp::join(dir, name),
        };
        // A folder to create, or (from, to) pairs to move.
        let (mkdir, moves): (Option<String>, Vec<(String, String)>) = match kind {
            NameKind::NewFolder => (Some(join(&cwd, &text)), Vec::new()),
            NameKind::Rename(entry) => {
                if entry.name == text {
                    cx.notify();
                    return;
                }
                let dir = match side {
                    Side::Local => local_parent(&entry.path),
                    Side::Remote => sftp::parent(&entry.path),
                }
                .unwrap_or_else(|| cwd.clone());
                let target = join(&dir, &text);
                self.pane_mut(side).select_only(&target);
                (None, vec![(entry.path, target)])
            }
            NameKind::MoveTo(entries) => (
                None,
                entries
                    .into_iter()
                    .map(|e| {
                        let to = join(&text, &e.name);
                        (e.path, to)
                    })
                    .filter(|(from, to)| from != to)
                    .collect(),
            ),
        };
        let task: Task<anyhow::Result<()>> = match side {
            Side::Local => cx.background_spawn(async move {
                if let Some(dir) = mkdir {
                    std::fs::create_dir(&dir)?;
                }
                for (from, to) in moves {
                    if Path::new(&to).exists() {
                        anyhow::bail!("Something called {to} is already there");
                    }
                    std::fs::rename(&from, &to)?;
                }
                Ok(())
            }),
            Side::Remote => {
                let Some(sftp) = self.sftp() else { return };
                cx.background_spawn(async move {
                    if let Some(dir) = mkdir {
                        sftp.mkdir(dir).await?;
                    }
                    for (from, to) in moves {
                        sftp.rename(from, to).await?;
                    }
                    Ok(())
                })
            }
        };
        self.run(side, task, cx);
    }

    fn confirm_delete(&mut self, side: Side, entries: Vec<FileEntry>, cx: &mut Context<Self>) {
        self.menu = None;
        if !entries.is_empty() && (side == Side::Local || self.sftp().is_some()) {
            self.dialog = Some(Dialog::Delete { side, entries });
        }
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Delete { side, entries }) = self.dialog.take() else { return };
        let task: Task<anyhow::Result<()>> = match side {
            // Local files go to the desktop's trash, so a slip can be undone.
            Side::Local => cx.background_spawn(async move {
                for entry in entries {
                    let status = std::process::Command::new("gio")
                        .args(["trash", "--", &entry.path])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status();
                    if !matches!(status, Ok(s) if s.success()) {
                        anyhow::bail!("Couldn’t move {} to the trash", entry.name);
                    }
                }
                Ok(())
            }),
            Side::Remote => {
                let Some(sftp) = self.sftp() else { return };
                cx.background_spawn(async move {
                    for entry in entries {
                        sftp.remove(entry).await?;
                    }
                    Ok(())
                })
            }
        };
        self.run(side, task, cx);
    }

    fn duplicate(&mut self, entries: Vec<FileEntry>, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp() else { return };
        let task = cx.background_spawn(async move {
            for entry in entries {
                sftp.duplicate(entry).await?;
            }
            Ok(())
        });
        self.run(Side::Remote, task, cx);
    }

    fn open_info(&mut self, side: Side, entry: FileEntry, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let mode = entry.permissions.unwrap_or(0) & 0o7777;
        let input = cx.new(|cx| {
            TextInput::new("Mode", 1, cx)
                .mono()
                .with_text(&format!("{:03o}", mode & 0o777))
        });
        let subscription = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| match event {
            InputEvent::Changed => {
                let text = input.read(cx).text().trim().to_string();
                if let Some(Dialog::Info(info)) = &mut this.dialog
                    && !text.is_empty()
                    && text.len() <= 4
                    && let Ok(value) = u32::from_str_radix(&text, 8)
                {
                    info.mode = value;
                    info.error = None;
                    cx.notify();
                }
            }
            InputEvent::Submit => this.apply_info(cx),
        });
        match side {
            Side::Remote if self.remote_names.is_none() => {
                if let Some(sftp) = self.sftp() {
                    let names = cx.background_spawn(sftp.id_names());
                    cx.spawn(async move |this, cx| {
                        let names = names.await.unwrap_or_default();
                        this.update(cx, |this, cx| {
                            this.remote_names = Some(names);
                            cx.notify();
                        })
                        .ok();
                    })
                    .detach();
                }
            }
            Side::Local if self.local_names.is_none() => self.local_names = Some(IdNames::local()),
            _ => {}
        }
        self.dialog = Some(Dialog::Info(Info {
            side,
            entry,
            mode,
            input,
            error: None,
            busy: false,
            _subscription: subscription,
        }));
        window.focus(&self.focus);
        cx.notify();
    }

    /// Flips one permission bit from the grid and updates the mode field to match.
    fn toggle_bit(&mut self, bit: u32, cx: &mut Context<Self>) {
        let Some(Dialog::Info(info)) = &mut self.dialog else { return };
        info.mode ^= bit;
        let text = format!("{:03o}", info.mode & 0o777);
        let input = info.input.clone();
        input.update(cx, |i, cx| i.set_text(&text, cx));
        cx.notify();
    }

    fn apply_info(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Info(info)) = &mut self.dialog else { return };
        if info.busy {
            return;
        }
        let original = info.entry.permissions.unwrap_or(0) & 0o7777;
        if info.mode == original {
            self.dialog = None;
            cx.notify();
            return;
        }
        info.busy = true;
        let (side, path, mode) = (info.side, info.entry.path.clone(), info.mode);
        let task: Task<anyhow::Result<()>> = match side {
            Side::Local => cx.background_spawn(async move {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
                Ok(())
            }),
            Side::Remote => match self.sftp() {
                Some(sftp) => cx.background_spawn(sftp.chmod(path, mode)),
                None => return,
            },
        };
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.dialog = None;
                        this.refresh(side, cx);
                    }
                    Err(err) => {
                        if let Some(Dialog::Info(info)) = &mut this.dialog {
                            info.busy = false;
                            info.error = Some(format!("Couldn’t change the permissions: {err:#}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn open_editor(&mut self, entry: FileEntry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp() else { return };
        if entry.is_dir {
            return;
        }
        if entry.size > EDIT_LIMIT {
            self.remote.error = Some(format!(
                "{} is too large to edit here ({}). Download it instead.",
                entry.name,
                format_bytes(entry.size)
            ));
            cx.notify();
            return;
        }
        let read = cx.background_spawn(sftp.read(entry.path.clone(), EDIT_LIMIT));
        let host = self.host_label.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            this.update_in(cx, |this, window, cx| {
                let text = match result.map(String::from_utf8) {
                    Ok(Ok(text)) => text,
                    Ok(Err(_)) => {
                        this.remote.error = Some(format!("{} isn’t a text file", entry.name));
                        cx.notify();
                        return;
                    }
                    Err(err) => {
                        this.remote.error = Some(format!("Couldn’t open {}: {err:#}", entry.name));
                        cx.notify();
                        return;
                    }
                };
                let editor = cx.new(|cx| RemoteEditor::new(entry.path.clone(), host, text, sftp, cx));
                cx.subscribe_in(&editor, window, |this, _, event: &EditorEvent, window, cx| match event {
                    EditorEvent::Back => {
                        this.editor = None;
                        this.refresh(Side::Remote, cx);
                        window.focus(&this.focus);
                        cx.notify();
                    }
                })
                .detach();
                window.focus(&editor.read(cx).focus_handle(cx));
                this.editor = Some(editor);
                // The editor needs the room; it opens over the terminal.
                if this.layout == Layout::Side {
                    this.set_layout(Layout::Wide, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn scp_command(&self, entry: &FileEntry) -> String {
        let port = if self.port == 22 {
            String::new()
        } else {
            format!("-P {} ", self.port)
        };
        let recursive = if entry.is_dir { "-r " } else { "" };
        format!(
            "scp {recursive}{port}{}@{}:{} .",
            self.user,
            self.hostname,
            shell_quote(&entry.path)
        )
    }

    // ----- Keyboard -----

    fn selected_one(&self) -> Option<FileEntry> {
        let mut selection = self.pane(self.active).selection();
        (selection.len() == 1).then(|| selection.remove(0))
    }

    fn on_open(&mut self, _: &OpenSelected, _: &mut Window, cx: &mut Context<Self>) {
        let side = self.active;
        let selection = self.pane(side).selection();
        match selection.as_slice() {
            [one] if one.is_dir => self.navigate(side, one.path.clone(), cx),
            [] => {}
            _ => self.send_across(side, selection, cx),
        }
    }

    fn on_rename(&mut self, _: &RenameSelected, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_one() {
            self.start_naming(self.active, NameKind::Rename(entry), window, cx);
        }
    }

    fn on_delete(&mut self, _: &DeleteSelected, _: &mut Window, cx: &mut Context<Self>) {
        let selection = self.pane(self.active).selection();
        self.confirm_delete(self.active, selection, cx);
    }

    fn on_info(&mut self, _: &InfoSelected, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_one() {
            self.open_info(self.active, entry, window, cx);
        }
    }

    fn on_new_folder(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.start_naming(self.active, NameKind::NewFolder, window, cx);
    }

    fn on_edit(&mut self, _: &EditSelected, window: &mut Window, cx: &mut Context<Self>) {
        if self.active == Side::Remote
            && let Some(entry) = self.selected_one()
        {
            self.open_editor(entry, window, cx);
        }
    }

    fn on_go_up(&mut self, _: &GoUp, _: &mut Window, cx: &mut Context<Self>) {
        self.go_up(self.active, cx);
    }

    fn on_select_all(&mut self, _: &SelectAllFiles, _: &mut Window, cx: &mut Context<Self>) {
        let side = self.active;
        let all: Vec<String> = self.pane(side).visible().iter().map(|e| e.path.clone()).collect();
        self.pane_mut(side).selected = all;
        cx.notify();
    }

    fn on_prev(&mut self, _: &SelectPrev, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    fn on_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn on_switch(&mut self, _: &SwitchPane, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() {
            window.focus_next();
            return;
        }
        if self.layout != Layout::Side {
            self.active = self.active.other();
            cx.notify();
        }
    }

    fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() || self.dialog.take().is_some() {
            window.focus(&self.focus);
        } else if !self.conflicts.is_empty() {
            self.answer_conflict(None, cx);
        } else {
            cx.emit(FilesEvent::Close);
        }
        cx.notify();
    }

    // ----- Rendering -----

    fn render_header(&self, cx: &mut Context<Self>) -> gpui::Div {
        let connected = self.sftp().is_some();
        let can_download = connected && !self.remote.selected.is_empty();
        let upload = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if this.sftp().is_none() {
                return;
            }
            let selection = this.local.selection();
            if selection.is_empty() || this.layout == Layout::Side {
                this.pick_upload(window, cx);
            } else {
                this.send_across(Side::Local, selection, cx);
            }
        };
        let download = |this: &mut Self, cx: &mut Context<Self>| {
            let selection = this.remote.selection();
            if this.sftp().is_some() && !selection.is_empty() {
                this.send_across(Side::Remote, selection, cx);
            }
        };

        if self.layout == Layout::Side {
            return div()
                .h(px(44.))
                .pl(px(14.))
                .pr(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.))
                .border_b_1()
                .border_color(Palette::border())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_baseline()
                        .gap(px(8.))
                        .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child("SFTP"))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(Palette::text_muted())
                                .child(format!("{}@{}", self.user, self.hostname)),
                        ),
                )
                .child(
                    icon_button("sftp-upload", Icon::ArrowUp)
                        .when(!connected, |d| d.opacity(0.5))
                        .on_click(cx.listener(move |this, _, window, cx| upload(this, window, cx))),
                )
                .child(
                    icon_button("sftp-download", Icon::ArrowDown)
                        .when(!can_download, |d| d.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| download(this, cx))),
                )
                .child(
                    icon_button("sftp-expand", Icon::Maximize)
                        .on_click(cx.listener(|this, _, _, cx| this.set_layout(Layout::Wide, cx))),
                )
                .child(
                    icon_button("sftp-close", Icon::X)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(FilesEvent::Close))),
                );
        }

        let title = format!("{} · {}@{}", self.host_label, self.user, self.hostname);
        div()
            .h(px(52.))
            .px(px(16.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(Palette::border())
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(10.))
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("SFTP"))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(Palette::text_muted())
                            .child(title),
                    ),
            )
            .child(
                button("sftp-upload", "Upload", Tone::Secondary)
                    .child(button_icon(Icon::ArrowUp, Tone::Secondary))
                    .when(!connected, |d| d.opacity(0.5))
                    .on_click(cx.listener(move |this, _, window, cx| upload(this, window, cx))),
            )
            .child(
                button("sftp-download", "Download", Tone::Secondary)
                    .child(button_icon(Icon::ArrowDown, Tone::Secondary))
                    .when(!can_download, |d| d.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| download(this, cx))),
            )
            .map(|d| match self.layout {
                Layout::Page => d
                    .child(
                        button("sftp-open-terminal", "Terminal", Tone::Secondary)
                            .child(button_icon(Icon::Terminal, Tone::Secondary))
                            .when(!connected, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.sftp().is_some() {
                                    cx.emit(FilesEvent::OpenTerminal(this.remote.cwd.clone()));
                                }
                            })),
                    )
                    .child(
                        button("sftp-disconnect", "Disconnect", Tone::Secondary)
                            .child(button_icon(Icon::Power, Tone::Secondary))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FilesEvent::Close))),
                    ),
                _ => d
                    .child(
                        icon_button("sftp-dock", Icon::Sidebar)
                            .ml(px(4.))
                            .on_click(cx.listener(|this, _, _, cx| this.set_layout(Layout::Side, cx))),
                    )
                    .child(
                        icon_button("sftp-terminal", Icon::Terminal)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FilesEvent::Close))),
                    ),
            })
    }

    fn render_crumbs(&self, side: Side, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let cwd = &self.pane(side).cwd;
        // (label, path) from the root of this side down to the current folder.
        let mut crumbs: Vec<(String, String)> = Vec::new();
        match side {
            Side::Local => {
                let home = home_dir().to_string_lossy().into_owned();
                let (root, rest) = match cwd.strip_prefix(&home) {
                    Some(rest) if rest.is_empty() || rest.starts_with('/') => (home.clone(), rest.to_string()),
                    _ => ("/".to_string(), cwd.clone()),
                };
                crumbs.push(("This computer".into(), root.clone()));
                let mut acc = root;
                for part in rest.split('/').filter(|p| !p.is_empty()) {
                    acc = Path::new(&acc).join(part).to_string_lossy().into_owned();
                    crumbs.push((part.to_string(), acc.clone()));
                }
            }
            Side::Remote => {
                crumbs.push((self.host_label.clone(), "/".into()));
                let mut acc = String::new();
                for part in cwd.split('/').filter(|p| !p.is_empty()) {
                    acc.push('/');
                    acc.push_str(part);
                    crumbs.push((part.to_string(), acc.clone()));
                }
            }
        }
        let last = crumbs.len() - 1;
        div()
            .id(SharedString::from(format!("crumbs-{}", side.key())))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .overflow_x_scroll()
            .text_size(px(13.))
            .child(
                icon(if side == Side::Local { Icon::Monitor } else { Icon::Server })
                    .size(px(14.))
                    .mr(px(4.)),
            )
            .children(crumbs.into_iter().enumerate().map(|(i, (label, path))| {
                div()
                    .flex()
                    .items_center()
                    .flex_none()
                    .when(i > 0, |d| {
                        d.child(icon(Icon::ChevronRight).size(px(12.)).text_color(Palette::text_faint()))
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("crumb-{}-{i}", side.key())))
                            .px(px(5.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .map(|d| {
                                if i == last {
                                    d.text_color(Palette::text()).font_weight(FontWeight::MEDIUM)
                                } else {
                                    d.text_color(Palette::text_muted())
                                }
                            })
                            .hover(|s| s.bg(Palette::surface_hover()))
                            .on_click(cx.listener(move |this, _, _, cx| this.navigate(side, path.clone(), cx)))
                            .child(label),
                    )
            }))
    }

    fn render_row(&self, side: Side, entry: &FileEntry, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let pane = self.pane(side);
        let selected = pane.is_selected(&entry.path);
        let size = if entry.is_dir {
            "—".to_string()
        } else {
            format_bytes(entry.size)
        };
        let mut cells = vec![
            div()
                .flex()
                .items_center()
                .gap(px(9.))
                .min_w_0()
                .child(
                    icon(if entry.is_dir { Icon::Folder } else { Icon::File })
                        .size(px(15.))
                        .text_color(if entry.is_dir { Palette::accent() } else { Palette::text_muted() }),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(Palette::text())
                        .child(if entry.is_link {
                            format!("{} →", entry.name)
                        } else {
                            entry.name.clone()
                        }),
                )
                .into_any_element(),
            div().child(size).into_any_element(),
            div()
                .min_w_0()
                .truncate()
                .child(entry.modified.map(short_date).unwrap_or_default())
                .into_any_element(),
        ];
        if side == Side::Remote && self.layout != Layout::Side {
            cells.push(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .text_color(Palette::text_faint())
                    .child(
                        entry
                            .permissions
                            .map(|m| sftp::mode_string(m, entry.is_dir, entry.is_link))
                            .unwrap_or_default(),
                    )
                    .into_any_element(),
            );
        }
        let (table, _) = self.table(side);
        // Dragging a selected row carries the whole selection.
        let dragged = Dragged {
            side,
            entries: if selected { pane.selection() } else { vec![entry.clone()] },
        };
        let click_entry = entry.clone();
        let menu_entry = entry.clone();
        let drop_into = entry.is_dir.then(|| entry.path.clone());
        table
            .row(SharedString::from(format!("{}-{}", side.key(), entry.path)), cells, selected)
            .h(px(37.))
            .when(selected && self.active != side, |d| d.bg(Palette::selected()))
            .cursor_pointer()
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                this.click_row(side, &click_entry, event, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus);
                    this.active = side;
                    if !this.pane(side).is_selected(&menu_entry.path) {
                        this.pane_mut(side).select_only(&menu_entry.path);
                    }
                    let entries = this.pane(side).selection();
                    this.menu = Some(FileMenu {
                        side,
                        position: event.position,
                        entries,
                    });
                    cx.notify();
                }),
            )
            .on_drag(dragged, |dragged: &Dragged, _, _, cx| {
                let name = dragged.entries.first().map(|e| e.name.clone()).unwrap_or_default();
                let count = dragged.entries.len();
                cx.new(|_| DragPreview { name, count })
            })
            .when_some(drop_into, |d, into| {
                d.drag_over::<Dragged>(move |style, dragged, _, _| {
                    if dragged.side != side {
                        style.bg(Palette::accent_soft())
                    } else {
                        style
                    }
                })
                .on_drop(cx.listener(move |this, dragged: &Dragged, _, cx| {
                    this.drop_side = None;
                    if dragged.side != side {
                        this.transfer(dragged.side, dragged.entries.clone(), into.clone(), cx);
                    }
                    cx.notify();
                }))
            })
    }

    fn render_pane(&self, side: Side, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let pane = self.pane(side);
        let (table, labels) = self.table(side);
        let message = |text: &'static str| {
            div()
                .p(px(14.))
                .text_size(px(12.5))
                .text_color(Palette::text_muted())
                .child(text)
        };
        let status: Option<gpui::AnyElement> = match (side, &self.link) {
            (Side::Remote, Link::Waiting) => Some(message("Opening SFTP…").into_any_element()),
            (Side::Remote, Link::Disconnected) => Some(message("Not connected").into_any_element()),
            (Side::Remote, Link::Failed(err)) => {
                Some(div().p(px(14.)).child(error_text(err.clone())).into_any_element())
            }
            _ => None,
        };
        let rows: Vec<_> = if status.is_some() {
            Vec::new()
        } else {
            pane.visible()
                .into_iter()
                .map(|e| self.render_row(side, e, cx).into_any_element())
                .collect()
        };
        let empty = rows.is_empty() && !pane.loading && status.is_none() && pane.error.is_none();
        let dropping = self.drop_side == Some(side) && cx.has_active_drag();
        let target = pane.cwd.clone();
        let drop_into = pane.cwd.clone();

        div()
            .id(SharedString::from(format!("pane-{}", side.key())))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .relative()
            .border_2()
            .rounded(px(10.))
            .border_color(if dropping { Palette::accent_fill() } else { gpui::transparent_black() })
            .on_drag_move::<Dragged>(cx.listener(move |this, event: &DragMoveEvent<Dragged>, _, cx| {
                let (from, count) = {
                    let dragged = event.drag(cx);
                    (dragged.side, dragged.entries.len())
                };
                let inside = event.bounds.contains(&event.event.position) && from != side;
                let next = if inside {
                    Some(side)
                } else if this.drop_side == Some(side) {
                    None
                } else {
                    this.drop_side
                };
                if next != this.drop_side {
                    this.drop_side = next;
                    this.drop_count = count;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(move |this, dragged: &Dragged, _, cx| {
                this.drop_side = None;
                if dragged.side != side && !drop_into.is_empty() {
                    this.transfer(dragged.side, dragged.entries.clone(), drop_into.clone(), cx);
                }
                cx.notify();
            }))
            .when(side == Side::Remote, |d| {
                d.drag_over::<ExternalPaths>(|s, _, _, _| s.border_color(Palette::accent_fill()))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        this.upload_paths(paths.paths().to_vec(), cx);
                    }))
            })
            .child(
                div()
                    .h(px(38.))
                    .pl(px(10.))
                    .pr(px(6.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .border_b_1()
                    .border_color(Palette::border())
                    .child(self.render_crumbs(side, cx))
                    .child(
                        icon_button(SharedString::from(format!("more-{}", side.key())), Icon::More)
                            .size(px(26.))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.active = side;
                                    this.menu = Some(FileMenu {
                                        side,
                                        position: event.position,
                                        entries: Vec::new(),
                                    });
                                    cx.notify();
                                }),
                            ),
                    ),
            )
            .child(div().px(px(2.)).child(table.header(labels)))
            .when_some(pane.error.clone(), |d, e| d.child(div().px(px(12.)).py(px(8.)).child(error_text(e))))
            .child(
                div()
                    .id(SharedString::from(format!("list-{}", side.key())))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(2.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus);
                        this.active = side;
                        this.menu = None;
                        let pane = this.pane_mut(side);
                        pane.selected.clear();
                        pane.anchor = None;
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            window.focus(&this.focus);
                            this.active = side;
                            this.menu = Some(FileMenu {
                                side,
                                position: event.position,
                                entries: Vec::new(),
                            });
                            cx.notify();
                        }),
                    )
                    .children(status)
                    .when(pane.loading && rows.is_empty(), |d| d.child(message("Loading…")))
                    .when(empty, |d| d.child(message("This folder is empty")))
                    .children(rows),
            )
            .when(dropping, |d| {
                let what = if self.drop_count == 1 {
                    "1 item".to_string()
                } else {
                    format!("{} items", self.drop_count)
                };
                let text = match side {
                    Side::Remote => format!("Drop to upload {what} to {target}"),
                    Side::Local => format!(
                        "Drop to download {what} to {}",
                        super::auth::home_relative(Path::new(&target))
                    ),
                };
                d.child(
                    div()
                        .absolute()
                        .bottom(px(28.))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .h(px(32.))
                                .px(px(14.))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .rounded_full()
                                .bg(Palette::accent_fill())
                                .text_color(Palette::accent_text())
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(
                                    icon(if side == Side::Remote { Icon::ArrowUp } else { Icon::ArrowDown })
                                        .size(px(14.))
                                        .text_color(Palette::accent_text()),
                                )
                                .child(text),
                        ),
                )
            })
    }

    fn render_menu(&self, state: &FileMenu, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let side = state.side;
        let entries = state.entries.clone();
        let single = (entries.len() == 1).then(|| entries[0].clone());
        let connected = self.sftp().is_some();
        let cwd = self.pane(side).cwd.clone();

        // A menu line that closes the menu, then runs `f`.
        let item = |id: &'static str,
                        label: SharedString,
                        keys: Option<&'static str>,
                        danger: bool,
                        f: Box<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>| {
            menu_item(id, label, keys, danger).on_click(cx.listener(move |this, _, window, cx| {
                this.menu = None;
                f(this, window, cx);
                cx.notify();
            }))
        };

        let mut items: Vec<gpui::AnyElement> = Vec::new();
        macro_rules! add {
            ($id:expr, $label:expr, $keys:expr, $danger:expr, $f:expr) => {
                items.push(item($id, $label.into(), $keys, $danger, Box::new($f)).into_any_element())
            };
        }
        macro_rules! sep {
            () => {
                items.push(menu_separator().into_any_element())
            };
        }

        if entries.is_empty() {
            // The menu of the folder itself.
            let hidden = self.pane(side).show_hidden;
            if side == Side::Local || connected {
                add!("m-new", "New Folder", Some("Ctrl Shift N"), false, move |this, window, cx| {
                    this.start_naming(side, NameKind::NewFolder, window, cx)
                });
            }
            add!("m-refresh", "Refresh", None, false, move |this, _, cx| this.refresh(side, cx));
            if side == Side::Remote && connected {
                add!("m-upload", "Upload Files…", None, false, |this, window, cx| this.pick_upload(window, cx));
            }
            add!(
                "m-hidden",
                if hidden { "Hide Hidden Files" } else { "Show Hidden Files" },
                None,
                false,
                move |this, _, _| {
                    let pane = this.pane_mut(side);
                    pane.show_hidden = !pane.show_hidden;
                }
            );
            sep!();
            let path = cwd.clone();
            add!("m-copy-dir", "Copy Path", None, false, move |this, _, cx| this.copy(path.clone(), cx));
            let path = cwd.clone();
            match side {
                Side::Remote => add!("m-term-dir", "Open Terminal Here", None, false, move |_, _, cx| {
                    cx.emit(FilesEvent::OpenTerminal(path.clone()))
                }),
                Side::Local => add!("m-reveal-dir", "Open in File Manager", None, false, move |_, _, _| {
                    launch("xdg-open", &path)
                }),
            }
        } else if side == Side::Remote {
            if let Some(dir) = single.clone().filter(|e| e.is_dir) {
                add!("m-open", "Open", None, false, move |this, _, cx| {
                    this.navigate(Side::Remote, dir.path.clone(), cx)
                });
            }
            let e = entries.clone();
            add!("m-download", "Download", Some("Enter"), false, move |this, _, cx| {
                this.send_across(Side::Remote, e.clone(), cx)
            });
            let e = entries.clone();
            add!("m-download-to", "Download To…", None, false, move |this, window, cx| {
                this.download_to(e.clone(), window, cx)
            });
            if let Some(file) = single.clone().filter(|e| !e.is_dir) {
                add!("m-edit", "Open in Editor", Some("Ctrl E"), false, move |this, window, cx| {
                    this.open_editor(file.clone(), window, cx)
                });
            }
            sep!();
            if let Some(entry) = single.clone() {
                add!("m-rename", "Rename", Some("F2"), false, move |this, window, cx| {
                    this.start_naming(Side::Remote, NameKind::Rename(entry.clone()), window, cx)
                });
            }
            let e = entries.clone();
            add!("m-duplicate", "Duplicate", None, false, move |this, _, cx| this.duplicate(e.clone(), cx));
            let e = entries.clone();
            add!("m-move", "Move To…", None, false, move |this, window, cx| {
                this.start_naming(Side::Remote, NameKind::MoveTo(e.clone()), window, cx)
            });
            add!("m-new", "New Folder", Some("Ctrl Shift N"), false, |this, window, cx| {
                this.start_naming(Side::Remote, NameKind::NewFolder, window, cx)
            });
            sep!();
            if let Some(entry) = single.clone() {
                let path = entry.path.clone();
                add!("m-copy", "Copy Path", None, false, move |this, _, cx| this.copy(path.clone(), cx));
                let scp = self.scp_command(&entry);
                add!("m-scp", "Copy as scp Command", None, false, move |this, _, cx| this.copy(scp.clone(), cx));
                let term = if entry.is_dir { entry.path.clone() } else { cwd.clone() };
                add!("m-term", "Open Terminal Here", None, false, move |_, _, cx| {
                    cx.emit(FilesEvent::OpenTerminal(term.clone()))
                });
                add!("m-info", "Get Info", Some("Ctrl I"), false, move |this, window, cx| {
                    this.open_info(Side::Remote, entry.clone(), window, cx)
                });
                sep!();
            }
            let e = entries.clone();
            add!("m-delete", "Delete…", Some("Del"), true, move |this, _, cx| {
                this.confirm_delete(Side::Remote, e.clone(), cx)
            });
        } else {
            if connected {
                let e = entries.clone();
                add!("m-upload", "Upload", Some("Enter"), false, move |this, _, cx| {
                    this.send_across(Side::Local, e.clone(), cx)
                });
            }
            if let Some(entry) = single.clone() {
                add!("m-open", "Open", None, false, move |this, _, cx| {
                    if entry.is_dir {
                        this.navigate(Side::Local, entry.path.clone(), cx)
                    } else {
                        launch("xdg-open", &entry.path)
                    }
                });
            }
            sep!();
            if let Some(entry) = single.clone() {
                let rename = entry.clone();
                add!("m-rename", "Rename", Some("F2"), false, move |this, window, cx| {
                    this.start_naming(Side::Local, NameKind::Rename(rename.clone()), window, cx)
                });
            }
            add!("m-new", "New Folder", Some("Ctrl Shift N"), false, |this, window, cx| {
                this.start_naming(Side::Local, NameKind::NewFolder, window, cx)
            });
            sep!();
            if let Some(entry) = single.clone() {
                let path = entry.path.clone();
                add!("m-copy", "Copy Path", None, false, move |this, _, cx| this.copy(path.clone(), cx));
                add!("m-info", "Get Info", Some("Ctrl I"), false, move |this, window, cx| {
                    this.open_info(Side::Local, entry.clone(), window, cx)
                });
                sep!();
            }
            let e = entries.clone();
            add!("m-trash", "Move to Trash…", Some("Del"), true, move |this, _, cx| {
                this.confirm_delete(Side::Local, e.clone(), cx)
            });
        }

        let panel = menu("file-menu")
            .min_w(px(240.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }))
            .children(items);
        deferred(
            anchored()
                .position(state.position)
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        )
        .with_priority(1)
    }

    fn render_transfers(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if self.transfers.is_empty() {
            return None;
        }
        let count = |f: &dyn Fn(&Transfer) -> bool| self.transfers.iter().filter(|t| f(t)).count();
        let paused = count(&|t| matches!(t.state, TransferState::Running) && t.progress.paused.load(Ordering::Relaxed));
        let active = count(&|t| matches!(t.state, TransferState::Running)) - paused;
        let waiting = count(&|t| matches!(t.state, TransferState::Waiting));
        let failed = count(&|t| matches!(t.state, TransferState::Failed(_)));
        let finished = count(&|t| t.finished());
        let parts: Vec<String> = [(failed, "failed"), (active, "active"), (paused, "paused"), (waiting, "waiting")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, word)| format!("{n} {word}"))
            .collect();
        let summary = if parts.is_empty() {
            "All done".to_string()
        } else {
            parts.join(", ")
        };
        Some(
            div()
                .flex_none()
                .max_h(px(220.))
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(Palette::border())
                .child(
                    div()
                        .h(px(40.))
                        .px(px(16.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .border_b_1()
                        .border_color(Palette::border())
                        .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("Transfers"))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.5))
                                .text_color(Palette::text_muted())
                                .child(summary),
                        )
                        .when(failed > 0, |d| {
                            d.child(
                                button("retry-all", "Retry All", Tone::Secondary)
                                    .h(px(26.))
                                    .px(px(10.))
                                    .on_click(cx.listener(|this, _, _, cx| this.retry_all(cx))),
                            )
                        })
                        .when(finished > 0, |d| {
                            d.child(
                                button("clear-transfers", "Clear Finished", Tone::Secondary)
                                    .h(px(26.))
                                    .px(px(10.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.transfers.retain(|t| !t.finished());
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .child(
                    div()
                        .id("transfer-list")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .children(self.transfers.iter().map(|t| self.render_transfer(t, cx))),
                ),
        )
    }

    fn render_transfer(&self, t: &Transfer, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = t.id;
        let done = t.progress.done.load(Ordering::Relaxed);
        let total = t.progress.total.load(Ordering::Relaxed);
        let paused = t.progress.paused.load(Ordering::Relaxed);
        let (status, color) = match &t.state {
            TransferState::Waiting => (
                if t.job.source.size > 0 {
                    format!("Waiting · {}", format_bytes(t.job.source.size))
                } else {
                    "Waiting".into()
                },
                Palette::text_muted(),
            ),
            TransferState::Running if paused => (
                format!("Paused at {} of {}", format_bytes(done), format_bytes(total)),
                Palette::text_muted(),
            ),
            TransferState::Running => {
                let mut text = format!("{} of {}", format_bytes(done), format_bytes(total));
                if t.speed > 1. {
                    let left = total.saturating_sub(done) as f64 / t.speed;
                    text.push_str(&format!(" · {}/s · {}", format_bytes(t.speed as u64), time_left(left)));
                }
                (text, Palette::text_muted())
            }
            TransferState::Done(text) => (text.clone(), Palette::text_muted()),
            TransferState::Failed(text) => (text.clone(), Palette::danger()),
            TransferState::Cancelled => ("Cancelled".into(), Palette::text_muted()),
        };
        let bar = match &t.state {
            TransferState::Waiting => Some((0., Palette::accent_fill())),
            TransferState::Running if paused => Some((t.progress.fraction(), Palette::thumb())),
            TransferState::Running => Some((t.progress.fraction(), Palette::accent_fill())),
            TransferState::Failed(_) => Some((t.progress.fraction(), Palette::danger())),
            _ => None,
        };
        let glyph = match (&t.state, paused) {
            (TransferState::Failed(_), _) => Icon::Alert,
            (TransferState::Running, true) => Icon::Pause,
            _ if t.job.upload => Icon::ArrowUp,
            _ => Icon::ArrowDown,
        };
        let failed = matches!(t.state, TransferState::Failed(_));
        let progress = t.progress.clone();
        div()
            .min_h(px(52.))
            .px(px(16.))
            .py(px(9.))
            .flex()
            .items_center()
            .gap(px(14.))
            .border_b_1()
            .border_color(Palette::border())
            .child(
                icon(glyph)
                    .size(px(15.))
                    .text_color(if failed { Palette::danger() } else { Palette::text_muted() }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(t.job.source.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(relative(0.65))
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(color)
                                    .child(status),
                            ),
                    )
                    .when_some(bar, |d, (fraction, fill)| {
                        d.child(
                            div()
                                .h(px(3.))
                                .w_full()
                                .rounded_full()
                                .bg(Palette::control())
                                .child(div().h_full().rounded_full().bg(fill).w(relative(fraction))),
                        )
                    }),
            )
            .map(|d| match &t.state {
                TransferState::Running => d.child(
                    icon_button(
                        SharedString::from(format!("pause-{id}")),
                        if paused { Icon::Play } else { Icon::Pause },
                    )
                    .size(px(26.))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let now = !progress.paused.load(Ordering::Relaxed);
                        progress.paused.store(now, Ordering::Relaxed);
                        cx.notify();
                    })),
                ),
                TransferState::Waiting => d.child(
                    icon_button(SharedString::from(format!("cancel-{id}")), Icon::X)
                        .size(px(26.))
                        .on_click(cx.listener(move |this, _, _, cx| this.cancel(id, cx))),
                ),
                TransferState::Failed(_) => d.child(
                    button(SharedString::from(format!("retry-{id}")), "Retry", Tone::Secondary)
                        .h(px(28.))
                        .on_click(cx.listener(move |this, _, _, cx| this.retry(id, cx))),
                ),
                TransferState::Done(_) => d.child(
                    div()
                        .size(px(26.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(Icon::Check).size(px(15.)).text_color(Palette::success())),
                ),
                TransferState::Cancelled => d.child(div().size(px(26.))),
            })
    }

    fn render_dialog(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let Some(state) = &self.dialog else {
            let (job, existing) = self.conflicts.front()?;
            return Some(self.render_conflict(job, existing, cx).into_any_element());
        };
        let cancel = |id: &'static str| {
            button(id, "Cancel", Tone::Secondary)
                .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx)))
        };
        Some(match state {
            Dialog::Naming { side, kind, error } => {
                let (heading, action) = match kind {
                    NameKind::NewFolder => ("New Folder".to_string(), "Create"),
                    NameKind::Rename(entry) => (format!("Rename “{}”", entry.name), "Rename"),
                    NameKind::MoveTo(entries) if entries.len() == 1 => (format!("Move “{}”", entries[0].name), "Move"),
                    NameKind::MoveTo(entries) => (format!("Move {} items", entries.len()), "Move"),
                };
                let place = match side {
                    Side::Local => "On this computer".to_string(),
                    Side::Remote => format!("On {}", self.host_label),
                };
                let label = if matches!(kind, NameKind::MoveTo(_)) { "Folder" } else { "Name" };
                dialog(460.)
                    .child(dialog_header(
                        if matches!(kind, NameKind::NewFolder) { Icon::FolderPlus } else { Icon::Pencil },
                        Palette::accent(),
                        heading,
                        Some(place.into()),
                    ))
                    .child(
                        super::dialog_body()
                            .child(super::form_row(label, self.name_input.clone()))
                            .when_some(error.clone(), |d, e| d.child(super::form_note(error_text(e)))),
                    )
                    .child(
                        dialog_footer()
                            .child(div().flex_1())
                            .child(cancel("name-cancel"))
                            .child(
                                button("name-ok", action, Tone::Primary)
                                    .on_click(cx.listener(|this, _, window, cx| this.finish_naming(window, cx))),
                            ),
                    )
                    .into_any_element()
            }
            Dialog::Delete { side, entries } => {
                let what = if entries.len() == 1 {
                    format!("“{}”", entries[0].name)
                } else {
                    format!("{} items", entries.len())
                };
                let has_dir = entries.iter().any(|e| e.is_dir);
                let (heading, text, action) = match side {
                    Side::Local => (
                        format!("Move {what} to the trash?"),
                        "You can restore it from the trash in your file manager.".to_string(),
                        "Move to Trash",
                    ),
                    Side::Remote => (
                        format!("Delete {what} from {}?", self.host_label),
                        if has_dir {
                            "Folders are deleted with everything in them. This can’t be undone.".to_string()
                        } else {
                            "This can’t be undone.".to_string()
                        },
                        "Delete",
                    ),
                };
                dialog(440.)
                    .child(dialog_intro(Icon::Alert, Palette::danger(), heading, text))
                    .child(div().h(px(18.)))
                    .child(
                        dialog_footer()
                            .child(div().flex_1())
                            .child(cancel("del-cancel"))
                            .child(
                                button("del-ok", action, Tone::Primary)
                                    .bg(Palette::danger())
                                    .hover(|s| s.opacity(0.9))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        window.focus(&this.focus);
                                        this.delete(cx);
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            Dialog::Info(info) => self.render_info(info, cx).into_any_element(),
        })
    }

    fn render_conflict(&self, job: &Job, existing: &FileEntry, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let others = self.conflicts.len() - 1;
        let (place, dir) = if job.upload {
            (self.host_label.clone(), job.into.clone())
        } else {
            ("this computer".to_string(), super::auth::home_relative(Path::new(&job.into)))
        };
        let text = if job.source.is_dir && existing.is_dir {
            format!("Replacing merges the two folders in {dir}. Files with the same name are overwritten. This can’t be undone.")
        } else {
            format!("Replacing it overwrites the copy in {dir}. This can’t be undone.")
        };
        let card = |heading: String, entry: &FileEntry| {
            div()
                .flex_1()
                .min_w_0()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .rounded(px(10.))
                .border_1()
                .border_color(Palette::border_strong())
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(Palette::text())
                        .child(heading),
                )
                .child(div().text_size(px(13.)).child(if entry.is_dir {
                    "Folder".to_string()
                } else {
                    format_bytes(entry.size)
                }))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(Palette::text_secondary())
                        .child(entry.modified.map(|m| format!("Modified {}", long_date(m))).unwrap_or_default()),
                )
        };
        let (from_label, to_label) = if job.upload {
            ("Uploading from this computer".to_string(), format!("Already on {}", self.host_label))
        } else {
            (format!("Downloading from {}", self.host_label), "Already on this computer".to_string())
        };
        let mut source = job.source.clone();
        if source.modified.is_none() && job.upload {
            source.modified = std::fs::metadata(&source.path)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
        }
        dialog(480.)
            .child(dialog_intro(
                if job.source.is_dir { Icon::Folder } else { Icon::File },
                Palette::accent(),
                format!("“{}” already exists on {place}", job.source.name),
                text,
            ))
            .child(
                super::dialog_body()
                    .pt(px(8.))
                    .child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .child(card(from_label, &source))
                            .child(card(to_label, existing)),
                    )
                    .when(others > 0, |d| {
                        d.child(
                            checkbox(
                                "apply-all",
                                format!("Do this for the other {others} conflict{}", if others == 1 { "" } else { "s" }),
                                self.apply_to_all,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.apply_to_all = !this.apply_to_all;
                                cx.notify();
                            })),
                        )
                    }),
            )
            .child(
                dialog_footer()
                    .child(
                        button("conflict-skip", "Skip", Tone::Secondary)
                            .on_click(cx.listener(|this, _, _, cx| this.answer_conflict(None, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        button("conflict-both", "Keep Both", Tone::Secondary)
                            .on_click(cx.listener(|this, _, _, cx| this.answer_conflict(Some(Conflict::KeepBoth), cx))),
                    )
                    .child(
                        button("conflict-replace", "Replace", Tone::Primary)
                            .on_click(cx.listener(|this, _, _, cx| this.answer_conflict(Some(Conflict::Replace), cx))),
                    ),
            )
    }

    fn render_info(&self, info: &Info, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let entry = &info.entry;
        let names = match info.side {
            Side::Local => self.local_names.as_ref(),
            Side::Remote => self.remote_names.as_ref(),
        };
        let name_of = |id: Option<u32>, users: bool| -> String {
            let Some(id) = id else { return "—".into() };
            names
                .and_then(|n| if users { n.users.get(&id) } else { n.groups.get(&id) })
                .cloned()
                .unwrap_or_else(|| id.to_string())
        };
        let (place, location) = match info.side {
            Side::Local => ("this computer".to_string(), local_parent(&entry.path).unwrap_or_default()),
            Side::Remote => (
                self.host_label.clone(),
                format!("{}:{}", self.host_label, sftp::parent(&entry.path).unwrap_or_else(|| "/".into())),
            ),
        };
        let label = |text: &'static str| {
            div()
                .w(px(76.))
                .flex_none()
                .text_right()
                .text_color(Palette::text_muted())
                .child(text)
        };
        let fact = |name: &'static str, value: String, mono: bool| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(label(name))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .when(mono, |d| d.font_family(MONO_FONT).text_size(px(12.5)))
                        .child(value),
                )
        };
        let value = |text: String| {
            div()
                .flex_1()
                .min_w_0()
                .h(px(30.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .bg(Palette::field())
                .border_1()
                .border_color(Palette::border())
                .truncate()
                .child(text)
        };
        let mode = info.mode;
        let grid_row = |who: &'static str, shift: u32| {
            div()
                .h(px(37.))
                .flex()
                .items_center()
                .border_t_1()
                .border_color(Palette::border())
                .child(div().flex_1().px(px(12.)).font_weight(FontWeight::MEDIUM).child(who))
                .children([(4u32, "r"), (2, "w"), (1, "x")].map(|(bit, key)| {
                    let bit = bit << shift;
                    div().w(px(88.)).child(
                        checkbox(SharedString::from(format!("perm-{who}-{key}")), "", mode & bit != 0)
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_bit(bit, cx))),
                    )
                }))
        };
        let rows = [grid_row("Owner", 6), grid_row("Group", 3), grid_row("Everyone", 0)];
        let path = entry.path.clone();
        dialog(460.)
            .child(dialog_header(
                if entry.is_dir { Icon::Folder } else { Icon::File },
                Palette::text_muted(),
                entry.name.clone(),
                Some(format!("{} on {place}", kind_of(entry)).into()),
            ))
            .child(
                div()
                    .px(px(22.))
                    .pt(px(12.))
                    .pb(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(fact("Where", location, true))
                    .when(!entry.is_dir, |d| d.child(fact("Size", format_bytes(entry.size), false)))
                    .when_some(entry.modified, |d, m| d.child(fact("Modified", capitalized(&long_date(m)), false))),
            )
            .child(div().mx(px(22.)).h(px(1.)).bg(Palette::border()))
            .child(
                div()
                    .px(px(22.))
                    .pt(px(14.))
                    .pb(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(label("Owner"))
                            .child(value(name_of(entry.uid, true)))
                            .child(div().flex_none().text_color(Palette::text_muted()).child("Group"))
                            .child(value(name_of(entry.gid, false))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(label("Mode"))
                            .child(div().w(px(72.)).child(info.input.clone()))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.5))
                                    .text_color(Palette::text_muted())
                                    .child(sftp::mode_string(mode, entry.is_dir, entry.is_link)),
                            ),
                    )
                    .child(
                        div()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(Palette::border_strong())
                            .text_size(px(13.))
                            .child(
                                div()
                                    .h(px(32.))
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.5))
                                    .text_color(Palette::text_muted())
                                    .child(div().flex_1().px(px(12.)).child("Who"))
                                    .child(div().w(px(88.)).child("Read"))
                                    .child(div().w(px(88.)).child("Write"))
                                    .child(div().w(px(88.)).child("Run")),
                            )
                            .children(rows),
                    )
                    .when_some(info.error.clone(), |d, e| d.child(error_text(e))),
            )
            .child(
                dialog_footer()
                    .child(
                        button("info-copy", "Copy Path", Tone::Secondary)
                            .child(button_icon(Icon::Copy, Tone::Secondary))
                            .on_click(cx.listener(move |this, _, _, cx| this.copy(path.clone(), cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        button("info-cancel", "Cancel", Tone::Secondary)
                            .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx))),
                    )
                    .child(
                        button("info-apply", if info.busy { "Applying…" } else { "Apply" }, Tone::Primary)
                            .on_click(cx.listener(|this, _, _, cx| this.apply_info(cx))),
                    ),
            )
    }
}

impl Render for FilesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(editor) = &self.editor {
            return div().size_full().child(editor.clone()).into_any_element();
        }
        let dialog_view = self.render_dialog(cx);
        let menu_view = self.menu.as_ref().map(|m| self.render_menu(m, cx));
        div()
            .id("sftp")
            .key_context("Files")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_rename))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_info))
            .on_action(cx.listener(Self::on_new_folder))
            .on_action(cx.listener(Self::on_edit))
            .on_action(cx.listener(Self::on_go_up))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_prev))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_switch))
            .on_action(cx.listener(Self::on_dismiss))
            .size_full()
            .flex()
            .flex_col()
            .bg(Palette::app())
            .child(self.render_header(cx))
            .child(div().flex_1().min_h_0().flex().p(px(2.)).map(|d| {
                if self.layout == Layout::Side {
                    d.child(self.render_pane(Side::Remote, cx))
                } else {
                    d.child(self.render_pane(Side::Local, cx))
                        .child(div().w(px(1.)).h_full().bg(Palette::border()))
                        .child(self.render_pane(Side::Remote, cx))
                }
            }))
            .children(self.render_transfers(cx))
            .children(menu_view)
            .when_some(dialog_view, |d, view| d.child(modal("files-dialog", window, view)))
            .into_any_element()
    }
}
