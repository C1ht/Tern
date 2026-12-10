mod assets;
mod keys;
mod forward;
mod known_hosts;
mod os;
mod sftp;
mod ssh;
#[cfg(test)]
mod testserver;
mod terminal;
mod theme;
mod ui;
mod vault;

use std::borrow::Cow;

use gpui::{
    App, AppContext, Application, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions,
    px, size,
};

use crate::terminal::view as term;
use crate::ui::{editor, files, hosts, input, quick, session, workspace};

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-w", workspace::CloseTab, Some("Workspace")),
        KeyBinding::new("ctrl-tab", workspace::NextTab, Some("Workspace")),
        KeyBinding::new("ctrl-shift-tab", workspace::PrevTab, Some("Workspace")),
        KeyBinding::new("ctrl-pagedown", workspace::NextTab, Some("Workspace")),
        KeyBinding::new("ctrl-pageup", workspace::PrevTab, Some("Workspace")),
        KeyBinding::new("ctrl-shift-h", workspace::ShowHosts, Some("Workspace")),
        KeyBinding::new("ctrl-shift-e", workspace::ToggleFiles, Some("Workspace")),
        KeyBinding::new("ctrl-shift-l", workspace::Lock, Some("Workspace")),
        KeyBinding::new("ctrl-k", workspace::OpenQuickConnect, Some("Workspace")),
        KeyBinding::new("ctrl-shift-k", workspace::OpenQuickConnect, Some("Workspace")),
        // Ctrl K means "delete to the end of the line" in a shell, so keep it there.
        KeyBinding::new("ctrl-k", gpui::NoAction, Some("Terminal")),
        KeyBinding::new("ctrl-shift-q", workspace::Quit, Some("Workspace")),
        KeyBinding::new("ctrl-shift-c", term::Copy, Some("Terminal")),
        KeyBinding::new("ctrl-shift-v", term::Paste, Some("Terminal")),
        KeyBinding::new("shift-insert", term::Paste, Some("Terminal")),
        KeyBinding::new("shift-pageup", term::ScrollPageUp, Some("Terminal")),
        KeyBinding::new("shift-pagedown", term::ScrollPageDown, Some("Terminal")),
        KeyBinding::new("backspace", input::Backspace, Some("TextInput")),
        KeyBinding::new("ctrl-backspace", input::DeleteWordLeft, Some("TextInput")),
        KeyBinding::new("delete", input::Delete, Some("TextInput")),
        KeyBinding::new("left", input::Left, Some("TextInput")),
        KeyBinding::new("right", input::Right, Some("TextInput")),
        KeyBinding::new("ctrl-left", input::WordLeft, Some("TextInput")),
        KeyBinding::new("ctrl-right", input::WordRight, Some("TextInput")),
        KeyBinding::new("shift-left", input::SelectLeft, Some("TextInput")),
        KeyBinding::new("shift-right", input::SelectRight, Some("TextInput")),
        KeyBinding::new("ctrl-a", input::SelectAll, Some("TextInput")),
        KeyBinding::new("home", input::Home, Some("TextInput")),
        KeyBinding::new("end", input::End, Some("TextInput")),
        KeyBinding::new("ctrl-v", input::Paste, Some("TextInput")),
        KeyBinding::new("ctrl-c", input::Copy, Some("TextInput")),
        KeyBinding::new("ctrl-x", input::Cut, Some("TextInput")),
        KeyBinding::new("enter", input::Submit, Some("TextInput")),
    ]);
    hosts::bind_keys(cx);
    files::bind_keys(cx);
    quick::bind_keys(cx);
    session::bind_keys(cx);
    editor::bind_keys(cx);
}

/// Keeps decrypted credentials out of core dumps and away from same-user debuggers.
fn harden_process() {
    // SAFETY: prctl with PR_SET_DUMPABLE takes plain integer arguments and has no
    // memory-safety requirements.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
}

fn main() {
    harden_process();
    theme::load_appearance();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let vault_path = match vault::Vault::default_path() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("tern: {err:#}");
            std::process::exit(1);
        }
    };

    Application::new()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            let fonts = assets::FONTS.iter().map(|f| Cow::Borrowed(*f)).collect();
            if let Err(err) = cx.text_system().add_fonts(fonts) {
                log::error!("Could not load bundled fonts: {err:#}");
            }
            bind_keys(cx);

            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Tern".into()),
                    ..Default::default()
                }),
                app_id: Some("tern".into()),
                window_min_size: Some(size(px(720.), px(460.))),
                ..Default::default()
            };
            let opened = cx.open_window(options, |window, cx| {
                cx.new(|cx| workspace::Workspace::new(vault_path.clone(), window, cx))
            });
            if let Err(err) = opened {
                eprintln!("tern: could not open a window: {err:#}");
                cx.quit();
                return;
            }
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
}
