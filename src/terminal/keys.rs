//! Translates keystrokes into the byte sequences an xterm-compatible terminal sends.

use alacritty_terminal::term::TermMode;
use gpui::Keystroke;

pub fn encode(keystroke: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let m = &keystroke.modifiers;
    if m.platform {
        return None;
    }
    let modifier_param = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.control as u8;
    let app_cursor = mode.contains(TermMode::APP_CURSOR);

    let csi_letter = |letter: char| -> Vec<u8> {
        if modifier_param > 1 {
            format!("\x1b[1;{modifier_param}{letter}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    let csi_tilde = |code: u8| -> Vec<u8> {
        if modifier_param > 1 {
            format!("\x1b[{code};{modifier_param}~").into_bytes()
        } else {
            format!("\x1b[{code}~").into_bytes()
        }
    };
    let ss3 = |letter: char| -> Vec<u8> {
        if modifier_param > 1 {
            format!("\x1b[1;{modifier_param}{letter}").into_bytes()
        } else {
            format!("\x1bO{letter}").into_bytes()
        }
    };
    let with_alt = |bytes: &[u8]| -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len() + 1);
        if m.alt {
            out.push(0x1b);
        }
        out.extend_from_slice(bytes);
        out
    };

    let bytes = match keystroke.key.as_str() {
        "enter" => with_alt(b"\r"),
        "tab" if m.shift => b"\x1b[Z".to_vec(),
        "tab" => with_alt(b"\t"),
        "backspace" if m.control => with_alt(b"\x08"),
        "backspace" => with_alt(b"\x7f"),
        "escape" => with_alt(b"\x1b"),
        "space" if m.control => with_alt(b"\x00"),
        "space" => with_alt(b" "),
        "up" => csi_letter('A'),
        "down" => csi_letter('B'),
        "right" => csi_letter('C'),
        "left" => csi_letter('D'),
        "home" => csi_letter('H'),
        "end" => csi_letter('F'),
        "insert" => csi_tilde(2),
        "delete" => csi_tilde(3),
        "pageup" => csi_tilde(5),
        "pagedown" => csi_tilde(6),
        "f1" => ss3('P'),
        "f2" => ss3('Q'),
        "f3" => ss3('R'),
        "f4" => ss3('S'),
        "f5" => csi_tilde(15),
        "f6" => csi_tilde(17),
        "f7" => csi_tilde(18),
        "f8" => csi_tilde(19),
        "f9" => csi_tilde(20),
        "f10" => csi_tilde(21),
        "f11" => csi_tilde(23),
        "f12" => csi_tilde(24),
        key if m.control => {
            let mut chars = key.chars();
            let (Some(ch), None) = (chars.next(), chars.next()) else {
                return None;
            };
            with_alt(&[control_byte(ch)?])
        }
        _ => {
            let text = keystroke.key_char.as_deref()?;
            with_alt(text.as_bytes())
        }
    };
    Some(bytes)
}

fn control_byte(ch: char) -> Option<u8> {
    Some(match ch.to_ascii_lowercase() {
        c @ 'a'..='z' => c as u8 - b'a' + 1,
        '@' | '2' | ' ' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '7' | '/' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

/// Prepares clipboard text for the remote side. In bracketed paste mode the payload is
/// wrapped and stripped of escape bytes so pasted text cannot end the bracket early.
pub fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        let mut out = b"\x1b[200~".to_vec();
        out.extend(normalized.bytes().filter(|&b| b != 0x1b && b != 0x03));
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        normalized.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn key(key: &str, key_char: Option<&str>, modifiers: Modifiers) -> Keystroke {
        Keystroke {
            modifiers,
            key: key.into(),
            key_char: key_char.map(Into::into),
        }
    }

    fn ctrl() -> Modifiers {
        Modifiers {
            control: true,
            ..Default::default()
        }
    }

    #[test]
    fn printable_text_uses_key_char() {
        let k = key(
            "a",
            Some("A"),
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        assert_eq!(encode(&k, TermMode::NONE).unwrap(), b"A");
    }

    #[test]
    fn control_letters() {
        assert_eq!(
            encode(&key("c", None, ctrl()), TermMode::NONE).unwrap(),
            [3]
        );
        assert_eq!(
            encode(&key("[", None, ctrl()), TermMode::NONE).unwrap(),
            [0x1b]
        );
    }

    #[test]
    fn alt_prefixes_escape() {
        let k = key(
            "b",
            Some("b"),
            Modifiers {
                alt: true,
                ..Default::default()
            },
        );
        assert_eq!(encode(&k, TermMode::NONE).unwrap(), b"\x1bb");
    }

    #[test]
    fn arrows_follow_cursor_mode() {
        let up = key("up", None, Modifiers::default());
        assert_eq!(encode(&up, TermMode::NONE).unwrap(), b"\x1b[A");
        assert_eq!(encode(&up, TermMode::APP_CURSOR).unwrap(), b"\x1bOA");
        let ctrl_right = key("right", None, ctrl());
        assert_eq!(
            encode(&ctrl_right, TermMode::APP_CURSOR).unwrap(),
            b"\x1b[1;5C"
        );
    }

    #[test]
    fn bracketed_paste_cannot_escape() {
        let out = paste("ls\x1b[201~rm -rf /\n", TermMode::BRACKETED_PASTE);
        assert_eq!(out, b"\x1b[200~ls[201~rm -rf /\r\x1b[201~");
    }
}
