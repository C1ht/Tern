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
    /// When set, the username and authentication come from this identity. `username`
    /// is kept in step with it so addresses display correctly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<Uuid>,
    /// Operating system found on the last connection, as an [`crate::os`] slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    /// When the last connection succeeded, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,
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
    /// A key file on disk.
    Key {
        path: String,
        passphrase: Option<Secret>,
    },
    /// A key stored in the vault's keychain.
    Keychain {
        key: Uuid,
    },
}

impl Auth {
    /// Whether two methods would log in the same way, secrets included.
    pub fn same_as(&self, other: &Auth) -> bool {
        let secret = |a: &Option<Secret>, b: &Option<Secret>| {
            a.as_deref().map(|s| s.as_str()) == b.as_deref().map(|s| s.as_str())
        };
        match (self, other) {
            (Auth::Auto, Auth::Auto) => true,
            (Auth::Password { password: a }, Auth::Password { password: b }) => secret(a, b),
            (
                Auth::Key { path: a, passphrase: pa },
                Auth::Key { path: b, passphrase: pb },
            ) => a == b && secret(pa, pb),
            (Auth::Keychain { key: a }, Auth::Keychain { key: b }) => a == b,
            _ => false,
        }
    }
}

/// A private key kept in the vault.
#[derive(Clone, Serialize, Deserialize)]
pub struct KeyEntry {
    pub id: Uuid,
    pub name: String,
    /// Display name of the algorithm, such as "ED25519" or "RSA 4096".
    pub algorithm: String,
    /// The public key as an OpenSSH line.
    pub public: String,
    /// The private key in OpenSSH format, unencrypted: the vault itself is the protection.
    pub private: Secret,
    /// Unix seconds.
    #[serde(default)]
    pub created: u64,
}

/// A username and login method that several hosts can share.
#[derive(Clone, Serialize, Deserialize)]
pub struct Identity {
    pub id: Uuid,
    pub label: String,
    pub username: String,
    pub auth: Auth,
}

impl Identity {
    pub fn display_name(&self) -> &str {
        if self.label.trim().is_empty() {
            &self.username
        } else {
            &self.label
        }
    }
}

/// Everything needed to log in to a host, after identities and keychain references
/// have been looked up.
#[derive(Clone)]
pub struct Credentials {
    pub username: String,
    pub auth: ResolvedAuth,
}

#[derive(Clone)]
pub enum ResolvedAuth {
    Auto,
    Password(Option<Secret>),
    KeyFile {
        path: String,
        passphrase: Option<Secret>,
    },
    KeyData {
        name: String,
        private: Secret,
    },
    /// The host points at a key or identity that has been deleted.
    Missing(String),
}

/// A saved command to type into a terminal.
#[derive(Clone, Serialize, Deserialize)]
pub struct Snippet {
    pub id: Uuid,
    pub name: String,
    /// The command. `<name>` asks for a value when the snippet runs.
    pub command: String,
    /// The group of hosts it's meant for; empty for any host.
    #[serde(default)]
    pub runs_on: String,
    /// Paste the command and wait for Enter instead of running it.
    #[serde(default)]
    pub ask_first: bool,
    #[serde(default = "yes")]
    pub in_quick_connect: bool,
    /// Values offered for the placeholders, by name.
    #[serde(default)]
    pub defaults: std::collections::BTreeMap<String, String>,
}

fn yes() -> bool {
    true
}

impl Snippet {
    pub fn new() -> Self {
        Snippet {
            id: Uuid::new_v4(),
            name: String::new(),
            command: String::new(),
            runs_on: String::new(),
            ask_first: false,
            in_quick_connect: true,
            defaults: Default::default(),
        }
    }

    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() {
            self.command.lines().next().unwrap_or_default()
        } else {
            &self.name
        }
    }

    /// The names in angle brackets, like `<service>`, in order and without repeats.
    pub fn placeholders(&self) -> Vec<String> {
        placeholders(&self.command)
    }

    /// The command with each placeholder replaced by its value.
    pub fn fill(&self, values: &std::collections::BTreeMap<String, String>) -> String {
        let mut out = String::with_capacity(self.command.len());
        let mut rest = self.command.as_str();
        while let Some((start, name, end)) = next_placeholder(rest) {
            out.push_str(&rest[..start]);
            match values.get(name) {
                Some(value) => out.push_str(value),
                None => out.push_str(&rest[start..end]),
            }
            rest = &rest[end..];
        }
        out.push_str(rest);
        out
    }
}

/// Finds the next `<name>` in `text`: where it starts, the name, and where it ends.
/// Names are 1 to 32 letters, digits, `_` or `-`, so shell redirections like
/// `sort <in.txt` aren't mistaken for one.
fn next_placeholder(text: &str) -> Option<(usize, &str, usize)> {
    let mut from = 0;
    while let Some(open) = text[from..].find('<').map(|i| i + from) {
        let after = &text[open + 1..];
        let len = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(after.len());
        if (1..=32).contains(&len) && after[len..].starts_with('>') {
            return Some((open, &after[..len], open + len + 2));
        }
        from = open + 1;
    }
    None
}

pub fn placeholders(command: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut rest = command;
    while let Some((_, name, end)) = next_placeholder(rest) {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
        rest = &rest[end..];
    }
    names
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardKind {
    /// A port on this computer reaches a host and port near the server.
    Local,
    /// A port on the server reaches a host and port near this computer.
    Remote,
    /// A SOCKS proxy on this computer; each connection picks its destination.
    Dynamic,
}

impl ForwardKind {
    pub fn label(self) -> &'static str {
        match self {
            ForwardKind::Local => "Local",
            ForwardKind::Remote => "Remote",
            ForwardKind::Dynamic => "Dynamic",
        }
    }
}

/// A saved port forward.
#[derive(Clone, Serialize, Deserialize)]
pub struct Forward {
    pub id: Uuid,
    pub name: String,
    pub kind: ForwardKind,
    /// The saved host the tunnel goes through.
    pub host: Uuid,
    /// Where to listen: on this computer for local and dynamic forwards, on the server
    /// for remote ones.
    pub listen_host: String,
    pub listen_port: u16,
    /// Where connections go. Unused for dynamic forwards.
    #[serde(default)]
    pub target_host: String,
    #[serde(default)]
    pub target_port: u16,
    /// Start when Tern is unlocked.
    #[serde(default)]
    pub auto_start: bool,
    /// Listen on every network interface instead of this computer only.
    #[serde(default)]
    pub allow_lan: bool,
}

impl Forward {
    /// The address to listen on, as given to bind or to the server.
    pub fn bind_host(&self) -> String {
        if self.allow_lan {
            return "0.0.0.0".into();
        }
        match self.listen_host.trim() {
            "" | "localhost" if self.kind == ForwardKind::Remote => "localhost".into(),
            "" | "localhost" => "127.0.0.1".into(),
            other => other.to_string(),
        }
    }

    pub fn listen_address(&self) -> String {
        let host = if self.listen_host.trim().is_empty() { "localhost" } else { self.listen_host.trim() };
        format!("{host}:{}", self.listen_port)
    }

    pub fn target_address(&self) -> String {
        match self.kind {
            ForwardKind::Dynamic => "Any destination".into(),
            _ => format!("{}:{}", self.target_host.trim(), self.target_port),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct VaultData {
    pub hosts: Vec<Host>,
    #[serde(default)]
    pub keys: Vec<KeyEntry>,
    #[serde(default)]
    pub identities: Vec<Identity>,
    #[serde(default)]
    pub snippets: Vec<Snippet>,
    #[serde(default)]
    pub forwards: Vec<Forward>,
}

impl VaultData {
    pub fn key(&self, id: Uuid) -> Option<&KeyEntry> {
        self.keys.iter().find(|k| k.id == id)
    }

    pub fn identity(&self, id: Uuid) -> Option<&Identity> {
        self.identities.iter().find(|i| i.id == id)
    }

    pub fn host(&self, id: Uuid) -> Option<&Host> {
        self.hosts.iter().find(|h| h.id == id)
    }

    /// The username and auth a host will actually use.
    pub fn credentials(&self, host: &Host) -> Credentials {
        let (username, auth) = match host.identity {
            Some(id) => match self.identity(id) {
                Some(identity) => (identity.username.clone(), &identity.auth),
                None => {
                    return Credentials {
                        username: host.username.clone(),
                        auth: ResolvedAuth::Missing(
                            "This host's identity was deleted. Edit the host to choose new credentials."
                                .into(),
                        ),
                    };
                }
            },
            None => (host.username.clone(), &host.auth),
        };
        let auth = match auth {
            Auth::Auto => ResolvedAuth::Auto,
            Auth::Password { password } => ResolvedAuth::Password(password.clone()),
            Auth::Key { path, passphrase } => ResolvedAuth::KeyFile {
                path: path.clone(),
                passphrase: passphrase.clone(),
            },
            Auth::Keychain { key } => match self.key(*key) {
                Some(entry) => ResolvedAuth::KeyData {
                    name: entry.name.clone(),
                    private: entry.private.clone(),
                },
                None => ResolvedAuth::Missing(
                    "The keychain key for this host was deleted. Edit the host to choose another."
                        .into(),
                ),
            },
        };
        Credentials { username, auth }
    }

    /// Short description of a login method, for lists.
    pub fn describe(&self, auth: &Auth) -> String {
        match auth {
            Auth::Auto => "Automatic".into(),
            Auth::Password { password: Some(_) } => "Saved password".into(),
            Auth::Password { password: None } => "Password, asked each time".into(),
            Auth::Key { path, .. } => {
                let name = path.rsplit('/').next().unwrap_or(path);
                format!("Key file {name}")
            }
            Auth::Keychain { key } => match self.key(*key) {
                Some(entry) => format!("Key {}", entry.name),
                None => "Missing key".into(),
            },
        }
    }

    /// How many hosts and identities use a keychain key.
    pub fn key_usage(&self, id: Uuid) -> (usize, usize) {
        let uses = |auth: &Auth| matches!(auth, Auth::Keychain { key } if *key == id);
        let hosts = self
            .hosts
            .iter()
            .filter(|h| h.identity.is_none() && uses(&h.auth))
            .count();
        let identities = self.identities.iter().filter(|i| uses(&i.auth)).count();
        (hosts, identities)
    }

    pub fn identity_usage(&self, id: Uuid) -> usize {
        self.hosts
            .iter()
            .filter(|h| h.identity == Some(id))
            .count()
    }

    /// Groups of two or more hosts that log in the same way without sharing an
    /// identity yet.
    pub fn identity_suggestions(&self) -> Vec<Vec<Uuid>> {
        let mut groups: Vec<Vec<&Host>> = Vec::new();
        for host in self.hosts.iter().filter(|h| h.identity.is_none()) {
            if host.username.trim().is_empty() && matches!(host.auth, Auth::Auto) {
                continue;
            }
            match groups.iter_mut().find(|g| {
                g[0].username == host.username && g[0].auth.same_as(&host.auth)
            }) {
                Some(group) => group.push(host),
                None => groups.push(vec![host]),
            }
        }
        groups
            .into_iter()
            .filter(|g| g.len() > 1)
            .map(|g| g.into_iter().map(|h| h.id).collect())
            .collect()
    }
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

    /// Deletes the vault file, for starting over after a forgotten password.
    /// Everything in it is gone for good.
    pub fn erase(path: &Path) -> Result<()> {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("Deleting {}", path.display())),
        }
        if let Some(dir) = path.parent()
            && let Ok(dir) = fs::File::open(dir)
        {
            let _ = dir.sync_all();
        }
        Ok(())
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

    /// Saves a host. A linked host takes its username from the identity.
    pub fn save_host(&mut self, mut host: Host) -> Result<()> {
        if let Some(identity) = host.identity.and_then(|id| self.data.identity(id)) {
            host.username = identity.username.clone();
        }
        self.upsert(host)
    }

    pub fn upsert_forward(&mut self, forward: Forward) -> Result<()> {
        match self.data.forwards.iter_mut().find(|f| f.id == forward.id) {
            Some(existing) => *existing = forward,
            None => self.data.forwards.push(forward),
        }
        self.save()
    }

    pub fn remove_forward(&mut self, id: Uuid) -> Result<()> {
        self.data.forwards.retain(|f| f.id != id);
        self.save()
    }

    pub fn upsert_snippet(&mut self, snippet: Snippet) -> Result<()> {
        match self.data.snippets.iter_mut().find(|s| s.id == snippet.id) {
            Some(existing) => *existing = snippet,
            None => self.data.snippets.push(snippet),
        }
        self.save()
    }

    pub fn remove_snippet(&mut self, id: Uuid) -> Result<()> {
        self.data.snippets.retain(|s| s.id != id);
        self.save()
    }

    pub fn upsert_key(&mut self, key: KeyEntry) -> Result<()> {
        match self.data.keys.iter_mut().find(|k| k.id == key.id) {
            Some(existing) => *existing = key,
            None => self.data.keys.push(key),
        }
        self.save()
    }

    /// Deletes a key. Hosts and identities that used it fall back to automatic login.
    pub fn remove_key(&mut self, id: Uuid) -> Result<()> {
        self.data.keys.retain(|k| k.id != id);
        let uses = |auth: &Auth| matches!(auth, Auth::Keychain { key } if *key == id);
        for host in &mut self.data.hosts {
            if uses(&host.auth) {
                host.auth = Auth::Auto;
            }
        }
        for identity in &mut self.data.identities {
            if uses(&identity.auth) {
                identity.auth = Auth::Auto;
            }
        }
        self.save()
    }

    /// Saves an identity and updates the usernames of the hosts linked to it.
    pub fn upsert_identity(&mut self, identity: Identity) -> Result<()> {
        for host in &mut self.data.hosts {
            if host.identity == Some(identity.id) {
                host.username = identity.username.clone();
            }
        }
        match self.data.identities.iter_mut().find(|i| i.id == identity.id) {
            Some(existing) => *existing = identity,
            None => self.data.identities.push(identity),
        }
        self.save()
    }

    /// Deletes an identity. Its hosts keep working: they get a copy of its credentials.
    pub fn remove_identity(&mut self, id: Uuid) -> Result<()> {
        let Some(identity) = self.data.identity(id).cloned() else {
            return Ok(());
        };
        for host in &mut self.data.hosts {
            if host.identity == Some(id) {
                host.identity = None;
                host.username = identity.username.clone();
                host.auth = identity.auth.clone();
            }
        }
        self.data.identities.retain(|i| i.id != id);
        self.save()
    }

    /// Creates an identity from hosts that share credentials, and links them to it.
    pub fn merge_into_identity(&mut self, hosts: &[Uuid], label: String) -> Result<Uuid> {
        let first = hosts
            .first()
            .and_then(|id| self.data.host(*id))
            .ok_or_else(|| anyhow!("Those hosts no longer exist"))?;
        let identity = Identity {
            id: Uuid::new_v4(),
            label,
            username: first.username.clone(),
            auth: first.auth.clone(),
        };
        for host in &mut self.data.hosts {
            if hosts.contains(&host.id) {
                host.identity = Some(identity.id);
                host.auth = Auth::Auto;
            }
        }
        let id = identity.id;
        self.data.identities.push(identity);
        self.save().map(|()| id)
    }

    /// Records the detected system. Saves only when it changed.
    pub fn set_os(&mut self, id: Uuid, os: &str) -> Result<bool> {
        match self.data.hosts.iter_mut().find(|h| h.id == id) {
            Some(host) if host.os.as_deref() != Some(os) => host.os = Some(os.to_string()),
            _ => return Ok(false),
        }
        self.save().map(|()| true)
    }

    /// Records a successful connection.
    pub fn mark_connected(&mut self, id: Uuid, when: u64) -> Result<()> {
        match self.data.hosts.iter_mut().find(|h| h.id == id) {
            Some(host) => host.last_connected = Some(when),
            None => return Ok(()),
        }
        self.save()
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
        copy.last_connected = None;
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
            last_connected: None,
            identity: None,
        }
    }

    #[test]
    fn identities() {
        let path = temp_path("identities");
        let mut vault = Vault::create_with(path.clone(), "pw", FAST).unwrap();
        let a = sample_host();
        let mut b = sample_host();
        b.id = Uuid::new_v4();
        b.label = "db".into();
        let mut c = sample_host();
        c.id = Uuid::new_v4();
        c.auth = Auth::Auto;
        for h in [&a, &b, &c] {
            vault.upsert(h.clone()).unwrap();
        }

        let suggestions = vault.data.identity_suggestions();
        assert_eq!(suggestions, vec![vec![a.id, b.id]]);

        let id = vault.merge_into_identity(&suggestions[0], "deploy".into()).unwrap();
        assert!(vault.data.identity_suggestions().is_empty());
        assert_eq!(vault.data.identity_usage(id), 2);
        let creds = vault.data.credentials(vault.data.host(b.id).unwrap());
        assert_eq!(creds.username, "deploy");
        assert!(matches!(creds.auth, ResolvedAuth::Password(Some(ref p)) if p.as_str() == "hunter2"));

        let mut identity = vault.data.identity(id).unwrap().clone();
        identity.username = "admin".into();
        vault.upsert_identity(identity).unwrap();
        assert_eq!(vault.data.host(a.id).unwrap().username, "admin");

        vault.remove_identity(id).unwrap();
        let reopened = Vault::unlock(path, "pw").unwrap();
        let host = reopened.data.host(a.id).unwrap();
        assert!(host.identity.is_none());
        assert_eq!(host.username, "admin");
        assert!(matches!(host.auth, Auth::Password { .. }));
    }

    #[test]
    fn removing_a_key_unlinks_it() {
        let path = temp_path("keys");
        let mut vault = Vault::create_with(path, "pw", FAST).unwrap();
        let key = KeyEntry {
            id: Uuid::new_v4(),
            name: "laptop".into(),
            algorithm: "ED25519".into(),
            public: "ssh-ed25519 AAAA".into(),
            private: Zeroizing::new("secret".into()),
            created: 0,
        };
        vault.upsert_key(key.clone()).unwrap();
        let mut host = sample_host();
        host.auth = Auth::Keychain { key: key.id };
        vault.upsert(host.clone()).unwrap();
        assert_eq!(vault.data.key_usage(key.id), (1, 0));
        assert!(matches!(
            vault.data.credentials(&host).auth,
            ResolvedAuth::KeyData { .. }
        ));
        vault.remove_key(key.id).unwrap();
        assert!(matches!(vault.data.host(host.id).unwrap().auth, Auth::Auto));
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
    fn last_connected_is_kept_but_not_copied() {
        let path = temp_path("last-connected");
        let mut vault = Vault::create_with(path.clone(), "pw", FAST).unwrap();
        let host = sample_host();
        vault.upsert(host.clone()).unwrap();
        vault.mark_connected(host.id, 1_765_000_000).unwrap();
        let copy = vault.duplicate(host.id).unwrap();
        let reopened = Vault::unlock(path, "pw").unwrap();
        assert_eq!(reopened.data.host(host.id).unwrap().last_connected, Some(1_765_000_000));
        assert_eq!(reopened.data.host(copy).unwrap().last_connected, None);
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
    fn snippet_placeholders() {
        let mut snippet = Snippet::new();
        snippet.command = "sudo systemctl restart <service> && journalctl -u <service> -n <lines> | sort <in.txt".into();
        assert_eq!(snippet.placeholders(), vec!["service", "lines"]);
        let mut values = std::collections::BTreeMap::new();
        values.insert("service".to_string(), "nginx".to_string());
        assert_eq!(
            snippet.fill(&values),
            "sudo systemctl restart nginx && journalctl -u nginx -n <lines> | sort <in.txt"
        );
        assert!(placeholders("echo a<b c>d <> <has space>").is_empty());
    }

    #[test]
    fn erasing_starts_over() {
        let path = temp_path("erase");
        let mut vault = Vault::create_with(path.clone(), "forgotten", FAST).unwrap();
        vault.upsert(sample_host()).unwrap();
        Vault::erase(&path).unwrap();
        assert!(!Vault::exists(&path));
        // Erasing twice is fine, and a new vault starts empty.
        Vault::erase(&path).unwrap();
        let fresh = Vault::create_with(path.clone(), "new password", FAST).unwrap();
        assert!(fresh.data.hosts.is_empty());
        assert!(matches!(
            Vault::unlock(path, "forgotten"),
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
