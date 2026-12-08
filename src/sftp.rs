//! A thin, UI-friendly layer over an SFTP session. Every call runs on the network
//! runtime and returns a future that any executor can await.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::OpenFlags;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

use crate::ssh::runtime;

#[derive(Clone)]
pub struct Sftp {
    session: Arc<SftpSession>,
}

#[derive(Clone, Debug)]
pub struct RemoteEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    /// Unix seconds.
    pub modified: Option<u32>,
}

/// Shared progress of one transfer. Byte counts include every file of a folder.
#[derive(Default)]
pub struct Progress {
    pub total: AtomicU64,
    pub done: AtomicU64,
    pub cancelled: AtomicBool,
}

impl Progress {
    pub fn fraction(&self) -> f32 {
        let total = self.total.load(Ordering::Relaxed);
        if total == 0 {
            return 0.;
        }
        (self.done.load(Ordering::Relaxed) as f64 / total as f64).min(1.) as f32
    }

    fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            bail!("Cancelled");
        }
        Ok(())
    }
}

const CHUNK: usize = 256 * 1024;

/// Joins a remote directory and a name with exactly one slash.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// The parent of a remote path, or `None` at the root.
pub fn parent(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rfind('/') {
        Some(0) => Some("/".into()),
        Some(i) => Some(trimmed[..i].to_string()),
        None => None,
    }
}

impl Sftp {
    pub fn new(session: SftpSession) -> Self {
        Self {
            session: Arc::new(session),
        }
    }

    /// Runs `f` on the network runtime and hands back its result.
    fn spawn<T, F, Fut>(&self, f: F) -> impl Future<Output = Result<T>> + use<T, F, Fut>
    where
        T: Send + 'static,
        F: FnOnce(Arc<SftpSession>) -> Fut,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let job = f(self.session.clone());
        runtime().spawn(async move {
            let _ = tx.send(job.await);
        });
        async move { rx.await.unwrap_or_else(|_| Err(anyhow!("The connection closed"))) }
    }

    pub fn home(&self) -> impl Future<Output = Result<String>> + use<> {
        self.spawn(move |s| async move { Ok(s.canonicalize(".").await?.to_string()) })
    }

    pub fn list(&self, dir: String) -> impl Future<Output = Result<Vec<RemoteEntry>>> + use<> {
        self.spawn(move |s| async move { list(&s, &dir).await })
    }

    pub fn mkdir(&self, path: String) -> impl Future<Output = Result<()>> + use<> {
        self.spawn(move |s| async move { Ok(s.create_dir(path).await?) })
    }

    pub fn rename(&self, from: String, to: String) -> impl Future<Output = Result<()>> + use<> {
        self.spawn(move |s| async move {
            if s.try_exists(to.clone()).await.unwrap_or(false) {
                bail!("Something with that name already exists");
            }
            Ok(s.rename(from, to).await?)
        })
    }

    /// Deletes a file, or a folder with everything in it.
    pub fn remove(&self, entry: RemoteEntry) -> impl Future<Output = Result<()>> + use<> {
        self.spawn(move |s| async move { remove(&s, &entry.path, entry.is_dir && !entry.is_link).await })
    }

    /// Copies a remote file or folder into the local directory `into`.
    pub fn download(
        &self,
        entry: RemoteEntry,
        into: PathBuf,
        progress: Arc<Progress>,
    ) -> impl Future<Output = Result<PathBuf>> + use<> {
        self.spawn(move |s| async move {
            let target = unique_local(&into, &entry.name);
            if entry.is_dir {
                let total = remote_size(&s, &entry.path).await?;
                progress.total.store(total, Ordering::Relaxed);
                download_dir(&s, &entry.path, &target, &progress).await?;
            } else {
                progress.total.store(entry.size, Ordering::Relaxed);
                download_file(&s, &entry.path, &target, &progress).await?;
            }
            Ok(target)
        })
    }

    /// Copies a local file or folder into the remote directory `into`.
    pub fn upload(
        &self,
        local: PathBuf,
        into: String,
        progress: Arc<Progress>,
    ) -> impl Future<Output = Result<String>> + use<> {
        self.spawn(move |s| async move {
            let name = local
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| anyhow!("{} has no usable name", local.display()))?
                .to_string();
            let target = join(&into, &name);
            if s.try_exists(target.clone()).await.unwrap_or(false) {
                bail!("{name} already exists here");
            }
            let total = local_size(&local)?;
            progress.total.store(total, Ordering::Relaxed);
            if local.is_dir() {
                upload_dir(&s, &local, &target, &progress).await?;
            } else {
                upload_file(&s, &local, &target, &progress).await?;
            }
            Ok(target)
        })
    }
}

async fn list(s: &SftpSession, dir: &str) -> Result<Vec<RemoteEntry>> {
    let mut entries = Vec::new();
    for entry in s.read_dir(dir).await? {
        let meta = entry.metadata();
        let name = entry.file_name().to_string();
        let path = join(dir, &name);
        let is_link = meta.is_symlink();
        let mut is_dir = meta.is_dir();
        let mut size = meta.size.unwrap_or(0);
        if is_link && let Ok(target) = s.metadata(path.clone()).await {
            is_dir = target.is_dir();
            size = target.size.unwrap_or(0);
        }
        entries.push(RemoteEntry {
            name,
            path,
            is_dir,
            is_link,
            size,
            modified: meta.mtime,
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

fn remove<'a>(
    s: &'a SftpSession,
    path: &'a str,
    is_dir: bool,
) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        if !is_dir {
            return Ok(s.remove_file(path).await?);
        }
        for entry in s.read_dir(path).await? {
            let child = join(path, &entry.file_name().to_string());
            let meta = entry.metadata();
            remove(s, &child, meta.is_dir() && !meta.is_symlink()).await?;
        }
        Ok(s.remove_dir(path).await?)
    })
}

fn remote_size<'a>(
    s: &'a SftpSession,
    path: &'a str,
) -> std::pin::Pin<Box<dyn Future<Output = Result<u64>> + Send + 'a>> {
    Box::pin(async move {
        let mut total = 0;
        for entry in s.read_dir(path).await? {
            let meta = entry.metadata();
            if meta.is_dir() {
                total += remote_size(s, &join(path, &entry.file_name().to_string())).await?;
            } else if !meta.is_symlink() {
                total += meta.size.unwrap_or(0);
            }
        }
        Ok(total)
    })
}

async fn download_file(s: &SftpSession, remote: &str, local: &Path, progress: &Progress) -> Result<()> {
    let mut file = s.open(remote).await.with_context(|| format!("Opening {remote}"))?;
    let partial = local.with_extension(match local.extension() {
        Some(ext) => format!("{}.part", ext.to_string_lossy()),
        None => "part".into(),
    });
    let mut out = tokio::fs::File::create(&partial)
        .await
        .with_context(|| format!("Creating {}", partial.display()))?;
    let mut buf = vec![0u8; CHUNK];
    let result: Result<()> = async {
        loop {
            progress.check()?;
            let n = file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).await?;
            progress.done.fetch_add(n as u64, Ordering::Relaxed);
        }
        out.flush().await?;
        Ok(())
    }
    .await;
    match result {
        Ok(()) => {
            tokio::fs::rename(&partial, local).await?;
            Ok(())
        }
        Err(err) => {
            let _ = tokio::fs::remove_file(&partial).await;
            Err(err)
        }
    }
}

fn download_dir<'a>(
    s: &'a SftpSession,
    remote: &'a str,
    local: &'a Path,
    progress: &'a Progress,
) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        tokio::fs::create_dir_all(local).await?;
        for entry in s.read_dir(remote).await? {
            progress.check()?;
            let name = entry.file_name().to_string();
            if name.contains('/') || name == "." || name == ".." {
                continue;
            }
            let child_remote = join(remote, &name);
            let child_local = local.join(&name);
            let meta = entry.metadata();
            if meta.is_symlink() {
                continue;
            } else if meta.is_dir() {
                download_dir(s, &child_remote, &child_local, progress).await?;
            } else {
                download_file(s, &child_remote, &child_local, progress).await?;
            }
        }
        Ok(())
    })
}

async fn upload_file(s: &SftpSession, local: &Path, remote: &str, progress: &Progress) -> Result<()> {
    let mut input = tokio::fs::File::open(local)
        .await
        .with_context(|| format!("Opening {}", local.display()))?;
    let mut file = s
        .open_with_flags(
            remote,
            OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE | OpenFlags::EXCLUDE,
        )
        .await
        .with_context(|| format!("Creating {remote}"))?;
    let mut buf = vec![0u8; CHUNK];
    let result: Result<()> = async {
        loop {
            progress.check()?;
            let n = input.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).await?;
            progress.done.fetch_add(n as u64, Ordering::Relaxed);
        }
        file.shutdown().await?;
        Ok(())
    }
    .await;
    if result.is_err() {
        drop(file);
        let _ = s.remove_file(remote).await;
    }
    result
}

fn upload_dir<'a>(
    s: &'a SftpSession,
    local: &'a Path,
    remote: &'a str,
    progress: &'a Progress,
) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        s.create_dir(remote).await.with_context(|| format!("Creating {remote}"))?;
        for entry in std::fs::read_dir(local)?.flatten() {
            progress.check()?;
            let Some(name) = entry.file_name().to_str().map(String::from) else {
                continue;
            };
            let kind = entry.file_type()?;
            let child_remote = join(remote, &name);
            if kind.is_dir() {
                upload_dir(s, &entry.path(), &child_remote, progress).await?;
            } else if kind.is_file() {
                upload_file(s, &entry.path(), &child_remote, progress).await?;
            }
        }
        Ok(())
    })
}

fn local_size(path: &Path) -> Result<u64> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_dir() {
        let mut total = 0;
        for entry in std::fs::read_dir(path)?.flatten() {
            total += local_size(&entry.path()).unwrap_or(0);
        }
        Ok(total)
    } else if meta.is_file() {
        Ok(meta.len())
    } else {
        Ok(0)
    }
}

/// `dir/name`, or `dir/name (1)` and so on when that is taken.
fn unique_local(dir: &Path, name: &str) -> PathBuf {
    let name = name.replace('/', "_");
    let first = dir.join(&name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (name.clone(), String::new()),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(join("/", "etc"), "/etc");
        assert_eq!(join("/home/me", "a.txt"), "/home/me/a.txt");
        assert_eq!(parent("/home/me"), Some("/home".into()));
        assert_eq!(parent("/home"), Some("/".into()));
        assert_eq!(parent("/"), None);
    }

    #[test]
    fn unique_names() {
        let dir = std::env::temp_dir().join(format!("tern-sftp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "").unwrap();
        std::fs::write(dir.join("a (1).txt"), "").unwrap();
        assert_eq!(unique_local(&dir, "a.txt"), dir.join("a (2).txt"));
        assert_eq!(unique_local(&dir, "b"), dir.join("b"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
