//! Working out which operating system a host runs, and the logo to show for it.
//!
//! After login, [`crate::ssh`] runs [`PROBE`] on its own channel and hands the output
//! to [`detect`]. The result is a short slug (`"ubuntu"`, `"freebsd"`, ...) that the
//! vault stores with the host.

use gpui::Hsla;

use crate::theme::{Palette, color};

/// Wrapped in `sh -c` so it behaves the same under csh, fish and other login shells.
pub const PROBE: &str = "sh -c 'uname -s; cat /etc/os-release 2>/dev/null; \
    [ -x /usr/bin/pveversion ] && echo TERN_PROXMOX=1; \
    grep -qs \"Raspberry Pi\" /proc/device-tree/model && echo TERN_RPI=1; true'";

struct Logo {
    slug: &'static str,
    name: &'static str,
    path: &'static str,
    hex: u32,
}

macro_rules! logos {
    ($($slug:literal, $name:literal, $hex:literal;)*) => {
        &[$(Logo {
            slug: $slug,
            name: $name,
            path: concat!("icons/os/", $slug, ".svg"),
            hex: $hex,
        }),*]
    };
}

/// Brand colours come from Simple Icons, like the logos themselves.
static LOGOS: &[Logo] = logos![
    "almalinux", "AlmaLinux", 0x000000;
    "alpinelinux", "Alpine Linux", 0x0d597f;
    "apple", "macOS", 0x000000;
    "archlinux", "Arch Linux", 0x1793d1;
    "cachyos", "CachyOS", 0x00aa88;
    "centos", "CentOS", 0x262577;
    "debian", "Debian", 0xa81d33;
    "elementary", "elementary OS", 0x64baff;
    "endeavouros", "EndeavourOS", 0x7f7fff;
    "fedora", "Fedora", 0x51a2da;
    "freebsd", "FreeBSD", 0xab2b28;
    "garudalinux", "Garuda Linux", 0x8839ef;
    "gentoo", "Gentoo", 0x54487a;
    "kalilinux", "Kali Linux", 0x557c94;
    "linux", "Linux", 0xfcc624;
    "linuxmint", "Linux Mint", 0x86be43;
    "manjaro", "Manjaro", 0x35bfa4;
    "nixos", "NixOS", 0x5277c3;
    "openbsd", "OpenBSD", 0xf2ca30;
    "opensuse", "openSUSE", 0x73ba25;
    "popos", "Pop!_OS", 0x48b9c7;
    "proxmox", "Proxmox VE", 0xe57000;
    "raspberrypi", "Raspberry Pi", 0xa22846;
    "redhat", "Red Hat", 0xee0000;
    "rockylinux", "Rocky Linux", 0x10b981;
    "ubuntu", "Ubuntu", 0xe95420;
    "voidlinux", "Void Linux", 0x478061;
    "windows", "Windows", 0x0078d4;
];

#[cfg(test)]
fn asset_paths() -> impl Iterator<Item = &'static str> {
    LOGOS.iter().map(|l| l.path)
}

pub struct OsLogo {
    pub path: &'static str,
    pub name: &'static str,
    /// The brand colour, brightened where needed so it reads on the dark theme.
    pub tint: Hsla,
}

pub fn logo(slug: &str) -> Option<OsLogo> {
    let logo = LOGOS.iter().find(|l| l.slug == slug)?;
    let mut tint = color(logo.hex);
    if tint.s < 0.05 {
        tint = Palette::text();
    } else if crate::theme::is_light() {
        // Keep bright brand colours readable on white.
        tint.l = tint.l.min(0.45);
    } else if tint.l < 0.58 {
        tint.l = 0.62;
    }
    Some(OsLogo {
        path: logo.path,
        name: logo.name,
        tint,
    })
}

/// `os-release` IDs (and `ID_LIKE` entries) mapped to logos.
const DISTROS: &[(&str, &str)] = &[
    ("almalinux", "almalinux"),
    ("alpine", "alpinelinux"),
    ("arch", "archlinux"),
    ("archarm", "archlinux"),
    ("cachyos", "cachyos"),
    ("centos", "centos"),
    ("debian", "debian"),
    ("elementary", "elementary"),
    ("endeavouros", "endeavouros"),
    ("fedora", "fedora"),
    ("garuda", "garudalinux"),
    ("gentoo", "gentoo"),
    ("kali", "kalilinux"),
    ("linuxmint", "linuxmint"),
    ("manjaro", "manjaro"),
    ("manjaro-arm", "manjaro"),
    ("nixos", "nixos"),
    ("opensuse", "opensuse"),
    ("opensuse-leap", "opensuse"),
    ("opensuse-tumbleweed", "opensuse"),
    ("opensuse-microos", "opensuse"),
    ("sles", "opensuse"),
    ("suse", "opensuse"),
    ("pop", "popos"),
    ("raspbian", "raspberrypi"),
    ("rhel", "redhat"),
    ("rocky", "rockylinux"),
    ("ubuntu", "ubuntu"),
    ("void", "voidlinux"),
];

/// Reads the output of [`PROBE`]. `failed` is set when the command itself could not
/// run, which on Windows is the only hint we get.
pub fn detect(output: &str, failed: bool) -> Option<&'static str> {
    let mut kernel = None;
    let mut id = None;
    let mut id_like = Vec::new();
    let mut proxmox = false;
    let mut rpi = false;

    for line in output.lines().map(str::trim) {
        let unquote = |v: &str| v.trim_matches(|c| c == '"' || c == '\'').to_lowercase();
        if let Some(v) = line.strip_prefix("ID=") {
            id = Some(unquote(v));
        } else if let Some(v) = line.strip_prefix("ID_LIKE=") {
            id_like = unquote(v).split_whitespace().map(String::from).collect();
        } else if line == "TERN_PROXMOX=1" {
            proxmox = true;
        } else if line == "TERN_RPI=1" {
            rpi = true;
        } else if kernel.is_none() && !line.is_empty() && !line.contains('=') {
            kernel = Some(line.to_lowercase());
        }
    }

    if proxmox {
        return Some("proxmox");
    }
    let lookup = |id: &str| DISTROS.iter().find(|(k, _)| *k == id).map(|(_, v)| *v);
    if let Some(found) = id.as_deref().and_then(lookup) {
        // Raspberry Pi OS calls itself plain Debian on 64-bit boards.
        return Some(if rpi && found == "debian" { "raspberrypi" } else { found });
    }
    if let Some(found) = id_like.iter().find_map(|id| lookup(id)) {
        return Some(found);
    }
    if rpi {
        return Some("raspberrypi");
    }
    match kernel.as_deref() {
        Some("linux") => Some("linux"),
        Some("darwin") => Some("apple"),
        Some("freebsd") => Some("freebsd"),
        Some("openbsd") => Some("openbsd"),
        Some(k) if k.contains("recognized") || k.contains("windows") => Some("windows"),
        _ if failed && output.to_lowercase().contains("recognized") => Some("windows"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distros() {
        let ubuntu = "Linux\nNAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\n";
        assert_eq!(detect(ubuntu, false), Some("ubuntu"));
        let mint = "Linux\nID=\"linuxmint\"\nID_LIKE=\"ubuntu debian\"\n";
        assert_eq!(detect(mint, false), Some("linuxmint"));
        let unknown_derivative = "Linux\nID=somethingnew\nID_LIKE=\"rhel fedora\"\n";
        assert_eq!(detect(unknown_derivative, false), Some("redhat"));
        let pve = "Linux\nID=debian\nTERN_PROXMOX=1\n";
        assert_eq!(detect(pve, false), Some("proxmox"));
        let pi = "Linux\nID=debian\nTERN_RPI=1\n";
        assert_eq!(detect(pi, false), Some("raspberrypi"));
        assert_eq!(detect("Linux\n", false), Some("linux"));
    }

    #[test]
    fn other_systems() {
        assert_eq!(detect("Darwin\n", false), Some("apple"));
        assert_eq!(detect("FreeBSD\n", false), Some("freebsd"));
        let cmd = "'sh' is not recognized as an internal or external command,";
        assert_eq!(detect(cmd, true), Some("windows"));
        assert_eq!(detect("", true), None);
    }

    #[test]
    fn every_logo_has_a_file() {
        use gpui::AssetSource;
        for path in asset_paths() {
            let embedded = crate::assets::Assets.load(path).unwrap();
            assert!(embedded.is_some(), "{path} is not embedded in assets.rs");
        }
        for (_, slug) in DISTROS {
            assert!(logo(slug).is_some(), "no logo for {slug}");
        }
    }
}
