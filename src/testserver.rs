//! An in-process SSH and SFTP server for end-to-end tests that need no system sshd.
//!
//! It accepts one public key, runs exec requests with `sh -c` and a temporary `$HOME`,
//! and serves SFTP from a temporary directory, which appears to clients as `/`.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use russh::keys::PublicKey;
use russh::server::{Auth, Msg, Server as _, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, Pty};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version,
};
use russh_sftp::protocol::{SftpHandle, SftpString};
use tokio::sync::Mutex;

use crate::ssh::runtime;

/// A running test server. `root` is what SFTP clients see as `/`; `home` is `/home/tester`.
pub struct TestServer {
    pub port: u16,
    pub root: PathBuf,
    pub home: PathBuf,
}

pub fn start(allowed: PublicKey) -> TestServer {
    let root = std::env::temp_dir().join(format!(
        "tern-testserver-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let home = root.join("home/tester");
    fs::create_dir_all(&home).unwrap();

    let config = Arc::new(russh::server::Config {
        keys: vec![
            russh::keys::PrivateKey::random(&mut rand10::rng(), russh::keys::Algorithm::Ed25519)
                .unwrap(),
        ],
        auth_rejection_time: std::time::Duration::from_millis(10),
        auth_rejection_time_initial: Some(std::time::Duration::from_millis(0)),
        ..Default::default()
    });
    let listener = runtime()
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut server = Server {
        allowed,
        root: root.clone(),
        home: home.clone(),
    };
    runtime().spawn(async move {
        let _ = server.run_on_socket(config, &listener).await;
    });
    TestServer { port, root, home }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[derive(Clone)]
struct Server {
    allowed: PublicKey,
    root: PathBuf,
    home: PathBuf,
}

impl russh::server::Server for Server {
    type Handler = Connection;

    fn new_client(&mut self, _: Option<SocketAddr>) -> Connection {
        Connection {
            server: self.clone(),
            channels: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

struct Connection {
    server: Server,
    channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
}

impl russh::server::Handler for Connection {
    type Error = anyhow::Error;

    async fn auth_publickey(&mut self, _: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        Ok(if key.public_key.key_data() == self.server.allowed.key_data() {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: russh::server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.lock().await.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    /// Local and dynamic forwarding: connect onward and pipe.
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: russh::server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        match tokio::net::TcpStream::connect((host, port as u16)).await {
            Ok(mut target) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut target, &mut stream).await;
                });
            }
            Err(_) => reply.reject(russh::ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }

    /// Remote forwarding: listen, and send each connection back over the session.
    async fn tcpip_forward(&mut self, address: &str, port: &mut u32, session: &mut Session) -> Result<bool, Self::Error> {
        let address = if address == "localhost" { "127.0.0.1" } else { address };
        let listener = tokio::net::TcpListener::bind((address, *port as u16)).await?;
        *port = listener.local_addr()?.port() as u32;
        let (bound, handle) = (*port, session.handle());
        tokio::spawn(async move {
            while let Ok((mut stream, peer)) = listener.accept().await {
                let Ok(channel) = handle
                    .channel_open_forwarded_tcpip("127.0.0.1", bound, peer.ip().to_string(), peer.port() as u32)
                    .await
                else {
                    break;
                };
                tokio::spawn(async move {
                    let mut remote = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut remote).await;
                });
            }
        });
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(&mut self, channel: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        session.data(channel, &b"welcome to the test server\r\n"[..])?;
        Ok(())
    }

    /// Shell input: `exit` ends the shell properly, `drop` cuts the connection the way a
    /// dead network would, with no exit status and no channel close.
    async fn data(&mut self, channel: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        let text = String::from_utf8_lossy(data);
        if text.contains("exit") {
            session.exit_status_request(channel, 0)?;
            session.eof(channel)?;
            session.close(channel)?;
        } else if text.contains("drop") {
            session.disconnect(russh::Disconnect::ConnectionLost, "test", "en")?;
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let command = String::from_utf8_lossy(data).into_owned();
        let home = self.server.home.clone();
        let output = tokio::task::spawn_blocking(move || {
            std::process::Command::new("sh")
                .arg("-c")
                .arg(command)
                .env("HOME", home)
                .output()
        })
        .await??;
        let mut out = output.stdout;
        out.extend_from_slice(&output.stderr);
        session.data(channel, out)?;
        session.exit_status_request(channel, output.status.code().unwrap_or(1) as u32)?;
        session.eof(channel)?;
        session.close(channel)?;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(chan) = self.channels.lock().await.remove(&channel) else {
            session.channel_failure(channel)?;
            return Ok(());
        };
        if name != "sftp" {
            session.channel_failure(channel)?;
            return Ok(());
        }
        session.channel_success(channel)?;
        let handler = Sftp {
            root: self.server.root.clone(),
            home: "/home/tester".into(),
            handles: HashMap::new(),
            next: 0,
        };
        tokio::spawn(russh_sftp::server::run(chan.into_stream(), handler));
        Ok(())
    }
}

enum Open {
    Dir(Option<Vec<File>>),
    File(fs::File),
}

struct Sftp {
    root: PathBuf,
    home: String,
    handles: HashMap<Vec<u8>, Open>,
    next: u64,
}

fn status(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".into(),
        language_tag: "en-US".into(),
    }
}

fn io_err(err: std::io::Error) -> StatusCode {
    match err.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

impl Sftp {
    fn local(&self, path: &SftpString) -> Result<PathBuf, StatusCode> {
        let path = path.to_string();
        let absolute = if path.starts_with('/') {
            path
        } else {
            format!("{}/{}", self.home, path)
        };
        let mut out = self.root.clone();
        for part in Path::new(&absolute).components() {
            match part {
                std::path::Component::Normal(p) => out.push(p),
                std::path::Component::ParentDir => return Err(StatusCode::PermissionDenied),
                _ => {}
            }
        }
        Ok(out)
    }

    fn handle(&mut self, open: Open) -> SftpHandle {
        self.next += 1;
        let key = self.next.to_string().into_bytes();
        self.handles.insert(key.clone(), open);
        SftpHandle::from(key)
    }
}

impl russh_sftp::server::Handler for Sftp {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let path = path.to_string();
        let resolved = if path == "." || path.is_empty() {
            self.home.clone()
        } else {
            path
        };
        Ok(Name {
            id,
            files: vec![File::dummy(resolved)],
        })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let dir = self.local(&path)?;
        let mut files = Vec::new();
        for entry in fs::read_dir(&dir).map_err(io_err)?.flatten() {
            let meta = fs::symlink_metadata(entry.path()).map_err(io_err)?;
            files.push(File::new(
                entry.file_name().to_string_lossy().into_owned(),
                FileAttributes::from(&meta),
            ));
        }
        Ok(Handle {
            id,
            handle: self.handle(Open::Dir(Some(files))),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        match self.handles.get_mut(handle.as_bytes()) {
            Some(Open::Dir(files)) => match files.take() {
                Some(files) => Ok(Name { id, files }),
                None => Err(StatusCode::Eof),
            },
            _ => Err(StatusCode::Failure),
        }
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let path = self.local(&filename)?;
        let file = fs::OpenOptions::from(flags).open(path).map_err(io_err)?;
        Ok(Handle {
            id,
            handle: self.handle(Open::File(file)),
        })
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Result<Data, Self::Error> {
        let Some(Open::File(file)) = self.handles.get_mut(handle.as_bytes()) else {
            return Err(StatusCode::Failure);
        };
        file.seek(SeekFrom::Start(offset)).map_err(io_err)?;
        let mut data = vec![0; len as usize];
        let n = file.read(&mut data).map_err(io_err)?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(n);
        Ok(Data { id, data })
    }

    async fn write(&mut self, id: u32, handle: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, Self::Error> {
        let Some(Open::File(file)) = self.handles.get_mut(handle.as_bytes()) else {
            return Err(StatusCode::Failure);
        };
        file.seek(SeekFrom::Start(offset)).map_err(io_err)?;
        file.write_all(&data).map_err(io_err)?;
        Ok(status(id))
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.handles.remove(handle.as_bytes());
        Ok(status(id))
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let meta = fs::metadata(self.local(&path)?).map_err(io_err)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&meta),
        })
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let meta = fs::symlink_metadata(self.local(&path)?).map_err(io_err)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&meta),
        })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let Some(Open::File(file)) = self.handles.get(handle.as_bytes()) else {
            return Err(StatusCode::Failure);
        };
        let meta = file.metadata().map_err(io_err)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&meta),
        })
    }

    async fn mkdir(&mut self, id: u32, path: SftpString, _: FileAttributes) -> Result<Status, Self::Error> {
        fs::create_dir(self.local(&path)?).map_err(io_err)?;
        Ok(status(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        fs::remove_dir(self.local(&path)?).map_err(io_err)?;
        Ok(status(id))
    }

    async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        fs::remove_file(self.local(&path)?).map_err(io_err)?;
        Ok(status(id))
    }

    async fn rename(&mut self, id: u32, from: SftpString, to: SftpString) -> Result<Status, Self::Error> {
        fs::rename(self.local(&from)?, self.local(&to)?).map_err(io_err)?;
        Ok(status(id))
    }

    async fn setstat(&mut self, id: u32, path: SftpString, attrs: FileAttributes) -> Result<Status, Self::Error> {
        use std::os::unix::fs::PermissionsExt;
        if let Some(mode) = attrs.permissions {
            let perms = fs::Permissions::from_mode(mode & 0o7777);
            fs::set_permissions(self.local(&path)?, perms).map_err(io_err)?;
        }
        Ok(status(id))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::keys::{self, KeyType};
    use crate::sftp::{Conflict, FileEntry, Progress};
    use crate::ssh::{Command, Event, PtySize, Session};
    use crate::vault::{Auth, Host, VaultData};

    fn wait(session: &Session, mut on_event: impl FnMut(Event) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        runtime().block_on(async {
            loop {
                match tokio::time::timeout_at(deadline.into(), session.events.recv()).await {
                    Ok(Ok(event)) => {
                        if on_event(event) {
                            return;
                        }
                    }
                    Ok(Err(_)) => panic!("session ended early"),
                    Err(_) => panic!("timed out waiting for the session"),
                }
            }
        });
    }

    /// Points XDG_DATA_HOME at a throwaway directory, once for the whole test run, so
    /// trusted host keys never land in the real profile.
    fn isolate_data_home() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let dir = std::env::temp_dir().join(format!("tern-e2e-data-{}", std::process::id()));
            // SAFETY: runs once, before any test in this module touches the environment;
            // the other tests in the crate do not read XDG_DATA_HOME.
            unsafe { std::env::set_var("XDG_DATA_HOME", dir) };
        });
    }

    fn block<T>(f: impl std::future::Future<Output = anyhow::Result<T>>) -> T {
        runtime().block_on(f).unwrap()
    }

    /// Connects with a keychain key, then exercises OS detection, key installation and
    /// every SFTP operation the file panel uses, against a real SSH implementation.
    #[test]
    fn keychain_login_sftp_and_key_install() {
        isolate_data_home();

        let login = keys::generate(KeyType::Ed25519, "tern-test").unwrap();
        let entry = keys::entry("test key", &login).unwrap();
        let server = start(login.public_key().clone());

        let mut data = VaultData::default();
        let host = Host {
            id: uuid::Uuid::new_v4(),
            label: "test".into(),
            group: String::new(),
            hostname: "127.0.0.1".into(),
            port: server.port,
            username: "tester".into(),
            auth: Auth::Keychain { key: entry.id },
            identity: None,
            os: None,
            last_connected: None,
        };
        data.keys.push(entry);
        let credentials = data.credentials(&host);
        let size = PtySize { cols: 80, rows: 24, width: 640, height: 384 };
        let session = crate::ssh::connect(host, credentials, size);

        // Log in, trust the host key, and see the shell's greeting.
        let mut output = String::new();
        wait(&session, |event| match event {
            Event::HostKeyUnknown(q) => {
                q.answer(true);
                false
            }
            Event::Prompt(_) => panic!("a keychain key must not prompt"),
            Event::Closed(reason) => panic!("closed: {reason:?}"),
            Event::Output(bytes) => {
                output.push_str(&String::from_utf8_lossy(&bytes));
                output.contains("welcome")
            }
            _ => false,
        });

        // Install a second key twice: added, then recognised as present.
        let other = keys::generate(KeyType::Ed25519, "second; rm -rf ~").unwrap();
        let other_public = other.public_key().to_openssh().unwrap();
        let mut notices = Vec::new();
        let mut system = None;
        session.send(Command::InstallKey(other_public.clone()));
        session.send(Command::InstallKey(other_public.clone()));
        wait(&session, |event| {
            match event {
                Event::Notice { ok, text } => notices.push((ok, text)),
                Event::System(slug) => system = Some(slug),
                Event::Closed(reason) => panic!("closed: {reason:?}"),
                _ => {}
            }
            notices.len() == 2
        });
        assert!(notices[0].0 && notices[0].1.contains("added"), "{notices:?}");
        assert!(notices[1].0 && notices[1].1.contains("already"), "{notices:?}");
        let authorized = fs::read_to_string(server.home.join(".ssh/authorized_keys")).unwrap();
        assert_eq!(authorized.lines().count(), 1, "{authorized}");
        let key_part: Vec<_> = other_public.split(' ').take(2).collect();
        assert!(authorized.starts_with(&key_part.join(" ")));
        assert!(!authorized.contains(';'), "comment was not sanitised: {authorized}");
        assert!(server.home.exists(), "the comment must never be executed");

        // OS detection runs on its own channel; on a Linux test machine it finds something.
        if system.is_none() {
            wait(&session, |event| {
                if let Event::System(slug) = event {
                    system = Some(slug);
                }
                system.is_some()
            });
        }
        assert!(system.is_some());

        // SFTP.
        session.send(Command::OpenSftp);
        let mut sftp = None;
        wait(&session, |event| {
            if let Event::Sftp(result) = event {
                sftp = Some(result.expect("SFTP should open"));
                return true;
            }
            false
        });
        let sftp = sftp.unwrap();
        let home = block(sftp.home());
        assert_eq!(home, "/home/tester");

        // Upload a folder tree, including a file larger than one transfer chunk.
        let local = std::env::temp_dir().join(format!("tern-e2e-local-{}", std::process::id()));
        let _ = fs::remove_dir_all(&local);
        let tree = local.join("project");
        fs::create_dir_all(tree.join("src")).unwrap();
        fs::write(tree.join("README.md"), "hello").unwrap();
        let big: Vec<u8> = (0..1_500_000u32).map(|i| (i * 31 % 251) as u8).collect();
        fs::write(tree.join("src/data.bin"), &big).unwrap();

        let progress = std::sync::Arc::new(Progress::default());
        let uploaded = block(sftp.upload(tree.clone(), home.clone(), Conflict::Fail, progress.clone()));
        assert_eq!(uploaded, "/home/tester/project");
        assert_eq!(progress.total.load(Ordering::Relaxed), 1_500_005);
        assert_eq!(progress.done.load(Ordering::Relaxed), 1_500_005);
        assert_eq!(fs::read(server.home.join("project/src/data.bin")).unwrap(), big);
        // Uploading again must not overwrite what is there.
        let again = runtime().block_on(sftp.upload(tree.clone(), home.clone(), Conflict::Fail, progress.clone()));
        assert!(again.unwrap_err().to_string().contains("already exists"));
        // Keep Both picks a new name; Replace overwrites files and keeps their mode.
        let kept = block(sftp.upload(tree.clone(), home.clone(), Conflict::KeepBoth, Default::default()));
        assert_eq!(kept, "/home/tester/project (1)");
        block(sftp.remove(listing_entry(&block(sftp.list(home.clone())), "project (1)")));
        block(sftp.chmod("/home/tester/project/README.md".into(), 0o640));
        fs::write(tree.join("README.md"), "hello again").unwrap();
        let readme = tree.join("README.md");
        block(sftp.upload(readme.clone(), "/home/tester/project".into(), Conflict::Replace, Default::default()));
        assert_eq!(fs::read_to_string(server.home.join("project/README.md")).unwrap(), "hello again");
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(server.home.join("project/README.md")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o640);
        }
        assert!(!server.home.join("project/.README.md.tern-upload").exists());
        // Read and save in place, as the editor does.
        let text = block(sftp.read("/home/tester/project/README.md".into(), 1 << 20));
        assert_eq!(text, b"hello again");
        block(sftp.save("/home/tester/project/README.md".into(), b"hello".to_vec()));
        assert_eq!(fs::read_to_string(server.home.join("project/README.md")).unwrap(), "hello");
        // Duplicate makes a copy beside the original.
        let readme_entry = listing_entry(&block(sftp.list("/home/tester/project".into())), "README.md");
        let copy = block(sftp.duplicate(readme_entry));
        assert_eq!(copy, "/home/tester/project/README copy.md");
        block(sftp.remove(listing_entry(&block(sftp.list("/home/tester/project".into())), "README copy.md")));

        // Listing: folders first, sizes reported.
        let listing = block(sftp.list("/home/tester/project".into()));
        let names: Vec<_> = listing.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["src", "README.md"]);
        assert!(listing[0].is_dir);
        assert_eq!(listing[1].size, 5);

        // Rename, then refuse to rename over an existing name.
        block(sftp.rename("/home/tester/project/README.md".into(), "/home/tester/project/NOTES.md".into()));
        assert!(server.home.join("project/NOTES.md").exists());
        block(sftp.mkdir("/home/tester/project/docs".into()));
        assert!(runtime()
            .block_on(sftp.rename("/home/tester/project/NOTES.md".into(), "/home/tester/project/docs".into()))
            .is_err());

        // Download the whole folder back and compare.
        let downloads = local.join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        let folder = listing_entry(&block(sftp.list(home.clone())), "project");
        let progress = std::sync::Arc::new(Progress::default());
        let saved = block(sftp.download(folder.clone(), downloads.clone(), Conflict::Fail, progress.clone()));
        assert_eq!(saved, downloads.join("project"));
        assert_eq!(fs::read(saved.join("src/data.bin")).unwrap(), big);
        assert_eq!(fs::read_to_string(saved.join("NOTES.md")).unwrap(), "hello");
        assert!(saved.join("docs").is_dir());
        // Downloading again refuses, or keeps both when asked.
        assert!(runtime().block_on(sftp.download(folder.clone(), downloads.clone(), Conflict::Fail, Default::default())).is_err());
        let again = block(sftp.download(folder.clone(), downloads.clone(), Conflict::KeepBoth, Default::default()));
        assert_eq!(again, downloads.join("project (1)"));

        // A cancelled download leaves no partial file behind.
        let file = listing_entry(&block(sftp.list("/home/tester/project/src".into())), "data.bin");
        let cancelled = std::sync::Arc::new(Progress::default());
        cancelled.cancelled.store(true, Ordering::Relaxed);
        assert!(runtime().block_on(sftp.download(file, downloads.clone(), Conflict::Fail, cancelled)).is_err());
        assert!(!downloads.join("data.bin").exists());
        assert!(!downloads.join("data.bin.part").exists());

        // Recursive delete.
        block(sftp.remove(folder));
        assert!(!server.home.join("project").exists());

        drop(session);
        let _ = fs::remove_dir_all(&local);
    }

    /// A dropped connection must be reported as lost (so the UI reconnects), a normal
    /// `exit` as closed, and a reconnect with the same credentials must work.
    #[test]
    fn lost_connections_are_told_apart_from_exits() {
        isolate_data_home();
        let login = keys::generate(KeyType::Ed25519, "").unwrap();
        let entry = keys::entry("k", &login).unwrap();
        let server = start(login.public_key().clone());
        let mut data = VaultData::default();
        let host = Host {
            id: uuid::Uuid::new_v4(),
            label: "t".into(),
            group: String::new(),
            hostname: "127.0.0.1".into(),
            port: server.port,
            username: "tester".into(),
            auth: Auth::Keychain { key: entry.id },
            identity: None,
            os: None,
            last_connected: None,
        };
        data.keys.push(entry);
        let size = PtySize { cols: 80, rows: 24, width: 640, height: 384 };

        let run = |input: &'static [u8]| {
            let session = crate::ssh::connect(host.clone(), data.credentials(&host), size);
            let writer = session.writer();
            let mut end = None;
            wait(&session, |event| match event {
                Event::HostKeyUnknown(q) => {
                    q.answer(true);
                    false
                }
                Event::Connected => {
                    writer.input(input.to_vec());
                    false
                }
                Event::Lost(reason) => {
                    end = Some(Err(reason));
                    true
                }
                Event::Closed(reason) => {
                    end = Some(Ok(reason));
                    true
                }
                _ => false,
            });
            end.unwrap()
        };

        let dropped = run(b"drop\n");
        assert!(matches!(&dropped, Err(r) if r.contains("lost")), "{dropped:?}");
        // Reconnecting works, and a deliberate exit is not treated as a drop.
        assert_eq!(run(b"exit\n"), Ok(None));
    }

    /// A TCP server that echoes back whatever it gets. Returns its port.
    fn echo_server() -> u16 {
        let listener = runtime().block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        runtime().spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (mut r, mut w) = stream.split();
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                });
            }
        });
        port
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    /// Sends a line through `port` and expects it back from the echo server.
    async fn round_trip(port: u16, socks_to: Option<u16>) -> anyhow::Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        if let Some(target) = socks_to {
            stream.write_all(&[5, 1, 0]).await?;
            let mut reply = [0u8; 2];
            stream.read_exact(&mut reply).await?;
            let mut request = vec![5, 1, 0, 1, 127, 0, 0, 1];
            request.extend_from_slice(&target.to_be_bytes());
            stream.write_all(&request).await?;
            let mut reply = [0u8; 10];
            stream.read_exact(&mut reply).await?;
            anyhow::ensure!(reply[1] == 0, "SOCKS request refused: {}", reply[1]);
        }
        stream.write_all(b"hello through the tunnel\n").await?;
        let mut back = [0u8; 25];
        stream.read_exact(&mut back).await?;
        anyhow::ensure!(&back == b"hello through the tunnel\n", "got {:?}", String::from_utf8_lossy(&back));
        Ok(())
    }

    /// Local, remote and dynamic forwards each carry a connection end to end.
    #[test]
    fn port_forwards_carry_traffic() {
        use crate::vault::{Forward, ForwardKind};
        isolate_data_home();
        let login = keys::generate(KeyType::Ed25519, "").unwrap();
        let entry = keys::entry("k", &login).unwrap();
        let server = start(login.public_key().clone());
        let mut data = VaultData::default();
        let host = Host {
            id: uuid::Uuid::new_v4(),
            label: "t".into(),
            group: String::new(),
            hostname: "127.0.0.1".into(),
            port: server.port,
            username: "tester".into(),
            auth: Auth::Keychain { key: entry.id },
            identity: None,
            os: None,
            last_connected: None,
        };
        data.keys.push(entry);
        let echo = echo_server();

        for kind in [ForwardKind::Local, ForwardKind::Remote, ForwardKind::Dynamic] {
            let listen = free_port();
            let forward = Forward {
                id: uuid::Uuid::new_v4(),
                name: format!("{kind:?}"),
                kind,
                host: host.id,
                listen_host: "localhost".into(),
                listen_port: listen,
                target_host: "127.0.0.1".into(),
                target_port: echo,
                auto_start: false,
                allow_lan: false,
            };
            let running = crate::forward::start(host.clone(), data.credentials(&host), forward);
            wait(&running.session, |event| match event {
                Event::HostKeyUnknown(q) => {
                    q.answer(true);
                    false
                }
                Event::Connected => true,
                Event::Closed(reason) => panic!("{kind:?} forward failed: {reason:?}"),
                _ => false,
            });
            let socks = (kind == ForwardKind::Dynamic).then_some(echo);
            runtime()
                .block_on(round_trip(listen, socks))
                .unwrap_or_else(|e| panic!("{kind:?} forward: {e:#}"));
            // A second connection works too, and the port is free again once stopped.
            runtime().block_on(round_trip(listen, socks)).unwrap();
            drop(running);
        }

        // A port that is already taken fails right away, before signing in.
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let forward = Forward {
            id: uuid::Uuid::new_v4(),
            name: "taken".into(),
            kind: ForwardKind::Local,
            host: host.id,
            listen_host: "localhost".into(),
            listen_port: taken.local_addr().unwrap().port(),
            target_host: "127.0.0.1".into(),
            target_port: echo,
            auto_start: false,
            allow_lan: false,
        };
        let running = crate::forward::start(host.clone(), data.credentials(&host), forward);
        let mut reason = None;
        wait(&running.session, |event| match event {
            Event::Closed(r) => {
                reason = r;
                true
            }
            _ => false,
        });
        assert!(reason.unwrap_or_default().contains("already in use"));
    }

    fn listing_entry(entries: &[FileEntry], name: &str) -> FileEntry {
        entries.iter().find(|e| e.name == name).unwrap().clone()
    }
}
