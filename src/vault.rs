//! Encrypted on-disk store for hosts and their credentials.
//!
//! File layout (all integers little-endian):
//!
//! ```text
//! magic     8   "TERNVLT1"
//! m_cost    4   Argon2id memory, KiB
//! t_cost    4   Argon2id iterations
//! p_cost    4   Argon2id lanes
//! salt     16
//! nonce    24   XChaCha20-Poly1305
//! sealed    *   ciphertext || tag, header above is the AAD
//! ```

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

pub type Secret = Zeroizing<String>;

const MAGIC: &[u8; 8] = b"TERNVLT1";
const HEADER_LEN: usize = 8 + 12 + 16 + 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KdfParams {
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        Self {
            m_cost: 64 * 1024,
            t_cost: 3,
            p_cost: 1,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Host {
    pub id: Uuid,
    pub label: String,
    #[serde(default)]
    pub group: String,
    pub hostname: String,
    pub port: u16,
    pub username: String,
    pub auth: Auth,
    /// Operating system found on the last connection, as an [`crate::os`] slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
}

impl Host {
    pub fn display_name(&self) -> &str {
        if self.label.trim().is_empty() {
            &self.hostname
        } else {
            &self.label
        }
    }

    pub fn address(&self) -> String {
        let user = if self.username.is_empty() {
            String::new()
        } else {
            format!("{}@", self.username)
        };
        if self.port == 22 {
            format!("{user}{}", self.hostname)
        } else {
            format!("{user}{}:{}", self.hostname, self.port)
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Auth {
    /// ssh-agent, then the default identities in ~/.ssh, then ask for a password.
    Auto,
    Password {
        password: Option<Secret>,
    },
    Key {
        path: String,
        passphrase: Option<Secret>,
    },
}

#[derive(Default, Serialize, Deserialize)]
pub struct VaultData {
    pub hosts: Vec<Host>,
}

pub struct Vault {
    path: PathBuf,
    key: Zeroizing<[u8; 32]>,
    salt: [u8; 16],
    params: KdfParams,
    pub data: VaultData,
}

#[derive(Debug)]
pub enum UnlockError {
    WrongPassword,
    Other(anyhow::Error),
}

impl std::fmt::Display for UnlockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnlockError::WrongPassword => f.write_str("Wrong master password"),
            UnlockError::Other(err) => write!(f, "{err:#}"),
        }
    }
}

impl Vault {
    pub fn default_path() -> Result<PathBuf> {
        Ok(data_dir()?.join("vault"))
    }

    pub fn exists(path: &Path) -> bool {
        path.is_file()
    }

    pub fn create(path: PathBuf, password: &str) -> Result<Vault> {
        Self::create_with(path, password, KdfParams::default())
    }

    pub fn create_with(path: PathBuf, password: &str, params: KdfParams) -> Result<Vault> {
        if password.is_empty() {
            bail!("Master password cannot be empty");
        }
        let mut salt = [0u8; 16];
        OsRng.fill_bytes(&mut salt);
        let key = derive_key(password, &salt, params)?;
        let vault = Vault {
            path,
            key,
            salt,
            params,
            data: VaultData::default(),
        };
        vault.save()?;
        Ok(vault)
    }

    pub fn unlock(path: PathBuf, password: &str) -> Result<Vault, UnlockError> {
        let bytes = fs::read(&path)
            .with_context(|| format!("Reading {}", path.display()))
            .map_err(UnlockError::Other)?;
        if bytes.len() < HEADER_LEN + 16 || &bytes[..8] != MAGIC {
            return Err(UnlockError::Other(anyhow!(
                "{} is not a vault file",
                path.display()
            )));
        }
        let (header, sealed) = bytes.split_at(HEADER_LEN);
        let u32_at = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
        let params = KdfParams {
            m_cost: u32_at(8),
            t_cost: u32_at(12),
            p_cost: u32_at(16),
        };
        let salt: [u8; 16] = header[20..36].try_into().unwrap();
        let nonce = XNonce::from_slice(&header[36..60]);

        let key = derive_key(password, &salt, params).map_err(UnlockError::Other)?;
        let cipher = XChaCha20Poly1305::new(Key::from_slice(&*key));
        let plain = Zeroizing::new(
            cipher
                .decrypt(
                    nonce,
                    Payload {
                        msg: sealed,
                        aad: header,
                    },
                )
                .map_err(|_| UnlockError::WrongPassword)?,
        );
        let data: VaultData = serde_json::from_slice(&plain)
            .context("Vault contents are unreadable")
            .map_err(UnlockError::Other)?;

        Ok(Vault {
            path,
            key,
            salt,
            params,
            data,
        })
    }

    pub fn save(&self) -> Result<()> {
        let mut nonce = [0u8; 24];
        OsRng.fill_bytes(&mut nonce);

        let mut header = Vec::with_capacity(HEADER_LEN);
        header.extend_from_slice(MAGIC);
        header.extend_from_slice(&self.params.m_cost.to_le_bytes());
        header.extend_from_slice(&self.params.t_cost.to_le_bytes());
        header.extend_from_slice(&self.params.p_cost.to_le_bytes());
        header.extend_from_slice(&self.salt);
        header.extend_from_slice(&nonce);

        let plain = Zeroizing::new(serde_json::to_vec(&self.data)?);
        let cipher = XChaCha20Poly1305::new(Key::from_slice(&*self.key));
        let sealed = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &plain,
                    aad: &header,
                },
            )
            .map_err(|_| anyhow!("Encryption failed"))?;

        let mut out = header;
        out.extend_from_slice(&sealed);
        write_private(&self.path, &out)
    }

    pub fn upsert(&mut self, host: Host) -> Result<()> {
        match self.data.hosts.iter_mut().find(|h| h.id == host.id) {
            Some(existing) => *existing = host,
            None => self.data.hosts.push(host),
        }
        self.save()
    }

    /// Records the detected system. Saves only when it changed.
    pub fn set_os(&mut self, id: Uuid, os: &str) -> Result<bool> {
        match self.data.hosts.iter_mut().find(|h| h.id == id) {
            Some(host) if host.os.as_deref() != Some(os) => host.os = Some(os.to_string()),
            _ => return Ok(false),
        }
        self.save().map(|()| true)
    }

    /// Copies a host, placing the copy right after it. Returns the new id.
    pub fn duplicate(&mut self, id: Uuid) -> Result<Uuid> {
        let index = self
            .data
            .hosts
            .iter()
            .position(|h| h.id == id)
            .ok_or_else(|| anyhow!("That host no longer exists"))?;
        let mut copy = self.data.hosts[index].clone();
        copy.id = Uuid::new_v4();
        let base = copy.display_name().to_string();
        let taken = |name: &str| self.data.hosts.iter().any(|h| h.display_name() == name);
        let mut label = format!("{base} (copy)");
        let mut n = 2;
        while taken(&label) {
            label = format!("{base} (copy {n})");
            n += 1;
        }
        copy.label = label;
        let new_id = copy.id;
        self.data.hosts.insert(index + 1, copy);
        self.save().map(|()| new_id)
    }

    pub fn remove(&mut self, id: Uuid) -> Result<()> {
        self.data.hosts.retain(|h| h.id != id);
        self.save()
    }
}

fn derive_key(password: &str, salt: &[u8], params: KdfParams) -> Result<Zeroizing<[u8; 32]>> {
    let params = Params::new(params.m_cost, params.t_cost, params.p_cost, Some(32))
        .map_err(|e| anyhow!("Invalid KDF parameters: {e}"))?;
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut *key)
        .map_err(|e| anyhow!("Key derivation failed: {e}"))?;
    Ok(key)
}

/// `~/.local/share/tern`, created with mode 0700.
pub fn data_dir() -> Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", "tern")
        .ok_or_else(|| anyhow!("Could not determine the home directory"))?;
    let dir = dirs.data_dir().to_path_buf();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("Creating {}", dir.display()))?;
    Ok(dir)
}

/// Writes `bytes` to `path` atomically with mode 0600.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or_else(|| anyhow!("Invalid path"))?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .with_context(|| format!("Writing {}", tmp.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path).with_context(|| format!("Replacing {}", path.display()))?;
    if let Ok(dir) = fs::File::open(dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const FAST: KdfParams = KdfParams {
        m_cost: 1024,
        t_cost: 1,
        p_cost: 1,
    };

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tern-test-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir.join("vault")
    }

    fn sample_host() -> Host {
        Host {
            id: Uuid::new_v4(),
            label: "web".into(),
            group: "prod".into(),
            hostname: "10.0.0.5".into(),
            port: 2222,
            username: "deploy".into(),
            auth: Auth::Password {
                password: Some(Zeroizing::new("hunter2".into())),
            },
            os: None,
        }
    }

    #[test]
    fn duplicate_and_os() {
        let path = temp_path("duplicate");
        let mut vault = Vault::create_with(path.clone(), "pw", FAST).unwrap();
        let host = sample_host();
        vault.upsert(host.clone()).unwrap();
        assert!(vault.set_os(host.id, "debian").unwrap());
        assert!(!vault.set_os(host.id, "debian").unwrap());

        let first = vault.duplicate(host.id).unwrap();
        let second = vault.duplicate(host.id).unwrap();
        let reopened = Vault::unlock(path, "pw").unwrap();
        let labels: Vec<_> = reopened.data.hosts.iter().map(|h| h.label.as_str()).collect();
        assert_eq!(labels, ["web", "web (copy 2)", "web (copy)"]);
        let copy = reopened.data.hosts.iter().find(|h| h.id == first).unwrap();
        assert_eq!(copy.os.as_deref(), Some("debian"));
        assert_eq!(copy.address(), host.address());
        assert_ne!(first, second);
    }

    #[test]
    fn round_trip() {
        let path = temp_path("round-trip");
        let mut vault = Vault::create_with(path.clone(), "correct horse", FAST).unwrap();
        let host = sample_host();
        vault.upsert(host.clone()).unwrap();

        let reopened = Vault::unlock(path.clone(), "correct horse").unwrap();
        assert_eq!(reopened.data.hosts.len(), 1);
        let got = reopened
            .data
            .hosts
            .iter()
            .find(|h| h.id == host.id)
            .unwrap();
        assert_eq!(got.address(), "deploy@10.0.0.5:2222");
        match &got.auth {
            Auth::Password { password } => {
                assert_eq!(password.as_deref().unwrap().as_str(), "hunter2")
            }
            _ => panic!("auth kind changed"),
        }

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn secrets_are_not_stored_in_plaintext() {
        let path = temp_path("plaintext");
        let mut vault = Vault::create_with(path.clone(), "pw", FAST).unwrap();
        vault.upsert(sample_host()).unwrap();
        let raw = fs::read(&path).unwrap();
        for needle in [&b"hunter2"[..], b"10.0.0.5", b"deploy"] {
            assert!(!raw.windows(needle.len()).any(|w| w == needle));
        }
    }

    #[test]
    fn wrong_password_is_rejected() {
        let path = temp_path("wrong");
        Vault::create_with(path.clone(), "right", FAST).unwrap();
        assert!(matches!(
            Vault::unlock(path, "wrong"),
            Err(UnlockError::WrongPassword)
        ));
    }

    #[test]
    fn tampered_header_is_rejected() {
        let path = temp_path("tamper");
        Vault::create_with(path.clone(), "pw", FAST).unwrap();
        let mut raw = fs::read(&path).unwrap();
        raw[12] ^= 1;
        fs::write(&path, &raw).unwrap();
        assert!(Vault::unlock(path, "pw").is_err());
    }

    #[test]
    fn nonce_changes_on_every_save() {
        let path = temp_path("nonce");
        let vault = Vault::create_with(path.clone(), "pw", FAST).unwrap();
        let first = fs::read(&path).unwrap();
        vault.save().unwrap();
        let second = fs::read(&path).unwrap();
        assert_ne!(first[36..60], second[36..60]);
    }
}
