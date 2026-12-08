use gpui::{Hsla, Rgba, rgb};

pub const UI_FONT: &str = "Inter";
pub const MONO_FONT: &str = "JetBrains Mono";

pub fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

pub struct Palette;

impl Palette {
    pub fn app() -> Hsla {
        color(0x121314)
    }
    pub fn sidebar() -> Hsla {
        color(0x17181a)
    }
    pub fn surface() -> Hsla {
        color(0x1c1d20)
    }
    pub fn surface_hover() -> Hsla {
        color(0x232428)
    }
    pub fn field() -> Hsla {
        color(0x141517)
    }
    pub fn border() -> Hsla {
        color(0x2a2b2f)
    }
    pub fn border_strong() -> Hsla {
        color(0x3a3b40)
    }
    pub fn text() -> Hsla {
        color(0xe7e7e4)
    }
    pub fn text_muted() -> Hsla {
        color(0x9c9c98)
    }
    pub fn text_faint() -> Hsla {
        color(0x67676a)
    }
    pub fn accent() -> Hsla {
        color(0x5fb88f)
    }
    pub fn accent_hover() -> Hsla {
        color(0x71c79f)
    }
    pub fn accent_text() -> Hsla {
        color(0x0c1a13)
    }
    pub fn danger() -> Hsla {
        color(0xe0625a)
    }
    pub fn danger_soft() -> Hsla {
        let mut c = Self::danger();
        c.a = 0.12;
        c
    }
    pub fn warning() -> Hsla {
        color(0xd9a74a)
    }
    pub fn selection() -> Hsla {
        let mut c = Self::accent();
        c.a = 0.28;
        c
    }
}

/// Swatches used to tint host avatars. Picked from the label so a host keeps its colour.
const AVATAR: [u32; 8] = [
    0x5fb88f, 0x6d9fd6, 0xc98a5b, 0xb37fc4, 0xd0b45a, 0x5aaab8, 0xd27373, 0x8f9a6a,
];

pub fn avatar_color(seed: &str) -> Hsla {
    let hash = seed
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    color(AVATAR[(hash as usize) % AVATAR.len()])
}

pub struct TermColors {
    pub foreground: Rgba,
    pub background: Rgba,
    pub cursor: Rgba,
    pub ansi: [Rgba; 16],
}

pub fn term_colors() -> TermColors {
    let c = |hex: u32| rgb(hex);
    TermColors {
        foreground: c(0xdcdcd6),
        background: c(0x121314),
        cursor: c(0xe7e7e4),
        ansi: [
            c(0x1e1f22),
            c(0xe0625a),
            c(0x7cc48f),
            c(0xd9b45f),
            c(0x6d9fd6),
            c(0xb889c9),
            c(0x5fb3b8),
            c(0xc8c8c2),
            c(0x5a5b60),
            c(0xef7c74),
            c(0x95d6a6),
            c(0xe6c77c),
            c(0x8bb5e3),
            c(0xcca3da),
            c(0x7cc7cb),
            c(0xf2f2ee),
        ],
    }
}
