use std::borrow::Cow;

use anyhow::Result;
use gpui::{AssetSource, SharedString};

macro_rules! embed {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../assets/", $name)) as &[u8])),*]
    };
}

static FILES: &[(&str, &[u8])] = embed![
    "icons/alert.svg",
    "icons/arrow-up.svg",
    "icons/check.svg",
    "icons/chevron-down.svg",
    "icons/file.svg",
    "icons/folder.svg",
    "icons/folder-plus.svg",
    "icons/key.svg",
    "icons/sparkle.svg",
    "icons/upload.svg",
    "icons/user.svg",
    "icons/copy.svg",
    "icons/lock.svg",
    "icons/pencil.svg",
    "icons/plus.svg",
    "icons/power.svg",
    "icons/refresh.svg",
    "icons/search.svg",
    "icons/server.svg",
    "icons/shield.svg",
    "icons/terminal.svg",
    "icons/x.svg",
    "icons/chevron-right.svg",
    "icons/grid.svg",
    "icons/list.svg",
    "icons/sliders.svg",
    "icons/loader.svg",
    "icons/pause.svg",
    "icons/play.svg",
    "icons/more.svg",
    "icons/monitor.svg",
    "icons/arrow-down.svg",
    "icons/maximize.svg",
    "icons/sidebar.svg",
    "icons/os/almalinux.svg",
    "icons/os/alpinelinux.svg",
    "icons/os/apple.svg",
    "icons/os/archlinux.svg",
    "icons/os/cachyos.svg",
    "icons/os/centos.svg",
    "icons/os/debian.svg",
    "icons/os/elementary.svg",
    "icons/os/endeavouros.svg",
    "icons/os/fedora.svg",
    "icons/os/freebsd.svg",
    "icons/os/garudalinux.svg",
    "icons/os/gentoo.svg",
    "icons/os/kalilinux.svg",
    "icons/os/linux.svg",
    "icons/os/linuxmint.svg",
    "icons/os/manjaro.svg",
    "icons/os/nixos.svg",
    "icons/os/openbsd.svg",
    "icons/os/opensuse.svg",
    "icons/os/popos.svg",
    "icons/os/proxmox.svg",
    "icons/os/raspberrypi.svg",
    "icons/os/redhat.svg",
    "icons/os/rockylinux.svg",
    "icons/os/ubuntu.svg",
    "icons/os/voidlinux.svg",
    "icons/os/windows.svg",
];

pub static FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-BoldItalic.ttf"),
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(FILES
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect())
    }
}

#[derive(Clone, Copy)]
pub enum Icon {
    ArrowUp,
    Check,
    ChevronDown,
    File,
    Folder,
    FolderPlus,
    Key,
    Sparkle,
    Upload,
    User,
    Alert,
    Copy,
    Lock,
    Pencil,
    Plus,
    Power,
    Refresh,
    Search,
    Server,
    Shield,
    Terminal,
    X,
    ChevronRight,
    Grid,
    List,
    Sliders,
    Loader,
    Pause,
    Play,
    More,
    Monitor,
    ArrowDown,
    Maximize,
    Sidebar,
}

impl Icon {
    pub fn path(self) -> &'static str {
        match self {
            Icon::ArrowUp => "icons/arrow-up.svg",
            Icon::Check => "icons/check.svg",
            Icon::ChevronDown => "icons/chevron-down.svg",
            Icon::File => "icons/file.svg",
            Icon::Folder => "icons/folder.svg",
            Icon::FolderPlus => "icons/folder-plus.svg",
            Icon::Key => "icons/key.svg",
            Icon::Sparkle => "icons/sparkle.svg",
            Icon::Upload => "icons/upload.svg",
            Icon::User => "icons/user.svg",
            Icon::Alert => "icons/alert.svg",
            Icon::Copy => "icons/copy.svg",
            Icon::Lock => "icons/lock.svg",
            Icon::Pencil => "icons/pencil.svg",
            Icon::Plus => "icons/plus.svg",
            Icon::Power => "icons/power.svg",
            Icon::Refresh => "icons/refresh.svg",
            Icon::Search => "icons/search.svg",
            Icon::Server => "icons/server.svg",
            Icon::Shield => "icons/shield.svg",
            Icon::Terminal => "icons/terminal.svg",
            Icon::X => "icons/x.svg",
            Icon::ChevronRight => "icons/chevron-right.svg",
            Icon::Grid => "icons/grid.svg",
            Icon::List => "icons/list.svg",
            Icon::Sliders => "icons/sliders.svg",
            Icon::Loader => "icons/loader.svg",
            Icon::Pause => "icons/pause.svg",
            Icon::Play => "icons/play.svg",
            Icon::More => "icons/more.svg",
            Icon::Monitor => "icons/monitor.svg",
            Icon::ArrowDown => "icons/arrow-down.svg",
            Icon::Maximize => "icons/maximize.svg",
            Icon::Sidebar => "icons/sidebar.svg",
        }
    }
}
