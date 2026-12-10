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

/// A file or folder, on the server or on this computer.
#[derive(Clone, Debug, PartialEq)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    /// Unix seconds.
    pub modified: Option<u64>,
    /// Unix mode bits, file type included.
    pub permissions: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
}

/// What to do when the target of a transfer already exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// Refuse, so nothing is overwritten by accident.
    Fail,
    /// Overwrite files; merge folders.
    Replace,
    /// Pick a free name like `name (1).ext`.
    KeepBoth,
}

/// `ls -l` style permissions, such as `drwxr-x---`.
pub fn mode_string(mode: u32, is_dir: bool, is_link: bool) -> String {
    let mut out = String::with_capacity(10);
    out.push(if is_link {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    });
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 7;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    out
}

/// Shared progress of one transfer. Byte counts include every file of a folder.
#[derive(Default)]
pub struct Progress {
    pub total: AtomicU64,
    pub done: AtomicU64,
    pub cancelled: AtomicBool,
    pub paused: AtomicBool,
}

impl Progress {
    pub fn fraction(&self) -> f32 {
        let total = self.total.load(Ordering::Relaxed);
        if total == 0 {
            return 0.;
        }
        (self.done.load(Ordering::Relaxed) as f64 / total as f64).min(1.) as f32
    }

    /// Fails once cancelled, and waits while paused.
    async fn check(&self) -> Result<()> {
        loop {
            if self.cancelled.load(Ordering::Relaxed) {
                bail!("Cancelled");
            }
            if !self.paused.load(Ordering::Relaxed) {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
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

    pub fn list(&self, dir: String) -> impl Future<Output = Result<Vec<FileEntry>>> + use<> {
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
    pub fn remove(&self, entry: FileEntry) -> impl Future<Output = Result<()>> + use<> {
        self.spawn(move |s| async move { remove(&s, &entry.path, entry.is_dir && !entry.is_link).await })
    }

    /// Changes the permission bits of a file or folder.
    pub fn chmod(&self, path: String, mode: u32) -> impl Future<Output = Result<()>> + use<> {
        self.spawn(move |s| async move {
            let current = s.metadata(path.clone()).await?;
            let kind = current.permissions.unwrap_or(0) & !0o7777;
            let attrs = russh_sftp::protocol::FileAttributes {
                permissions: Some(kind | (mode & 0o7777)),
                ..russh_sftp::protocol::FileAttributes::empty()
            };
            Ok(s.set_metadata(path, attrs).await?)
        })
    }

    /// Copies a file or folder on the server next to itself, as `name copy`.
    pub fn duplicate(&self, entry: FileEntry) -> impl Future<Output = Result<String>> + use<> {
        self.spawn(move |s| async move {
            let dir = parent(&entry.path).unwrap_or_else(|| "/".into());
            let (stem, ext) = split_name(&entry.name, entry.is_dir);
            let mut target = join(&dir, &format!("{stem} copy{ext}"));
            let mut n = 2;
            while s.try_exists(target.clone()).await.unwrap_or(false) {
                target = join(&dir, &format!("{stem} copy {n}{ext}"));
                n += 1;
            }
            copy_remote(&s, &entry.path, &target, entry.is_dir).await?;
            Ok(target)
        })
    }

    /// Reads a whole file, refusing ones larger than `limit` bytes.
    pub fn read(&self, path: String, limit: u64) -> impl Future<Output = Result<Vec<u8>>> + use<> {
        self.spawn(move |s| async move {
            let size = s.metadata(path.clone()).await?.size.unwrap_or(0);
            if size > limit {
                bail!("This file is too large to open here ({size} bytes)");
            }
            let mut file = s.open(path).await?;
            let mut out = Vec::with_capacity(size as usize);
            file.read_to_end(&mut out).await?;
            Ok(out)
        })
    }

    /// Overwrites a file in place, so its owner and permissions stay as they are.
    pub fn save(&self, path: String, data: Vec<u8>) -> impl Future<Output = Result<()>> + use<> {
        self.spawn(move |s| async move {
            let mut file = s
                .open_with_flags(path, OpenFlags::WRITE | OpenFlags::TRUNCATE)
                .await?;
            file.write_all(&data).await?;
            file.shutdown().await?;
            Ok(())
        })
    }

    /// User and group names by id, read from the server's /etc/passwd and /etc/group.
    /// Empty when the server doesn't have them (Windows, locked-down systems).
    pub fn id_names(&self) -> impl Future<Output = Result<IdNames>> + use<> {
        self.spawn(move |s| async move {
            let mut names = IdNames::default();
            for (file, map) in [("/etc/passwd", &mut names.users), ("/etc/group", &mut names.groups)] {
                let Ok(mut f) = s.open(file).await else { continue };
                let mut text = String::new();
                if f.read_to_string(&mut text).await.is_err() {
                    continue;
                }
                *map = parse_id_file(&text);
            }
            Ok(names)
        })
    }

    /// Copies a remote file or folder into the local directory `into`.
    pub fn download(
        &self,
        entry: FileEntry,
        into: PathBuf,
        conflict: Conflict,
        progress: Arc<Progress>,
    ) -> impl Future<Output = Result<PathBuf>> + use<> {
        self.spawn(move |s| async move {
            let target = match conflict {
                Conflict::KeepBoth => unique_local(&into, &entry.name),
                _ => into.join(entry.name.replace('/', "_")),
            };
            if conflict == Conflict::Fail && target.exists() {
                bail!("{} already exists here", entry.name);
            }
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
        conflict: Conflict,
        progress: Arc<Progress>,
    ) -> impl Future<Output = Result<String>> + use<> {
        self.spawn(move |s| async move {
            let name = local
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| anyhow!("{} has no usable name", local.display()))?
                .to_string();
            let mut target = join(&into, &name);
            let exists = s.try_exists(target.clone()).await.unwrap_or(false);
            match conflict {
                Conflict::Fail if exists => bail!("{name} already exists here"),
                Conflict::KeepBoth if exists => {
                    let (stem, ext) = split_name(&name, local.is_dir());
                    let mut n = 1;
                    while s.try_exists(target.clone()).await.unwrap_or(false) {
                        target = join(&into, &format!("{stem} ({n}){ext}"));
                        n += 1;
                    }
                }
                _ => {}
            }
            let replace = conflict == Conflict::Replace;
            let total = local_size(&local)?;
            progress.total.store(total, Ordering::Relaxed);
            if local.is_dir() {
                upload_dir(&s, &local, &target, replace, &progress).await?;
            } else {
                upload_file(&s, &local, &target, replace, &progress).await?;
            }
            Ok(target)
        })
    }
}

#[derive(Default, Clone)]
pub struct IdNames {
    pub users: std::collections::HashMap<u32, String>,
    pub groups: std::collections::HashMap<u32, String>,
}

/// Reads `name:x:id:...` lines, as in /etc/passwd and /etc/group.
pub fn parse_id_file(text: &str) -> std::collections::HashMap<u32, String> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split(':');
            let name = parts.next()?;
            let id = parts.nth(1)?.parse().ok()?;
            Some((id, name.to_string()))
        })
        .collect()
}

impl IdNames {
    /// The names on this computer.
    pub fn local() -> Self {
        let read = |p: &str| std::fs::read_to_string(p).map(|t| parse_id_file(&t)).unwrap_or_default();
        Self {
            users: read("/etc/passwd"),
            groups: read("/etc/group"),
        }
    }
}

/// Splits `archive.tar.gz` into `archive.tar` and `.gz`; folders keep their whole name.
fn split_name(name: &str, is_dir: bool) -> (String, String) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !is_dir && !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (name.to_string(), String::new()),
    }
}

/// Lists a folder on this computer, folders first, like [`Sftp::list`].
pub fn list_local(dir: &Path) -> Result<Vec<FileEntry>> {
    use std::os::unix::fs::MetadataExt;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("Opening {}", dir.display()))?.flatten() {
        let Some(name) = entry.file_name().to_str().map(String::from) else {
            continue;
        };
        let path = entry.path();
        let Ok(link_meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let is_link = link_meta.file_type().is_symlink();
        let meta = if is_link {
            std::fs::metadata(&path).unwrap_or(link_meta)
        } else {
            link_meta
        };
        entries.push(FileEntry {
            name,
            path: path.to_string_lossy().into_owned(),
            is_dir: meta.is_dir(),
            is_link,
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified: u64::try_from(meta.mtime()).ok(),
            permissions: Some(meta.mode()),
            uid: Some(meta.uid()),
            gid: Some(meta.gid()),
        });
    }
    sort_entries(&mut entries);
    Ok(entries)
}

fn sort_entries(entries: &mut [FileEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

fn copy_remote<'a>(
    s: &'a SftpSession,
    from: &'a str,
    to: &'a str,
    is_dir: bool,
) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        if is_dir {
            s.create_dir(to).await.with_context(|| format!("Creating {to}"))?;
            for entry in s.read_dir(from).await? {
                let name = entry.file_name().to_string();
                let meta = entry.metadata();
                if meta.is_symlink() {
                    continue;
                }
                copy_remote(s, &join(from, &name), &join(to, &name), meta.is_dir()).await?;
            }
            return Ok(());
        }
        let mode = s.metadata(from).await.ok().and_then(|m| m.permissions);
        let mut input = s.open(from).await.with_context(|| format!("Opening {from}"))?;
        let mut output = s
            .open_with_flags(to, OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::EXCLUDE)
            .await
            .with_context(|| format!("Creating {to}"))?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = input.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n]).await?;
        }
        output.shutdown().await?;
        if let Some(mode) = mode {
            let attrs = russh_sftp::protocol::FileAttributes {
                permissions: Some(mode),
                ..russh_sftp::protocol::FileAttributes::empty()
            };
            let _ = s.set_metadata(to, attrs).await;
        }
        Ok(())
    })
}

async fn list(s: &SftpSession, dir: &str) -> Result<Vec<FileEntry>> {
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
        entries.push(FileEntry {
            name,
            path,
            is_dir,
            is_link,
            size: if is_dir { 0 } else { size },
            modified: meta.mtime.map(u64::from),
            permissions: meta.permissions,
            uid: meta.uid,
            gid: meta.gid,
        });
    }
    sort_entries(&mut entries);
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
            progress.check().await?;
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
            progress.check().await?;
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

/// Uploads one file. With `replace`, an existing file is only swapped out once the new
/// copy is complete, and the new copy keeps the old one's permissions.
async fn upload_file(
    s: &SftpSession,
    local: &Path,
    remote: &str,
    replace: bool,
    progress: &Progress,
) -> Result<()> {
    let existing = if replace {
        s.metadata(remote).await.ok()
    } else {
        None
    };
    if let Some(meta) = &existing
        && meta.is_dir()
    {
        bail!("{remote} is a folder");
    }
    let staging = match &existing {
        Some(_) => {
            let dir = parent(remote).unwrap_or_else(|| "/".into());
            let name = remote.rsplit('/').next().unwrap_or("file");
            join(&dir, &format!(".{name}.tern-upload"))
        }
        None => remote.to_string(),
    };
    let result = upload_bytes(s, local, &staging, progress).await;
    if result.is_err() || existing.is_none() {
        return result;
    }
    if let Some(mode) = existing.and_then(|m| m.permissions) {
        let attrs = russh_sftp::protocol::FileAttributes {
            permissions: Some(mode),
            ..russh_sftp::protocol::FileAttributes::empty()
        };
        let _ = s.set_metadata(staging.clone(), attrs).await;
    }
    if !s.posix_rename(staging.clone(), remote.to_string()).await.unwrap_or(false) {
        s.remove_file(remote).await.with_context(|| format!("Replacing {remote}"))?;
        s.rename(staging, remote.to_string()).await?;
    }
    Ok(())
}

async fn upload_bytes(s: &SftpSession, local: &Path, remote: &str, progress: &Progress) -> Result<()> {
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
            progress.check().await?;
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
    replace: bool,
    progress: &'a Progress,
) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        let merge = replace && s.metadata(remote).await.map(|m| m.is_dir()).unwrap_or(false);
        if !merge {
            s.create_dir(remote).await.with_context(|| format!("Creating {remote}"))?;
        }
        for entry in std::fs::read_dir(local)?.flatten() {
            progress.check().await?;
            let Some(name) = entry.file_name().to_str().map(String::from) else {
                continue;
            };
            let kind = entry.file_type()?;
            let child_remote = join(remote, &name);
            if kind.is_dir() {
                upload_dir(s, &entry.path(), &child_remote, replace, progress).await?;
            } else if kind.is_file() {
                upload_file(s, &entry.path(), &child_remote, replace, progress).await?;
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
    fn modes_read_like_ls() {
        assert_eq!(mode_string(0o750, true, false), "drwxr-x---");
        assert_eq!(mode_string(0o100640, false, false), "-rw-r-----");
        assert_eq!(split_name("a.tar.gz", false), ("a.tar".into(), ".gz".into()));
        assert_eq!(split_name("v1.2", true), ("v1.2".into(), String::new()));
        let ids = parse_id_file("root:x:0:0:root:/root:/bin/sh\nbackup:x:34:34::/var:/usr/sbin/nologin\n# junk\n");
        assert_eq!(ids.get(&34).map(String::as_str), Some("backup"));
        assert_eq!(ids.len(), 2);
    }

    #[test]
    fn local_listing_puts_folders_first() {
        let dir = std::env::temp_dir().join(format!("tern-list-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("zeta")).unwrap();
        std::fs::write(dir.join("Alpha.txt"), "hi").unwrap();
        let names: Vec<_> = list_local(&dir).unwrap().into_iter().map(|e| (e.name, e.size)).collect();
        assert_eq!(names, vec![("zeta".into(), 0), ("Alpha.txt".into(), 2)]);
        std::fs::remove_dir_all(dir).unwrap();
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
