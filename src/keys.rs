//! Keychain operations: generating, importing and exporting SSH keys, and the command
//! that installs a public key on a server.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use russh::keys::ssh_key::private::{KeypairData, RsaKeypair};
use russh::keys::ssh_key::{HashAlg, LineEnding};
use russh::keys::{self, Algorithm, EcdsaCurve, PrivateKey, PublicKey};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::vault::KeyEntry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyType {
    Ed25519,
    EcdsaP256,
    EcdsaP384,
    EcdsaP521,
    Rsa2048,
    Rsa3072,
    Rsa4096,
}

impl KeyType {
    pub const ALL: [KeyType; 7] = [
        KeyType::Ed25519,
        KeyType::EcdsaP256,
        KeyType::EcdsaP384,
        KeyType::EcdsaP521,
        KeyType::Rsa2048,
        KeyType::Rsa3072,
        KeyType::Rsa4096,
    ];

    pub fn label(self) -> &'static str {
        match self {
            KeyType::Ed25519 => "ED25519",
            KeyType::EcdsaP256 => "ECDSA P-256",
            KeyType::EcdsaP384 => "ECDSA P-384",
            KeyType::EcdsaP521 => "ECDSA P-521",
            KeyType::Rsa2048 => "RSA 2048",
            KeyType::Rsa3072 => "RSA 3072",
            KeyType::Rsa4096 => "RSA 4096",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            KeyType::Ed25519 => "Recommended. Small, fast and supported by OpenSSH 6.5 and later.",
            KeyType::EcdsaP256 | KeyType::EcdsaP384 | KeyType::EcdsaP521 => {
                "NIST curves, for systems that require them."
            }
            KeyType::Rsa2048 => "Only for very old servers. Prefer 3072 or more.",
            KeyType::Rsa3072 | KeyType::Rsa4096 => {
                "For older servers and devices without ED25519. Takes a few seconds to generate."
            }
        }
    }
}

pub fn generate(kind: KeyType, comment: &str) -> Result<PrivateKey> {
    let mut rng = rand10::rng();
    let mut key = match kind {
        KeyType::Ed25519 => PrivateKey::random(&mut rng, Algorithm::Ed25519)?,
        KeyType::EcdsaP256 | KeyType::EcdsaP384 | KeyType::EcdsaP521 => {
            let curve = match kind {
                KeyType::EcdsaP256 => EcdsaCurve::NistP256,
                KeyType::EcdsaP384 => EcdsaCurve::NistP384,
                _ => EcdsaCurve::NistP521,
            };
            PrivateKey::random(&mut rng, Algorithm::Ecdsa { curve })?
        }
        KeyType::Rsa2048 | KeyType::Rsa3072 | KeyType::Rsa4096 => {
            let bits = match kind {
                KeyType::Rsa2048 => 2048,
                KeyType::Rsa3072 => 3072,
                _ => 4096,
            };
            let pair = RsaKeypair::random(&mut rng, bits)?;
            PrivateKey::new(KeypairData::from(pair), comment)?
        }
    };
    key.set_comment(comment);
    Ok(key)
}

#[derive(Debug)]
pub enum ImportError {
    /// The key is encrypted and no passphrase (or the wrong one) was given.
    NeedsPassphrase { wrong: bool },
    Other(anyhow::Error),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::NeedsPassphrase { wrong: false } => {
                f.write_str("This key is protected by a passphrase")
            }
            ImportError::NeedsPassphrase { wrong: true } => {
                f.write_str("That passphrase did not unlock the key")
            }
            ImportError::Other(err) => write!(f, "{err:#}"),
        }
    }
}

/// Parses a private key in OpenSSH, PEM or PKCS#8 form.
pub fn parse(text: &str, passphrase: Option<&str>) -> Result<PrivateKey, ImportError> {
    let passphrase = passphrase.filter(|p| !p.is_empty());
    match keys::decode_secret_key(text, passphrase) {
        Ok(key) => Ok(key),
        Err(keys::Error::KeyIsEncrypted) => Err(ImportError::NeedsPassphrase { wrong: false }),
        Err(_) if passphrase.is_some() && looks_encrypted(text) => {
            Err(ImportError::NeedsPassphrase { wrong: true })
        }
        Err(err) => Err(ImportError::Other(anyhow!(err).context("Not a private key Tern can read"))),
    }
}

fn looks_encrypted(text: &str) -> bool {
    text.contains("ENCRYPTED")
        || PrivateKey::from_openssh(text.trim()).is_ok_and(|k| k.is_encrypted())
}

pub fn read_file(path: &Path) -> Result<Zeroizing<String>> {
    let meta = fs::metadata(path).with_context(|| format!("Reading {}", path.display()))?;
    if meta.len() > 64 * 1024 {
        bail!("{} is too large to be a private key", path.display());
    }
    let text = fs::read_to_string(path).with_context(|| format!("Reading {}", path.display()))?;
    Ok(Zeroizing::new(text))
}

pub fn algorithm_name(key: &PublicKey) -> String {
    match key.algorithm() {
        Algorithm::Ed25519 => "ED25519".into(),
        Algorithm::Ecdsa { curve } => match curve {
            EcdsaCurve::NistP256 => "ECDSA P-256".into(),
            EcdsaCurve::NistP384 => "ECDSA P-384".into(),
            EcdsaCurve::NistP521 => "ECDSA P-521".into(),
        },
        Algorithm::Rsa { .. } => match key.key_data().rsa() {
            Some(rsa) => format!("RSA {}", rsa.key_size()),
            None => "RSA".into(),
        },
        other => other.as_str().to_uppercase(),
    }
}

/// Builds a keychain entry. The private key is stored unencrypted inside the vault.
pub fn entry(name: &str, key: &PrivateKey) -> Result<KeyEntry> {
    let private = key.to_openssh(LineEnding::LF)?;
    let public = key.public_key().to_openssh()?;
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    Ok(KeyEntry {
        id: Uuid::new_v4(),
        name: name.trim().to_string(),
        algorithm: algorithm_name(key.public_key()),
        public,
        private: Zeroizing::new(private.to_string()),
        created,
    })
}

pub fn fingerprint(public: &str) -> String {
    PublicKey::from_openssh(public)
        .map(|k| k.fingerprint(HashAlg::Sha256).to_string())
        .unwrap_or_else(|_| "Unreadable public key".into())
}

/// The private key in OpenSSH format, optionally encrypted with a passphrase.
pub fn export_private(entry: &KeyEntry, passphrase: Option<&str>) -> Result<Zeroizing<String>> {
    let key = PrivateKey::from_openssh(entry.private.as_str())?;
    let key = match passphrase.filter(|p| !p.is_empty()) {
        Some(p) => key.encrypt(&mut rand10::rng(), p)?,
        None => key,
    };
    Ok(key.to_openssh(LineEnding::LF)?)
}

/// Writes `<path>` (mode 0600) and `<path>.pub`. Refuses to overwrite either.
pub fn write_key_files(path: &Path, private: &str, public: &str) -> Result<PathBuf> {
    let pub_path = PathBuf::from(format!("{}.pub", path.display()));
    for p in [path, pub_path.as_path()] {
        if p.exists() {
            bail!("{} already exists", p.display());
        }
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("Creating {}", path.display()))?;
    file.write_all(private.as_bytes())?;
    file.sync_all()?;
    fs::write(&pub_path, format!("{}\n", public.trim()))
        .with_context(|| format!("Creating {}", pub_path.display()))?;
    Ok(pub_path)
}

/// A private key found in ~/.ssh that is not in the keychain yet.
pub struct Discovered {
    pub path: PathBuf,
    pub name: String,
}

/// Lists private keys in ~/.ssh whose public half is not already in the keychain.
/// Only the matching `.pub` files are read, so this never touches secrets.
pub fn discover(known_public: &[String]) -> Vec<Discovered> {
    let Some(dir) = std::env::home_dir().map(|h| h.join(".ssh")) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let known: Vec<_> = known_public
        .iter()
        .filter_map(|p| PublicKey::from_openssh(p).ok())
        .map(|k| k.fingerprint(HashAlg::Sha256))
        .collect();
    let mut found: Vec<Discovered> = entries
        .flatten()
        .filter_map(|entry| {
            let pub_path = entry.path();
            let name = pub_path.file_name()?.to_str()?.strip_suffix(".pub")?.to_string();
            let private = dir.join(&name);
            if !private.is_file() {
                return None;
            }
            let public = keys::load_public_key(&pub_path).ok()?;
            let fp = public.fingerprint(HashAlg::Sha256);
            (!known.contains(&fp)).then_some(Discovered {
                path: private,
                name,
            })
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// A shell command that appends `public` to ~/.ssh/authorized_keys unless it is
/// already there. Prints `TERN_ADDED` or `TERN_PRESENT`.
pub fn install_command(public: &str) -> Result<String> {
    let key = PublicKey::from_openssh(public.trim()).context("Invalid public key")?;
    let mut key = key.clone();
    // The comment is free text: keep only characters that are safe in single quotes.
    let comment: String = key
        .comment()
        .to_string()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "@._-+ ".contains(*c))
        .collect();
    key.set_comment(comment);
    let line = key.to_openssh()?;
    debug_assert!(!line.contains('\''));
    Ok(format!(
        "sh -c 'umask 077; d=\"$HOME/.ssh\"; f=\"$d/authorized_keys\"; \
         mkdir -p \"$d\" && touch \"$f\" || exit 1; \
         k=$(printf %s \"$1\" | cut -d\" \" -f1,2); \
         if grep -qF \"$k\" \"$f\"; then echo TERN_PRESENT; exit 0; fi; \
         if [ -s \"$f\" ] && [ -n \"$(tail -c1 \"$f\")\" ]; then echo >> \"$f\"; fi; \
         printf \"%s\\n\" \"$1\" >> \"$f\" && echo TERN_ADDED' tern '{line}'"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_import_export() {
        for kind in [KeyType::Ed25519, KeyType::EcdsaP256, KeyType::EcdsaP521] {
            let key = generate(kind, "me@laptop").unwrap();
            let e = entry("laptop", &key).unwrap();
            assert_eq!(e.algorithm, kind.label());
            assert!(e.public.ends_with("me@laptop"));

            let plain = export_private(&e, None).unwrap();
            assert!(parse(&plain, None).is_ok());

            let locked = export_private(&e, Some("hunter2")).unwrap();
            assert!(matches!(
                parse(&locked, None),
                Err(ImportError::NeedsPassphrase { wrong: false })
            ));
            assert!(matches!(
                parse(&locked, Some("nope")),
                Err(ImportError::NeedsPassphrase { wrong: true })
            ));
            let back = parse(&locked, Some("hunter2")).unwrap();
            assert_eq!(back.public_key().to_openssh().unwrap(), e.public);
        }
    }

    #[test]
    fn rsa() {
        let key = generate(KeyType::Rsa2048, "old").unwrap();
        assert_eq!(entry("old", &key).unwrap().algorithm, "RSA 2048");
    }

    #[test]
    fn install_command_quotes_safely() {
        let mut key = generate(KeyType::Ed25519, "").unwrap();
        key.set_comment("evil'; rm -rf ~ #");
        let public = key.public_key().to_openssh().unwrap();
        let cmd = install_command(&public).unwrap();
        let quoted = cmd.rsplit_once(" tern '").unwrap().1;
        assert_eq!(quoted.matches('\'').count(), 1, "{cmd}");
        assert!(!quoted.contains(';'));
    }

    #[test]
    fn writes_private_files_privately() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("tern-keys-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("id_test");
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(dir.join("id_test.pub"));
        write_key_files(&path, "private", "ssh-ed25519 AAAA").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(write_key_files(&path, "x", "y").is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
