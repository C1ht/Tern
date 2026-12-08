//! Host key trust. Keys we accept are written to our own file in OpenSSH format;
//! `~/.ssh/known_hosts` is consulted read-only so hosts the user already trusts
//! with OpenSSH connect without a prompt.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use russh::keys::{self, HashAlg, PublicKey};

use crate::vault::{data_dir, write_private};

pub enum HostKeyStatus {
    Trusted,
    Unknown,
    Changed { file: PathBuf, line: usize },
}

pub struct Entry {
    pub line: usize,
    pub hosts: String,
    pub algorithm: String,
    pub fingerprint: String,
}

pub fn app_file() -> Result<PathBuf> {
    Ok(data_dir()?.join("known_hosts"))
}

fn openssh_file() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join(".ssh").join("known_hosts"))
}

pub fn check(host: &str, port: u16, key: &PublicKey) -> HostKeyStatus {
    let files = app_file().ok().into_iter().chain(openssh_file());
    let mut trusted = false;
    for file in files {
        match keys::check_known_hosts_path(host, port, key, &file) {
            Ok(true) => trusted = true,
            Ok(false) => {}
            Err(keys::Error::KeyChanged { line }) => return HostKeyStatus::Changed { file, line },
            // An unparsable file is treated as having no opinion; the user will be prompted.
            Err(err) => log::warn!("Skipping {}: {err}", file.display()),
        }
    }
    if trusted {
        HostKeyStatus::Trusted
    } else {
        HostKeyStatus::Unknown
    }
}

pub fn trust(host: &str, port: u16, key: &PublicKey) -> Result<()> {
    let path = app_file()?;
    let mut contents = fs::read_to_string(&path).unwrap_or_default();
    if !contents.is_empty() && !contents.ends_with('\n') {
        contents.push('\n');
    }
    let pattern = if port == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{port}")
    };
    let encoded = key.to_openssh().context("Encoding host key")?;
    let mut parts = encoded.split_whitespace();
    let (Some(algorithm), Some(base64)) = (parts.next(), parts.next()) else {
        anyhow::bail!("Unexpected host key encoding");
    };
    contents.push_str(&format!("{pattern} {algorithm} {base64}\n"));
    write_private(&path, contents.as_bytes())
}

pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

pub fn entries() -> Vec<Entry> {
    let Ok(path) = app_file() else {
        return Vec::new();
    };
    let contents = fs::read_to_string(path).unwrap_or_default();
    contents
        .lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            if line.trim().is_empty() || line.starts_with('#') {
                return None;
            }
            let mut parts = line.split_whitespace();
            let hosts = parts.next()?.to_string();
            let algorithm = parts.next()?.to_string();
            let fingerprint = keys::parse_public_key_base64(parts.next()?)
                .map(|key| fingerprint(&key))
                .unwrap_or_else(|_| "unreadable key".into());
            Some(Entry {
                line: idx + 1,
                hosts,
                algorithm,
                fingerprint,
            })
        })
        .collect()
}

pub fn forget(line: usize) -> Result<()> {
    let path = app_file()?;
    let contents = fs::read_to_string(&path)?;
    let kept: String = contents
        .lines()
        .enumerate()
        .filter(|(idx, _)| idx + 1 != line)
        .map(|(_, l)| format!("{l}\n"))
        .collect();
    write_private(&path, kept.as_bytes())
}
