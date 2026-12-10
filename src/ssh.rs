//! SSH sessions. Each session runs as a task on a private tokio runtime and talks to the
//! UI over channels: [`Event`]s flow out, [`Command`]s flow in.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use russh::client::{self, KeyboardInteractiveAuthResponse};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::keys::{self, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, Disconnect, MethodKind, MethodSet};
use tokio::sync::{mpsc, oneshot};
#[cfg(test)]
use zeroize::Zeroizing;

use crate::known_hosts::{self, HostKeyStatus};
use crate::os;
use crate::sftp::Sftp;
use crate::vault::{Credentials, Host, ResolvedAuth, Secret};

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("tern-ssh")
            .enable_all()
            .build()
            .expect("failed to start the network runtime")
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
    pub width: u16,
    pub height: u16,
}

pub enum Command {
    Input(Vec<u8>),
    Resize(PtySize),
    /// Open an SFTP channel on this connection; answered with [`Event::Sftp`].
    OpenSftp,
    /// Add a public key to the server's authorized_keys; answered with [`Event::Notice`].
    InstallKey(String),
    Close,
}

pub enum Event {
    Status(String),
    HostKeyUnknown(HostKeyQuestion),
    HostKeyChanged {
        algorithm: String,
        fingerprint: String,
        file: PathBuf,
        line: usize,
    },
    Prompt(Prompt),
    Connected,
    /// The remote operating system, as an [`crate::os`] slug.
    System(&'static str),
    Output(Vec<u8>),
    Sftp(Result<Sftp, String>),
    /// The outcome of a background task, for a short message to the user.
    Notice {
        ok: bool,
        text: String,
    },
    Closed(Option<String>),
    /// The connection dropped while the shell was running (network change, sleep, a
    /// server that went away). Unlike [`Event::Closed`], nobody asked for this, so the
    /// UI reconnects.
    Lost(String),
}

/// Marks an error as a dropped connection rather than a deliberate end.
#[derive(Debug)]
pub(crate) struct ConnectionLost(pub(crate) String);

impl std::fmt::Display for ConnectionLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConnectionLost {}

pub(crate) fn lost(reason: &str) -> anyhow::Error {
    anyhow::Error::new(ConnectionLost(reason.to_string()))
}

pub struct HostKeyQuestion {
    pub algorithm: String,
    pub fingerprint: String,
    reply: oneshot::Sender<bool>,
}

impl HostKeyQuestion {
    pub fn answer(self, trust: bool) {
        let _ = self.reply.send(trust);
    }
}

pub struct PromptField {
    pub label: String,
    pub echo: bool,
}

pub struct Prompt {
    pub title: String,
    pub detail: String,
    pub fields: Vec<PromptField>,
    reply: oneshot::Sender<Option<Vec<Secret>>>,
}

impl Prompt {
    pub fn answer(self, values: Option<Vec<Secret>>) {
        let _ = self.reply.send(values);
    }
}

pub struct Session {
    commands: mpsc::UnboundedSender<Command>,
    pub events: async_channel::Receiver<Event>,
}

impl Session {
    pub(crate) fn new(commands: mpsc::UnboundedSender<Command>, events: async_channel::Receiver<Event>) -> Self {
        Session { commands, events }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn writer(&self) -> Writer {
        Writer(self.commands.clone())
    }
}

#[derive(Clone)]
pub struct Writer(mpsc::UnboundedSender<Command>);

impl Writer {
    pub fn input(&self, bytes: Vec<u8>) {
        let _ = self.0.send(Command::Input(bytes));
    }

    pub fn resize(&self, size: PtySize) {
        let _ = self.0.send(Command::Resize(size));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Close);
    }
}

pub fn connect(host: Host, credentials: Credentials, size: PtySize) -> Session {
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = async_channel::bounded(256);
    runtime().spawn(async move {
        let outcome = run(&host, &credentials, size, &event_tx, command_rx).await;
        let event = match outcome {
            Ok(()) => Event::Closed(None),
            Err(err) => match err.downcast_ref::<ConnectionLost>() {
                Some(lost) => Event::Lost(lost.0.clone()),
                None => Event::Closed(Some(format!("{err:#}"))),
            },
        };
        let _ = event_tx.send(event).await;
    });
    Session {
        commands: command_tx,
        events: event_rx,
    }
}

pub(crate) type Events = async_channel::Sender<Event>;

/// Where connections that the server forwards to us (remote forwarding) should go, by
/// the port the server listens on.
pub(crate) type RemoteTargets = Arc<Mutex<std::collections::HashMap<u32, (String, u16)>>>;

pub(crate) struct Client {
    host: String,
    port: u16,
    events: Events,
    rejected: Arc<Mutex<Option<String>>>,
    remote_targets: RemoteTargets,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let target = self.remote_targets.lock().unwrap().get(&connected_port).cloned();
        let Some((host, port)) = target else {
            reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            match tokio::net::TcpStream::connect((host.as_str(), port)).await {
                Ok(mut local) => {
                    let _ = local.set_nodelay(true);
                    let mut remote = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                }
                Err(err) => log::info!("Forwarded connection to {host}:{port} failed: {err}"),
            }
        });
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            *self.rejected.lock().unwrap() = Some("Host certificates are not supported yet".into());
            return Ok(false);
        };
        let algorithm = key.algorithm().to_string();
        let fingerprint = known_hosts::fingerprint(key);

        match known_hosts::check(&self.host, self.port, key) {
            HostKeyStatus::Trusted => Ok(true),
            HostKeyStatus::Changed { file, line } => {
                *self.rejected.lock().unwrap() =
                    Some("The host key has changed. Connection refused.".into());
                let _ = self
                    .events
                    .send(Event::HostKeyChanged {
                        algorithm,
                        fingerprint,
                        file,
                        line,
                    })
                    .await;
                Ok(false)
            }
            HostKeyStatus::Unknown => {
                let (reply, answer) = oneshot::channel();
                let question = HostKeyQuestion {
                    algorithm,
                    fingerprint,
                    reply,
                };
                if self
                    .events
                    .send(Event::HostKeyUnknown(question))
                    .await
                    .is_err()
                {
                    return Ok(false);
                }
                if answer.await.unwrap_or(false) {
                    if let Err(err) = known_hosts::trust(&self.host, self.port, key) {
                        log::error!("Could not record host key: {err:#}");
                    }
                    Ok(true)
                } else {
                    *self.rejected.lock().unwrap() = Some("Host key was not trusted".into());
                    Ok(false)
                }
            }
        }
    }
}

async fn run(
    host: &Host,
    credentials: &Credentials,
    size: PtySize,
    events: &Events,
    mut commands: mpsc::UnboundedReceiver<Command>,
) -> Result<()> {
    let mut latest_size = size;
    let setup = establish(host, credentials, size, events);
    tokio::pin!(setup);
    let (handle, channel) = loop {
        tokio::select! {
            result = &mut setup => break result?,
            command = commands.recv() => match command {
                Some(Command::Resize(s)) => latest_size = s,
                Some(Command::Input(_) | Command::OpenSftp | Command::InstallKey(_)) => {}
                Some(Command::Close) | None => bail!("Cancelled"),
            },
        }
    };

    let (mut reader, writer) = channel.split();
    if latest_size != size {
        let s = latest_size;
        writer
            .window_change(
                s.cols as u32,
                s.rows as u32,
                s.width as u32,
                s.height as u32,
            )
            .await?;
    }
    let _ = events.send(Event::Connected).await;

    let mut exit_status = None;
    let probe = probe_os(&handle);
    tokio::pin!(probe);
    let mut probing = true;
    // The monotonic clock stops while the computer sleeps and the wall clock does not,
    // so a gap between the two means we just woke up. The TCP connection is then
    // usually dead, and waiting for keepalives to notice would take a minute.
    let mut wake_check = tokio::time::interval(Duration::from_secs(5));
    wake_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_wall = std::time::SystemTime::now();
    let mut last_mono = std::time::Instant::now();
    loop {
        tokio::select! {
            _ = wake_check.tick() => {
                let wall = std::time::SystemTime::now()
                    .duration_since(last_wall)
                    .unwrap_or_default();
                let mono = last_mono.elapsed();
                last_wall = std::time::SystemTime::now();
                last_mono = std::time::Instant::now();
                if wall > mono + Duration::from_secs(10) {
                    log::info!("Woke from sleep after {:?}; checking the connection", wall - mono);
                    let alive = tokio::time::timeout(Duration::from_secs(8), handle.send_ping()).await;
                    if !matches!(alive, Ok(Ok(()))) || handle.is_closed() {
                        return Err(lost("The connection was lost while the computer was asleep"));
                    }
                }
            }
            found = &mut probe, if probing => {
                probing = false;
                if let Some(slug) = found {
                    let _ = events.send(Event::System(slug)).await;
                }
            }
            command = commands.recv() => match command {
                Some(Command::Input(bytes)) => {
                    if writer.data_bytes(bytes).await.is_err() {
                        return Err(lost("The connection was lost"));
                    }
                }
                Some(Command::Resize(s)) => {
                    let resized = writer
                        .window_change(s.cols as u32, s.rows as u32, s.width as u32, s.height as u32)
                        .await;
                    if resized.is_err() {
                        return Err(lost("The connection was lost"));
                    }
                }
                Some(Command::OpenSftp) => {
                    let result = open_sftp(&handle).await.map_err(|e| format!("{e:#}"));
                    let _ = events.send(Event::Sftp(result)).await;
                }
                Some(Command::InstallKey(public)) => {
                    let (ok, text) = match install_key(&handle, &public).await {
                        Ok(true) => (true, "Key added to ~/.ssh/authorized_keys".to_string()),
                        Ok(false) => (true, "This key was already authorized on the server".to_string()),
                        Err(err) => (false, format!("Could not install the key: {err:#}")),
                    };
                    let _ = events.send(Event::Notice { ok, text }).await;
                }
                Some(Command::Close) | None => {
                    let _ = writer.eof().await;
                    break;
                }
            },
            message = reader.wait() => match message {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    if events.send(Event::Output(data.to_vec())).await.is_err() {
                        break;
                    }
                }
                Some(ChannelMsg::ExitStatus { exit_status: code }) => exit_status = Some(code),
                // The server closed the channel on purpose: the shell ended.
                Some(ChannelMsg::Close) => break,
                // The channel vanished without the server saying goodbye.
                None if exit_status.is_none() => {
                    return Err(lost(if handle.is_closed() {
                        "The connection was lost (the server stopped responding)"
                    } else {
                        "The connection was lost"
                    }));
                }
                None => break,
                _ => {}
            },
        }
    }

    let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;

    match exit_status {
        Some(0) | None => Ok(()),
        Some(code) => bail!("Shell exited with status {code}"),
    }
}

async fn open_sftp(handle: &client::Handle<Client>) -> Result<Sftp> {
    let channel = handle
        .channel_open_session()
        .await
        .context("Opening a channel")?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .context("The server does not offer SFTP")?;
    let session = tokio::time::timeout(
        Duration::from_secs(15),
        russh_sftp::client::SftpSession::new(channel.into_stream()),
    )
    .await
    .map_err(|_| anyhow!("The SFTP server did not answer"))?
    .context("Starting SFTP")?;
    Ok(Sftp::new(session))
}

/// Runs a command on its own channel and collects stdout, stderr and the exit status.
async fn exec(handle: &client::Handle<Client>, command: &str) -> Result<(String, u32)> {
    let mut channel = handle.channel_open_session().await?;
    channel.exec(true, command).await?;
    let mut output = Vec::new();
    let mut status = 0;
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                if output.len() < 64 * 1024 {
                    output.extend_from_slice(&data);
                }
            }
            ChannelMsg::ExitStatus { exit_status } => status = exit_status,
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    Ok((String::from_utf8_lossy(&output).into_owned(), status))
}

/// Returns whether the key was added (`false`: it was already there).
async fn install_key(handle: &client::Handle<Client>, public: &str) -> Result<bool> {
    let command = crate::keys::install_command(public)?;
    let (output, status) = tokio::time::timeout(Duration::from_secs(20), exec(handle, &command))
        .await
        .map_err(|_| anyhow!("The server did not answer"))??;
    if output.contains("TERN_ADDED") {
        Ok(true)
    } else if output.contains("TERN_PRESENT") {
        Ok(false)
    } else {
        let detail = output.trim();
        if detail.is_empty() {
            bail!("the command failed with status {status}")
        }
        bail!("{detail}")
    }
}

/// Runs [`os::PROBE`] on a separate channel. Gives up quietly if the server refuses
/// extra channels or command execution.
async fn probe_os(handle: &client::Handle<Client>) -> Option<&'static str> {
    let probe = async {
        let mut channel = handle.channel_open_session().await.ok()?;
        channel.exec(true, os::PROBE).await.ok()?;
        let mut output = Vec::new();
        let mut failed = false;
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                    if output.len() < 16 * 1024 {
                        output.extend_from_slice(&data);
                    }
                }
                ChannelMsg::ExitStatus { exit_status } => failed = exit_status != 0,
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        os::detect(&String::from_utf8_lossy(&output), failed)
    };
    tokio::time::timeout(Duration::from_secs(10), probe)
        .await
        .ok()
        .flatten()
}

async fn establish(
    host: &Host,
    credentials: &Credentials,
    size: PtySize,
    events: &Events,
) -> Result<(client::Handle<Client>, russh::Channel<client::Msg>)> {
    let handle = login(host, credentials, events, RemoteTargets::default()).await?;
    status(events, "Starting shell".into()).await;
    let channel = handle
        .channel_open_session()
        .await
        .context("Opening a session")?;
    channel
        .request_pty(
            true,
            "xterm-256color",
            size.cols as u32,
            size.rows as u32,
            size.width as u32,
            size.height as u32,
            &[],
        )
        .await
        .context("Requesting a terminal")?;
    channel
        .request_shell(true)
        .await
        .context("Starting the shell")?;
    Ok((handle, channel))
}

/// Connects, checks the host key and signs in.
pub(crate) async fn login(
    host: &Host,
    credentials: &Credentials,
    events: &Events,
    remote_targets: RemoteTargets,
) -> Result<client::Handle<Client>> {
    if let ResolvedAuth::Missing(reason) = &credentials.auth {
        bail!("{reason}");
    }
    let user = if credentials.username.trim().is_empty() {
        std::env::var("USER").unwrap_or_else(|_| "root".into())
    } else {
        credentials.username.trim().to_string()
    };
    let hostname = host.hostname.trim().to_string();

    status(events, format!("Connecting to {hostname}:{}", host.port)).await;

    let config = Arc::new(client::Config {
        inactivity_timeout: None,
        // A keepalive every 15 s keeps NAT routers and firewalls from dropping an idle
        // connection; four unanswered ones (about a minute) mean it is gone.
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 4,
        nodelay: true,
        ..Default::default()
    });
    let rejected = Arc::new(Mutex::new(None));
    let handler = Client {
        host: hostname.clone(),
        port: host.port,
        events: events.clone(),
        rejected: rejected.clone(),
        remote_targets,
    };

    let connecting = client::connect(config, (hostname.as_str(), host.port), handler);
    let mut handle = match tokio::time::timeout(Duration::from_secs(20), connecting).await {
        Err(_) => bail!("Timed out connecting to {hostname}:{}", host.port),
        Ok(Err(err)) => {
            if let Some(reason) = rejected.lock().unwrap().take() {
                bail!(reason);
            }
            return Err(anyhow!(err).context(format!("Could not connect to {hostname}")));
        }
        Ok(Ok(handle)) => handle,
    };

    status(events, format!("Authenticating as {user}")).await;
    authenticate(&mut handle, &user, host, &credentials.auth, events).await?;
    Ok(handle)
}

pub(crate) async fn status(events: &Events, text: String) {
    let _ = events.send(Event::Status(text)).await;
}

async fn ask(
    events: &Events,
    title: &str,
    detail: &str,
    fields: Vec<PromptField>,
) -> Option<Vec<Secret>> {
    let (reply, answer) = oneshot::channel();
    let prompt = Prompt {
        title: title.to_string(),
        detail: detail.to_string(),
        fields,
        reply,
    };
    events.send(Event::Prompt(prompt)).await.ok()?;
    answer.await.ok().flatten()
}

async fn ask_secret(events: &Events, title: &str, detail: &str, label: &str) -> Option<Secret> {
    let fields = vec![PromptField {
        label: label.to_string(),
        echo: false,
    }];
    ask(events, title, detail, fields).await?.into_iter().next()
}

async fn authenticate(
    handle: &mut client::Handle<Client>,
    user: &str,
    host: &Host,
    auth: &ResolvedAuth,
    events: &Events,
) -> Result<()> {
    let methods = match handle.authenticate_none(user).await? {
        client::AuthResult::Success => return Ok(()),
        client::AuthResult::Failure {
            remaining_methods, ..
        } => remaining_methods,
    };
    let offers = |kind: MethodKind| methods.is_empty() || methods.contains(&kind);

    match auth {
        ResolvedAuth::Missing(reason) => bail!("{reason}"),
        ResolvedAuth::Auto => {
            if offers(MethodKind::PublicKey) {
                if try_agent(handle, user).await {
                    return Ok(());
                }
                for path in default_identities() {
                    if let Some(key) = load_key(&path, None, events).await?
                        && try_key(handle, user, key).await?
                    {
                        return Ok(());
                    }
                }
            }
            password_or_interactive(handle, user, host, None, &methods, events).await
        }
        ResolvedAuth::Password(password) => {
            password_or_interactive(handle, user, host, password.clone(), &methods, events).await
        }
        ResolvedAuth::KeyData { name, private } => {
            let key = keys::decode_secret_key(private.as_str(), None)
                .with_context(|| format!("The keychain key {name} could not be read"))?;
            if try_key(handle, user, key).await? {
                Ok(())
            } else {
                bail!("The server rejected the key {name}")
            }
        }
        ResolvedAuth::KeyFile { path, passphrase } => {
            let path = expand_home(path);
            let key = load_key(&path, passphrase.as_deref().map(|s| s.as_str()), events)
                .await?
                .ok_or_else(|| anyhow!("Authentication cancelled"))?;
            if try_key(handle, user, key).await? {
                Ok(())
            } else {
                bail!("The server rejected the key {}", path.display())
            }
        }
    }
}

async fn try_agent(handle: &mut client::Handle<Client>, user: &str) -> bool {
    let Ok(mut agent) = AgentClient::connect_env().await else {
        return false;
    };
    let identities = agent.request_identities().await.unwrap_or_default();
    for identity in identities {
        let AgentIdentity::PublicKey { key, .. } = identity else {
            continue;
        };
        let hash = handle
            .best_supported_rsa_hash()
            .await
            .ok()
            .flatten()
            .flatten();
        if let Ok(result) = handle
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await
            && result.success()
        {
            return true;
        }
    }
    false
}

async fn try_key(handle: &mut client::Handle<Client>, user: &str, key: PrivateKey) -> Result<bool> {
    let hash = handle.best_supported_rsa_hash().await?.flatten();
    let result = handle
        .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
        .await?;
    Ok(result.success())
}

/// Loads a private key, asking for its passphrase when needed. `Ok(None)` means the
/// user declined to unlock it.
async fn load_key(
    path: &Path,
    passphrase: Option<&str>,
    events: &Events,
) -> Result<Option<PrivateKey>> {
    match keys::load_secret_key(path, passphrase) {
        Ok(key) => return Ok(Some(key)),
        Err(keys::Error::KeyIsEncrypted) => {}
        Err(err) if passphrase.is_some() => {
            log::debug!("Saved passphrase did not unlock {}: {err}", path.display());
        }
        Err(err) => return Err(anyhow!(err).context(format!("Reading {}", path.display()))),
    }

    let name = path.display().to_string();
    let mut detail = format!("{name} is protected by a passphrase.");
    for _ in 0..3 {
        let Some(passphrase) = ask_secret(events, "Unlock key", &detail, "Passphrase").await else {
            return Ok(None);
        };
        match keys::load_secret_key(path, Some(&passphrase)) {
            Ok(key) => return Ok(Some(key)),
            Err(_) => detail = format!("That passphrase did not unlock {name}. Try again."),
        }
    }
    bail!("Could not unlock {name}")
}

async fn password_or_interactive(
    handle: &mut client::Handle<Client>,
    user: &str,
    host: &Host,
    saved: Option<Secret>,
    methods: &MethodSet,
    events: &Events,
) -> Result<()> {
    let password_ok = methods.is_empty() || methods.contains(&MethodKind::Password);
    let interactive_ok = methods.contains(&MethodKind::KeyboardInteractive);

    if !password_ok && interactive_ok {
        return keyboard_interactive(handle, user, events).await;
    }
    if !password_ok {
        bail!("The server does not accept any of the configured authentication methods");
    }

    if let Some(password) = saved
        && handle
            .authenticate_password(user, password.as_str())
            .await?
            .success()
    {
        return Ok(());
    }

    let title = format!("Password for {user}@{}", host.hostname);
    let mut detail = String::new();
    for _ in 0..3 {
        let Some(password) = ask_secret(events, &title, &detail, "Password").await else {
            bail!("Authentication cancelled");
        };
        if handle
            .authenticate_password(user, password.as_str())
            .await?
            .success()
        {
            return Ok(());
        }
        detail = "Permission denied. Try again.".into();
    }
    bail!("Permission denied")
}

async fn keyboard_interactive(
    handle: &mut client::Handle<Client>,
    user: &str,
    events: &Events,
) -> Result<()> {
    let mut response = handle
        .authenticate_keyboard_interactive_start(user, None::<String>)
        .await?;
    loop {
        match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(()),
            KeyboardInteractiveAuthResponse::Failure { .. } => bail!("Permission denied"),
            KeyboardInteractiveAuthResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                let answers = if prompts.is_empty() {
                    Vec::new()
                } else {
                    let fields = prompts
                        .into_iter()
                        .map(|p| PromptField {
                            label: p.prompt.trim().trim_end_matches(':').to_string(),
                            echo: p.echo,
                        })
                        .collect();
                    let title = if name.is_empty() {
                        format!("Sign in as {user}")
                    } else {
                        name
                    };
                    ask(events, &title, &instructions, fields)
                        .await
                        .ok_or_else(|| anyhow!("Authentication cancelled"))?
                };
                let answers = answers.iter().map(|s| s.to_string()).collect();
                response = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await?;
            }
        }
    }
}

fn default_identities() -> Vec<PathBuf> {
    let Some(home) = std::env::home_dir() else {
        return Vec::new();
    };
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .iter()
        .map(|name| home.join(".ssh").join(name))
        .filter(|path| path.is_file())
        .collect()
}

pub fn expand_home(path: &str) -> PathBuf {
    let path = path.trim();
    match (path.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// End-to-end checks against a real sshd. Run with `scripts/test-ssh.sh`.
#[cfg(test)]
mod live {
    use super::*;
    use crate::vault::Auth;
    use std::time::Instant;
    use uuid::Uuid;

    fn env(name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn host(auth: Auth) -> Host {
        Host {
            id: Uuid::new_v4(),
            label: "local".into(),
            group: String::new(),
            hostname: "127.0.0.1".into(),
            port: env("TERN_TEST_PORT").unwrap().parse().unwrap(),
            username: String::new(),
            auth,
            os: None,
            last_connected: None,
            identity: None,
        }
    }

    /// Connects the way the app does, resolving credentials through a vault.
    fn connect(host: Host, size: PtySize) -> Session {
        let credentials = crate::vault::VaultData::default().credentials(&host);
        super::connect(host, credentials, size)
    }

    fn size() -> PtySize {
        PtySize {
            cols: 80,
            rows: 24,
            width: 640,
            height: 384,
        }
    }

    /// Drives a session until `until` returns true for the collected output.
    fn drive(session: &Session, mut on_event: impl FnMut(Event, &mut String) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut output = String::new();
        runtime().block_on(async {
            while let Ok(Ok(event)) =
                tokio::time::timeout_at(deadline.into(), session.events.recv()).await
            {
                if on_event(event, &mut output) {
                    break;
                }
            }
        });
        output
    }

    #[test]
    #[ignore]
    fn full_flow() {
        let key = env("TERN_TEST_KEY").expect("TERN_TEST_KEY");
        let enc_key = env("TERN_TEST_ENC_KEY").expect("TERN_TEST_ENC_KEY");
        let _ = std::fs::remove_file(known_hosts::app_file().unwrap());

        // First contact: the host key must be confirmed, then a shell runs.
        let session = connect(
            host(Auth::Key {
                path: key.clone(),
                passphrase: None,
            }),
            size(),
        );
        let writer = session.writer();
        let mut asked = false;
        let mut closed = None;
        let out = drive(&session, |event, out| {
            match event {
                Event::HostKeyUnknown(q) => {
                    assert!(q.fingerprint.starts_with("SHA256:"));
                    asked = true;
                    q.answer(true);
                }
                Event::Connected => {
                    writer.resize(PtySize {
                        cols: 100,
                        rows: 30,
                        width: 800,
                        height: 480,
                    });
                    writer.input(b"stty size; printf 'tern-%s\\n' 42; exit\n".to_vec());
                }
                Event::Output(bytes) => out.push_str(&String::from_utf8_lossy(&bytes)),
                Event::Closed(reason) => {
                    closed = Some(reason);
                    return true;
                }
                Event::Prompt(_) => panic!("unexpected prompt"),
                _ => {}
            }
            false
        });
        assert!(asked, "host key prompt was not shown");
        assert!(out.contains("tern-42"), "output was {out:?}");
        assert!(out.contains("30 100"), "resize not applied: {out:?}");
        assert_eq!(closed, Some(None));

        // Second contact: key is now trusted, an encrypted key asks for its passphrase.
        let session = connect(
            host(Auth::Key {
                path: enc_key,
                passphrase: None,
            }),
            size(),
        );
        let writer = session.writer();
        let mut prompted = false;
        let mut connected = false;
        drive(&session, |event, _| {
            match event {
                Event::HostKeyUnknown(_) => panic!("trusted host asked again"),
                Event::Prompt(p) => {
                    prompted = true;
                    p.answer(Some(vec![Zeroizing::new("secretphrase".into())]));
                }
                Event::Connected => {
                    connected = true;
                    writer.input(b"exit\n".to_vec());
                }
                Event::Closed(_) => return true,
                _ => {}
            }
            false
        });
        assert!(prompted && connected);

        // A different recorded key must refuse the connection.
        let path = known_hosts::app_file().unwrap();
        let other = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
        let port = env("TERN_TEST_PORT").unwrap();
        std::fs::write(&path, format!("[127.0.0.1]:{port} ssh-ed25519 {other}\n")).unwrap();
        let session = connect(
            host(Auth::Key {
                path: key,
                passphrase: None,
            }),
            size(),
        );
        let mut changed = false;
        let mut reason = None;
        drive(&session, |event, _| {
            match event {
                Event::HostKeyChanged { .. } => changed = true,
                Event::Connected => panic!("connected despite a changed host key"),
                Event::Closed(r) => {
                    reason = r;
                    return true;
                }
                _ => {}
            }
            false
        });
        assert!(changed);
        assert!(reason.unwrap().contains("changed"));
    }
}
