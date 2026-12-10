//! Colours and type. Two palettes, Graphite (dark) and Paper (light), switched at runtime.

use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use gpui::{Hsla, Rgba, WindowAppearance, rgb};

pub const UI_FONT: &str = "Inter";
pub const MONO_FONT: &str = "JetBrains Mono";

pub fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn alpha(hex: u32, a: f32) -> Hsla {
    let mut c = color(hex);
    c.a = a;
    c
}

static LIGHT: AtomicBool = AtomicBool::new(false);

pub fn is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// Picks the dark or the light value.
fn pick(dark: u32, light: u32) -> Hsla {
    color(if is_light() { light } else { dark })
}

/// What the user chose under Appearance. Kept outside the vault so the lock screen
/// can use it too; it is the only thing stored there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Appearance {
    System,
    Light,
    Dark,
}

static APPEARANCE: AtomicU8 = AtomicU8::new(0);

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "Match system",
            Appearance::Light => "Paper (light)",
            Appearance::Dark => "Graphite (dark)",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        }
    }

    pub fn current() -> Self {
        match APPEARANCE.load(Ordering::Relaxed) {
            1 => Appearance::Light,
            2 => Appearance::Dark,
            _ => Appearance::System,
        }
    }

    fn store(self) {
        APPEARANCE.store(
            match self {
                Appearance::System => 0,
                Appearance::Light => 1,
                Appearance::Dark => 2,
            },
            Ordering::Relaxed,
        );
    }
}

fn prefs_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "tern").map(|d| d.config_dir().join("appearance"))
}

/// Reads the saved choice. Call once at start-up.
pub fn load_appearance() {
    let saved = prefs_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| {
            Appearance::ALL
                .into_iter()
                .find(|a| a.key() == s.trim())
        })
        .unwrap_or(Appearance::System);
    saved.store();
}

/// Remembers the choice. Returns whether it was saved.
pub fn set_appearance(choice: Appearance) -> bool {
    choice.store();
    let Some(path) = prefs_path() else { return false };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(path, choice.key()).is_ok()
}

/// Applies the choice, given what the desktop prefers. Returns true if the palette changed.
pub fn apply(system: WindowAppearance) -> bool {
    let light = match Appearance::current() {
        Appearance::Light => true,
        Appearance::Dark => false,
        Appearance::System => matches!(
            system,
            WindowAppearance::Light | WindowAppearance::VibrantLight
        ),
    };
    LIGHT.swap(light, Ordering::Relaxed) != light
}

pub struct Palette;

impl Palette {
    /// The window and the main content area.
    pub fn app() -> Hsla {
        pick(0x1b1b1d, 0xffffff)
    }
    pub fn sidebar() -> Hsla {
        pick(0x252527, 0xf5f5f7)
    }
    /// Cards, menus and toasts.
    pub fn surface() -> Hsla {
        pick(0x252527, 0xffffff)
    }
    /// Menus and popovers, a step above cards.
    pub fn popover() -> Hsla {
        pick(0x2c2c2f, 0xffffff)
    }
    /// Translucent fill for hovered rows and buttons.
    pub fn surface_hover() -> Hsla {
        if is_light() {
            alpha(0x000000, 0.045)
        } else {
            alpha(0xffffff, 0.055)
        }
    }
    /// The chosen item in a list, such as the open page in the sidebar.
    pub fn selected() -> Hsla {
        if is_light() {
            alpha(0x000000, 0.07)
        } else {
            alpha(0xffffff, 0.09)
        }
    }
    /// Text fields and secondary buttons.
    pub fn field() -> Hsla {
        pick(0x2c2c2f, 0xffffff)
    }
    /// Filled controls: search boxes, segmented control tracks and chips.
    pub fn control() -> Hsla {
        pick(0x333336, 0xededf0)
    }
    /// The chosen segment of a segmented control.
    pub fn thumb() -> Hsla {
        pick(0x5c5c62, 0xffffff)
    }
    pub fn border() -> Hsla {
        if is_light() {
            alpha(0x000000, 0.09)
        } else {
            alpha(0xffffff, 0.10)
        }
    }
    pub fn border_strong() -> Hsla {
        if is_light() {
            alpha(0x000000, 0.16)
        } else {
            alpha(0xffffff, 0.17)
        }
    }
    pub fn text() -> Hsla {
        pick(0xf2f2f4, 0x1d1d1f)
    }
    /// Text on chips and secondary labels that still need to be read easily.
    pub fn text_secondary() -> Hsla {
        pick(0xd6d6db, 0x45454b)
    }
    pub fn text_muted() -> Hsla {
        pick(0xa4a4ab, 0x5f5f66)
    }
    pub fn text_faint() -> Hsla {
        pick(0x707077, 0x8e8e94)
    }
    /// Accent for text and icons.
    pub fn accent() -> Hsla {
        pick(0x5aa5ff, 0x0b63ce)
    }
    /// Accent for filled buttons, switches and selections.
    pub fn accent_fill() -> Hsla {
        color(0x0b63ce)
    }
    pub fn accent_hover() -> Hsla {
        pick(0x1a72dd, 0x0a57b5)
    }
    /// Text on an accent fill.
    pub fn accent_text() -> Hsla {
        color(0xffffff)
    }
    pub fn accent_soft() -> Hsla {
        if is_light() {
            color(0xe8f1fd)
        } else {
            alpha(0x5aa5ff, 0.16)
        }
    }
    /// A selected table row.
    pub fn row_selected() -> Hsla {
        if is_light() {
            color(0xe8f1fd)
        } else {
            alpha(0x5aa5ff, 0.13)
        }
    }
    pub fn success() -> Hsla {
        pick(0x4cc47b, 0x1b7f45)
    }
    pub fn warning() -> Hsla {
        pick(0xe2b95c, 0x8a5a00)
    }
    pub fn danger() -> Hsla {
        pick(0xff7b72, 0xb3261e)
    }
    pub fn danger_soft() -> Hsla {
        let mut c = Self::danger();
        c.a = 0.12;
        c
    }
    /// The outline of an idle status dot.
    pub fn dot_off() -> Hsla {
        pick(0x4a4a4f, 0xd2d2d7)
    }
    /// The dimmed layer behind a dialog.
    pub fn overlay() -> Hsla {
        alpha(0x000000, if is_light() { 0.22 } else { 0.5 })
    }
    pub fn selection() -> Hsla {
        alpha(0x5aa5ff, if is_light() { 0.28 } else { 0.32 })
    }
    /// The square behind the logo: text coloured, so it inverts with the theme.
    pub fn logo() -> Hsla {
        pick(0xf2f2f4, 0x1d1d1f)
    }
}

pub struct TermColors {
    pub foreground: Rgba,
    pub background: Rgba,
    pub cursor: Rgba,
    pub ansi: [Rgba; 16],
}

static TERM_DARK: LazyLock<TermColors> = LazyLock::new(|| TermColors {
    foreground: rgb(0xe6e6ea),
    background: rgb(0x1b1b1d),
    cursor: rgb(0xf2f2f4),
    ansi: [
        rgb(0x2c2c2f),
        rgb(0xff7b72),
        rgb(0x4cc47b),
        rgb(0xe2b95c),
        rgb(0x5aa5ff),
        rgb(0xc792ea),
        rgb(0x4fc1c9),
        rgb(0xd6d6db),
        rgb(0x6e6e75),
        rgb(0xff968f),
        rgb(0x6fd696),
        rgb(0xedcb7c),
        rgb(0x82bbff),
        rgb(0xd7aef0),
        rgb(0x75d3d9),
        rgb(0xf2f2f4),
    ],
});

static TERM_LIGHT: LazyLock<TermColors> = LazyLock::new(|| TermColors {
    foreground: rgb(0x1d1d1f),
    background: rgb(0xffffff),
    cursor: rgb(0x1d1d1f),
    ansi: [
        rgb(0x1d1d1f),
        rgb(0xb3261e),
        rgb(0x1b7f45),
        rgb(0x8a5a00),
        rgb(0x0b63ce),
        rgb(0x8a3fb8),
        rgb(0x0f7c86),
        rgb(0x5f5f66),
        rgb(0x8e8e94),
        rgb(0xd0372e),
        rgb(0x239856),
        rgb(0xa66d00),
        rgb(0x2b7fe0),
        rgb(0xa255d1),
        rgb(0x16949f),
        rgb(0x45454b),
    ],
});

/// The terminal colours for the current theme.
pub fn term_colors() -> &'static TermColors {
    if is_light() { &TERM_LIGHT } else { &TERM_DARK }
}
