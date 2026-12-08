//! The SFTP file browser that sits beside a terminal session.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable, FontWeight,
    MouseButton, MouseDownEvent, PathPromptOptions, Pixels, Point, SharedString, Subscription,
    Task, Window, anchored, deferred, div, prelude::*, px, relative,
};

use super::input::{InputEvent, TextInput};
use super::{Tone, button, error_text, format_bytes, icon, icon_button};
use crate::assets::Icon;
use crate::sftp::{self, Progress, RemoteEntry, Sftp};
use crate::theme::{MONO_FONT, Palette};

pub enum FilesEvent {
    Close,
}

enum Link {
    Waiting,
    Ready(Sftp),
    Failed(String),
    Disconnected,
}

enum Naming {
    NewFolder,
    Rename(RemoteEntry),
}

enum TransferState {
    Running,
    Done(String),
    Failed(String),
}

struct Transfer {
    id: u64,
    name: String,
    upload: bool,
    progress: Arc<Progress>,
    state: TransferState,
}

struct EntryMenu {
    entry: RemoteEntry,
    position: Point<Pixels>,
    confirm_delete: bool,
}

pub struct FilesPanel {
    focus: FocusHandle,
    link: Link,
    cwd: String,
    home: Option<String>,
    entries: Vec<RemoteEntry>,
    loading: bool,
    error: Option<String>,
    selected: Option<String>,
    naming: Option<Naming>,
    name_input: Entity<TextInput>,
    menu: Option<EntryMenu>,
    transfers: Vec<Transfer>,
    next_transfer: u64,
    /// Bumped on every listing so a slow, stale answer is ignored.
    generation: u64,
    _poll: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FilesEvent> for FilesPanel {}

fn downloads_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|d| d.download_dir().map(PathBuf::from))
        .or_else(std::env::home_dir)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

impl FilesPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name_input = cx.new(|cx| TextInput::new("Name", 1, cx));
        let subscriptions = vec![cx.subscribe_in(
            &name_input,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::Submit = event {
                    this.finish_naming(cx);
                }
            },
        )];
        Self {
            focus: cx.focus_handle(),
            link: Link::Waiting,
            cwd: String::new(),
            home: None,
            entries: Vec::new(),
            loading: false,
            error: None,
            selected: None,
            naming: None,
            name_input,
            menu: None,
            transfers: Vec::new(),
            next_transfer: 0,
            generation: 0,
            _poll: None,
            _subscriptions: subscriptions,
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
        self.menu = None;
        self.naming = None;
        cx.notify();
    }

    pub fn set_session(&mut self, result: Result<Sftp, String>, window: &mut Window, cx: &mut Context<Self>) {
        match result {
            Err(err) => self.link = Link::Failed(err),
            Ok(sftp) => {
                self.link = Link::Ready(sftp.clone());
                if self.cwd.is_empty() {
                    let home = sftp.home();
                    cx.spawn_in(window, async move |this, cx| {
                        let home = home.await.unwrap_or_else(|_| "/".into());
                        this.update(cx, |this, cx| {
                            this.home = Some(home.clone());
                            this.navigate(home, cx)
                        })
                        .ok();
                    })
                    .detach();
                } else {
                    self.navigate(self.cwd.clone(), cx);
                }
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

    fn navigate(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp() else { return };
        self.generation += 1;
        let generation = self.generation;
        self.loading = true;
        self.menu = None;
        let listing = sftp.list(path.clone());
        cx.spawn(async move |this, cx| {
            let result = listing.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(entries) => {
                        if this.cwd != path {
                            this.selected = None;
                        }
                        this.cwd = path;
                        this.entries = entries;
                        this.error = None;
                    }
                    Err(err) => this.error = Some(format!("Could not open {path}: {err:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.cwd.is_empty() {
            self.navigate(self.cwd.clone(), cx);
        }
    }

    fn go_up(&mut self, cx: &mut Context<Self>) {
        if let Some(parent) = sftp::parent(&self.cwd) {
            self.navigate(parent, cx);
        }
    }

    fn open(&mut self, entry: &RemoteEntry, cx: &mut Context<Self>) {
        if entry.is_dir {
            self.navigate(entry.path.clone(), cx);
        } else {
            self.download(entry.clone(), cx);
        }
    }

    fn start_naming(&mut self, naming: Naming, window: &mut Window, cx: &mut Context<Self>) {
        let text = match &naming {
            Naming::NewFolder => String::new(),
            Naming::Rename(entry) => entry.name.clone(),
        };
        self.name_input.update(cx, |i, cx| i.set_text(&text, cx));
        window.focus(&self.name_input.read(cx).focus_handle(cx));
        self.naming = Some(naming);
        self.menu = None;
        cx.notify();
    }

    fn finish_naming(&mut self, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp() else { return };
        let name = self.name_input.read(cx).text().trim().to_string();
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            self.error = Some("Enter a name without slashes".into());
            cx.notify();
            return;
        }
        let Some(naming) = self.naming.take() else { return };
        type Job = std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>>>>;
        let job: Job = match naming {
            Naming::NewFolder => Box::pin(sftp.mkdir(sftp::join(&self.cwd, &name))),
            Naming::Rename(entry) => {
                if entry.name == name {
                    cx.notify();
                    return;
                }
                let target = sftp::join(&self.cwd, &name);
                let parent = sftp::parent(&entry.path).unwrap_or_else(|| self.cwd.clone());
                let target = if parent == self.cwd { target } else { sftp::join(&parent, &name) };
                self.selected = Some(target.clone());
                Box::pin(sftp.rename(entry.path, target))
            }
        };
        self.run(job, cx);
    }

    /// Runs a file operation, then shows its error or refreshes the listing.
    fn run(&mut self, job: impl std::future::Future<Output = anyhow::Result<()>> + 'static, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.error = None,
                    Err(err) => this.error = Some(format!("{err:#}")),
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn delete(&mut self, entry: RemoteEntry, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp() else { return };
        self.menu = None;
        self.run(sftp.remove(entry), cx);
    }

    fn download(&mut self, entry: RemoteEntry, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp() else { return };
        self.menu = None;
        let progress = Arc::new(Progress::default());
        let job = sftp.download(entry.clone(), downloads_dir(), progress.clone());
        let id = self.add_transfer(entry.name.clone(), false, progress, cx);
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                let state = match result {
                    Ok(path) => TransferState::Done(format!("Saved to {}", super::auth::home_relative(&path))),
                    Err(err) => TransferState::Failed(format!("{err:#}")),
                };
                this.finish_transfer(id, state);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn upload(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp() else { return };
        if self.cwd.is_empty() {
            return;
        }
        for path in paths {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let progress = Arc::new(Progress::default());
            let job = sftp.upload(path, self.cwd.clone(), progress.clone());
            let id = self.add_transfer(name, true, progress, cx);
            let dir = self.cwd.clone();
            cx.spawn(async move |this, cx| {
                let result = job.await;
                this.update(cx, |this, cx| {
                    let state = match result {
                        Ok(_) => TransferState::Done("Uploaded".into()),
                        Err(err) => TransferState::Failed(format!("{err:#}")),
                    };
                    this.finish_transfer(id, state);
                    if this.cwd == dir {
                        this.refresh(cx);
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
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
                this.update(cx, |this, cx| this.upload(paths, cx)).ok();
            }
        })
        .detach();
    }

    fn add_transfer(&mut self, name: String, upload: bool, progress: Arc<Progress>, cx: &mut Context<Self>) -> u64 {
        // Keep the list short by dropping the oldest finished transfers.
        while self.transfers.len() >= 8 {
            match self.transfers.iter().position(|t| !matches!(t.state, TransferState::Running)) {
                Some(i) => {
                    self.transfers.remove(i);
                }
                None => break,
            }
        }
        self.next_transfer += 1;
        let id = self.next_transfer;
        self.transfers.push(Transfer {
            id,
            name,
            upload,
            progress,
            state: TransferState::Running,
        });
        self.ensure_polling(cx);
        id
    }

    fn finish_transfer(&mut self, id: u64, state: TransferState) {
        if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
            t.state = state;
        }
    }

    /// Redraws while transfers run, so progress bars move.
    fn ensure_polling(&mut self, cx: &mut Context<Self>) {
        if self._poll.is_some() {
            return;
        }
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                let running = this
                    .update(cx, |this, cx| {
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

    fn render_breadcrumbs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut crumbs = vec![("/".to_string(), "/".to_string())];
        let mut acc = String::new();
        for part in self.cwd.split('/').filter(|p| !p.is_empty()) {
            acc.push('/');
            acc.push_str(part);
            crumbs.push((part.to_string(), acc.clone()));
        }
        let last = crumbs.len() - 1;
        div()
            .id("crumbs")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .overflow_x_scroll()
            .font_family(MONO_FONT)
            .text_size(px(12.))
            .children(crumbs.into_iter().enumerate().map(|(i, (label, path))| {
                div()
                    .flex()
                    .items_center()
                    .flex_none()
                    .when(i > 1, |d| d.child(div().px(px(2.)).text_color(Palette::text_faint()).child("/")))
                    .child(
                        div()
                            .id(SharedString::from(format!("crumb-{i}")))
                            .px(px(4.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_color(if i == last { Palette::text() } else { Palette::text_muted() })
                            .hover(|s| s.bg(Palette::surface_hover()))
                            .on_click(cx.listener(move |this, _, _, cx| this.navigate(path.clone(), cx)))
                            .child(label),
                    )
            }))
    }

    fn render_row(&self, entry: &RemoteEntry, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected.as_deref() == Some(entry.path.as_str());
        let open = entry.clone();
        let menu_entry = entry.clone();
        let path = entry.path.clone();
        let detail = if entry.is_dir {
            String::new()
        } else {
            format_bytes(entry.size)
        };
        div()
            .id(SharedString::from(format!("entry-{}", entry.path)))
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(9.))
            .rounded(px(5.))
            .cursor_pointer()
            .map(|d| {
                if selected {
                    d.bg(Palette::surface_hover())
                } else {
                    d.hover(|s| s.bg(Palette::surface()))
                }
            })
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                this.selected = Some(path.clone());
                if event.click_count() >= 2 {
                    this.open(&open, cx);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.selected = Some(menu_entry.path.clone());
                    this.menu = Some(EntryMenu {
                        entry: menu_entry.clone(),
                        position: event.position,
                        confirm_delete: false,
                    });
                    cx.notify();
                }),
            )
            .child(
                icon(if entry.is_dir { Icon::Folder } else { Icon::File })
                    .size(px(15.))
                    .text_color(if entry.is_dir { Palette::accent() } else { Palette::text_faint() }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(if entry.name.starts_with('.') { Palette::text_muted() } else { Palette::text() })
                    .child(if entry.is_link {
                        format!("{} →", entry.name)
                    } else {
                        entry.name.clone()
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(Palette::text_faint())
                    .child(detail),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(70.))
                    .text_right()
                    .text_size(px(11.5))
                    .text_color(Palette::text_faint())
                    .child(
                        entry
                            .modified
                            .map(|m| super::keychain::format_date(u64::from(m)))
                            .unwrap_or_default(),
                    ),
            )
    }

    fn render_menu(&self, menu: &EntryMenu, cx: &mut Context<Self>) -> impl IntoElement {
        let entry = menu.entry.clone();
        let item = |id: &'static str, glyph: Icon, label: &'static str, danger: bool| {
            let (fg, hover_bg) = if danger {
                (Palette::danger(), Palette::danger_soft())
            } else {
                (Palette::text(), Palette::surface_hover())
            };
            div()
                .id(id)
                .h(px(30.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(5.))
                .text_size(px(13.))
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .child(icon(glyph).size(px(15.)).text_color(if danger { Palette::danger() } else { Palette::text_muted() }))
                .child(label)
        };
        let (e1, e2, e3, e4, e5) = (entry.clone(), entry.clone(), entry.clone(), entry.clone(), entry.clone());
        let panel = div()
            .id("entry-menu")
            .occlude()
            .w(px(190.))
            .p(px(4.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(Palette::surface())
            .border_1()
            .border_color(Palette::border_strong())
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }))
            .when(entry.is_dir, |d| {
                d.child(item("m-open", Icon::Folder, "Open", false).on_click(cx.listener(move |this, _, _, cx| {
                    this.navigate(e1.path.clone(), cx);
                })))
            })
            .child(item("m-download", Icon::Download, "Download", false).on_click(cx.listener(move |this, _, _, cx| {
                this.download(e2.clone(), cx);
            })))
            .child(item("m-rename", Icon::Pencil, "Rename", false).on_click(cx.listener(move |this, _, window, cx| {
                this.start_naming(Naming::Rename(e3.clone()), window, cx);
            })))
            .child(item("m-copy", Icon::Copy, "Copy path", false).on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(e4.path.clone()));
                this.menu = None;
                cx.notify();
            })))
            .child(div().my(px(4.)).h(px(1.)).bg(Palette::border()))
            .child(
                item(
                    "m-delete",
                    Icon::Trash,
                    if menu.confirm_delete { "Click again to delete" } else { "Delete" },
                    true,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    match this.menu.as_mut() {
                        Some(menu) if !menu.confirm_delete => {
                            menu.confirm_delete = true;
                            cx.notify();
                        }
                        _ => this.delete(e5.clone(), cx),
                    }
                })),
            );
        deferred(anchored().position(menu.position).snap_to_window_with_margin(px(8.)).child(panel))
            .with_priority(1)
    }

    fn render_transfers(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if self.transfers.is_empty() {
            return None;
        }
        let finished = self
            .transfers
            .iter()
            .any(|t| !matches!(t.state, TransferState::Running));
        Some(
            div()
                .flex_none()
                .max_h(px(200.))
                .border_t_1()
                .border_color(Palette::border())
                .p(px(10.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(Palette::text_faint())
                                .child("TRANSFERS"),
                        )
                        .when(finished, |d| {
                            d.child(
                                button("clear-transfers", "Clear", Tone::Ghost)
                                    .h(px(22.))
                                    .px(px(8.))
                                    .text_size(px(12.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.transfers
                                            .retain(|t| matches!(t.state, TransferState::Running));
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .children(self.transfers.iter().rev().map(|t| {
                    let i = t.id;
                    let fraction = t.progress.fraction();
                    let done = t.progress.done.load(Ordering::Relaxed);
                    let total = t.progress.total.load(Ordering::Relaxed);
                    let (status, color) = match &t.state {
                        TransferState::Running => (
                            format!("{} of {}", format_bytes(done), format_bytes(total)),
                            Palette::text_faint(),
                        ),
                        TransferState::Done(text) => (text.clone(), Palette::accent()),
                        TransferState::Failed(text) => (text.clone(), Palette::danger()),
                    };
                    let running = matches!(t.state, TransferState::Running);
                    let progress = t.progress.clone();
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(icon(if t.upload { Icon::Upload } else { Icon::Download }).size(px(13.)))
                                .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(t.name.clone()))
                                .when(running, |d| {
                                    d.child(
                                        icon_button(SharedString::from(format!("cancel-{i}")), Icon::X)
                                            .size(px(20.))
                                            .on_click(move |_, _, _| {
                                                progress.cancelled.store(true, Ordering::Relaxed);
                                            }),
                                    )
                                }),
                        )
                        .when(running, |d| {
                            d.child(
                                div()
                                    .h(px(3.))
                                    .w_full()
                                    .rounded_full()
                                    .bg(Palette::border())
                                    .child(div().h_full().rounded_full().bg(Palette::accent()).w(relative(fraction))),
                            )
                        })
                        .child(div().text_size(px(11.5)).text_color(color).truncate().child(status))
                }))
        )
    }
}

impl Render for FilesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = matches!(self.link, Link::Ready(_));
        let header = div()
            .h(px(44.))
            .px(px(12.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .border_b_1()
            .border_color(Palette::border())
            .child(icon(Icon::Folder).size(px(15.)).text_color(Palette::accent()))
            .child(
                div()
                    .pl(px(6.))
                    .flex_1()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Files"),
            )
            .when(ready, |d| {
                d.child(
                    icon_button("files-upload", Icon::Upload)
                        .on_click(cx.listener(|this, _, window, cx| this.pick_upload(window, cx))),
                )
                .child(
                    icon_button("files-mkdir", Icon::FolderPlus).on_click(cx.listener(|this, _, window, cx| {
                        this.start_naming(Naming::NewFolder, window, cx)
                    })),
                )
                .child(
                    icon_button("files-refresh", Icon::Refresh)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
            })
            .child(icon_button("files-close", Icon::X).on_click(cx.listener(|_, _, _, cx| cx.emit(FilesEvent::Close))));

        let body = match &self.link {
            Link::Waiting => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(Palette::text_muted())
                .child("Opening SFTP…")
                .into_any_element(),
            Link::Disconnected => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(Palette::text_muted())
                .child("Not connected")
                .into_any_element(),
            Link::Failed(err) => div()
                .flex_1()
                .p(px(16.))
                .child(error_text(err.clone()))
                .into_any_element(),
            Link::Ready(_) => {
                let path_bar = div()
                    .h(px(36.))
                    .px(px(8.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .border_b_1()
                    .border_color(Palette::border())
                    .child(
                        icon_button("files-up", Icon::ArrowUp)
                            .size(px(24.))
                            .on_click(cx.listener(|this, _, _, cx| this.go_up(cx))),
                    )
                    .when_some(self.home.clone(), |d, home| {
                        d.child(
                            icon_button("files-home", Icon::Home)
                                .size(px(24.))
                                .on_click(cx.listener(move |this, _, _, cx| this.navigate(home.clone(), cx))),
                        )
                    })
                    .child(self.render_breadcrumbs(cx));
                let naming = self.naming.as_ref().map(|n| {
                    let label = match n {
                        Naming::NewFolder => "New folder",
                        Naming::Rename(_) => "Rename",
                    };
                    div()
                        .px(px(10.))
                        .py(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .border_b_1()
                        .border_color(Palette::border())
                        .child(div().text_size(px(12.)).text_color(Palette::text_muted()).child(label))
                        .child(div().flex_1().child(self.name_input.clone()))
                        .child(
                            button("naming-ok", "Save", Tone::Primary)
                                .h(px(30.))
                                .px(px(10.))
                                .on_click(cx.listener(|this, _, _, cx| this.finish_naming(cx))),
                        )
                        .child(icon_button("naming-cancel", Icon::X).on_click(cx.listener(|this, _, _, cx| {
                            this.naming = None;
                            cx.notify();
                        })))
                });
                let rows: Vec<_> = self.entries.iter().map(|e| self.render_row(e, cx).into_any_element()).collect();
                let empty = rows.is_empty() && !self.loading;
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(path_bar)
                    .children(naming)
                    .when_some(self.error.clone(), |d, e| d.child(div().px(px(12.)).py(px(8.)).child(error_text(e))))
                    .child(
                        div()
                            .id("files-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p(px(4.))
                            .when(self.loading && rows.is_empty(), |d| {
                                d.child(div().p(px(12.)).text_size(px(12.5)).text_color(Palette::text_faint()).child("Loading…"))
                            })
                            .when(empty, |d| {
                                d.child(div().p(px(12.)).text_size(px(12.5)).text_color(Palette::text_faint()).child("This folder is empty"))
                            })
                            .children(rows),
                    )
                    .child(
                        div()
                            .flex_none()
                            .py(px(6.))
                            .text_center()
                            .text_size(px(11.5))
                            .text_color(Palette::text_faint())
                            .child("Drop files here to upload · double-click to open or download"),
                    )
                    .into_any_element()
            }
        };

        div()
            .id("files-panel")
            .track_focus(&self.focus)
            .w(px(380.))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(Palette::sidebar())
            .border_l_1()
            .border_color(Palette::border())
            .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(Palette::surface_hover()))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.upload(paths.paths().to_vec(), cx);
            }))
            .child(header)
            .child(body)
            .children(self.render_transfers(cx))
            .when_some(self.menu.as_ref().map(|m| self.render_menu(m, cx)), |d, m| d.child(m))
    }
}
