//! Port forwarding. Each forward runs on its own SSH connection, so it keeps working
//! whether or not a terminal to the same host is open.
//!
//! - Local: listen on this computer, connect onward from the server.
//! - Remote: the server listens, and connections come back to this computer.
//! - Dynamic: a SOCKS5 proxy on this computer; each client says where it wants to go.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use russh::client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use crate::ssh::{self, Client, Command, ConnectionLost, Event, Events, RemoteTargets, Session, runtime};
use crate::vault::{Credentials, Forward, ForwardKind, Host};

/// A running forward. Dropping it stops the forward.
pub struct Running {
    pub session: Session,
    /// Connections open through the forward right now.
    pub connections: Arc<AtomicUsize>,
}

pub fn start(host: Host, credentials: Credentials, forward: Forward) -> Running {
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = async_channel::bounded(64);
    let connections = Arc::new(AtomicUsize::new(0));
    let counter = connections.clone();
    runtime().spawn(async move {
        let outcome = run(&host, &credentials, &forward, &event_tx, command_rx, counter).await;
        let event = match outcome {
            Ok(()) => Event::Closed(None),
            Err(err) => match err.downcast_ref::<ConnectionLost>() {
                Some(lost) => Event::Lost(lost.0.clone()),
                None => Event::Closed(Some(format!("{err:#}"))),
            },
        };
        let _ = event_tx.send(event).await;
    });
    Running {
        session: Session::new(command_tx, event_rx),
        connections,
    }
}

async fn run(
    host: &Host,
    credentials: &Credentials,
    forward: &Forward,
    events: &Events,
    mut commands: mpsc::UnboundedReceiver<Command>,
    connections: Arc<AtomicUsize>,
) -> Result<()> {
    // Claim the local port before signing in, so a port that is taken fails at once.
    let listener = match forward.kind {
        ForwardKind::Local | ForwardKind::Dynamic => {
            let address = (forward.bind_host(), forward.listen_port);
            let listener = TcpListener::bind((address.0.as_str(), address.1)).await.map_err(|err| {
                if err.kind() == std::io::ErrorKind::AddrInUse {
                    anyhow!("Port {} is already in use on this computer", forward.listen_port)
                } else if err.kind() == std::io::ErrorKind::PermissionDenied {
                    anyhow!("Ports below 1024 need administrator rights; pick a higher one")
                } else {
                    anyhow!(err).context(format!("Could not listen on {}:{}", address.0, address.1))
                }
            })?;
            Some(listener)
        }
        ForwardKind::Remote => None,
    };

    let targets = RemoteTargets::default();
    if forward.kind == ForwardKind::Remote {
        targets.lock().unwrap().insert(
            forward.listen_port as u32,
            (forward.target_host.trim().to_string(), forward.target_port),
        );
    }
    let login = ssh::login(host, credentials, events, targets.clone());
    tokio::pin!(login);
    let handle = loop {
        tokio::select! {
            result = &mut login => break result?,
            command = commands.recv() => {
                if matches!(command, Some(Command::Close) | None) {
                    bail!("Cancelled");
                }
            }
        }
    };
    let handle = Arc::new(handle);

    if forward.kind == ForwardKind::Remote {
        ssh::status(events, format!("Asking the server to listen on port {}", forward.listen_port)).await;
        let bound = handle
            .tcpip_forward(forward.bind_host(), forward.listen_port as u32)
            .await
            .map_err(|_| anyhow!("The server refused to listen on port {}. It may be in use, or forwarding may be turned off in its sshd_config.", forward.listen_port))?;
        // Asking for port 0 lets the server pick one.
        if bound != forward.listen_port as u32 && bound != 0 {
            let target = targets.lock().unwrap().remove(&(forward.listen_port as u32));
            if let Some(target) = target {
                targets.lock().unwrap().insert(bound, target);
            }
        }
    }
    let _ = events.send(Event::Connected).await;

    let mut health = tokio::time::interval(Duration::from_secs(5));
    health.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_wall = std::time::SystemTime::now();
    let mut last_mono = std::time::Instant::now();
    loop {
        tokio::select! {
            accepted = accept(listener.as_ref()) => {
                let (stream, peer) = match accepted {
                    Ok(pair) => pair,
                    Err(err) => {
                        log::warn!("Accepting a forwarded connection failed: {err}");
                        continue;
                    }
                };
                let _ = stream.set_nodelay(true);
                let handle = handle.clone();
                let forward = forward.clone();
                let connections = connections.clone();
                tokio::spawn(async move {
                    connections.fetch_add(1, Ordering::Relaxed);
                    let result = match forward.kind {
                        ForwardKind::Dynamic => socks(stream, peer, &handle).await,
                        _ => tunnel(stream, peer, &handle, forward.target_host.trim(), forward.target_port).await,
                    };
                    connections.fetch_sub(1, Ordering::Relaxed);
                    if let Err(err) = result {
                        log::info!("Forwarded connection from {peer} ended: {err:#}");
                    }
                });
            }
            _ = health.tick() => {
                if handle.is_closed() {
                    return Err(ssh::lost("The connection to the server was lost"));
                }
                // After sleep the connection is usually dead; find out now.
                let wall = std::time::SystemTime::now().duration_since(last_wall).unwrap_or_default();
                let mono = last_mono.elapsed();
                last_wall = std::time::SystemTime::now();
                last_mono = std::time::Instant::now();
                if wall > mono + Duration::from_secs(10) {
                    let alive = tokio::time::timeout(Duration::from_secs(8), handle.send_ping()).await;
                    if !matches!(alive, Ok(Ok(()))) {
                        return Err(ssh::lost("The connection was lost while the computer was asleep"));
                    }
                }
            }
            command = commands.recv() => {
                if matches!(command, Some(Command::Close) | None) {
                    break;
                }
            }
        }
    }

    if forward.kind == ForwardKind::Remote {
        let _ = handle.cancel_tcpip_forward(forward.bind_host(), forward.listen_port as u32).await;
    }
    let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
    Ok(())
}

/// Accepts the next connection, or waits forever when there is nothing to listen on.
async fn accept(listener: Option<&TcpListener>) -> std::io::Result<(TcpStream, SocketAddr)> {
    match listener {
        Some(listener) => listener.accept().await,
        None => std::future::pending().await,
    }
}

/// Carries one connection to `host:port` through the server.
async fn tunnel(
    mut stream: TcpStream,
    peer: SocketAddr,
    handle: &client::Handle<Client>,
    host: &str,
    port: u16,
) -> Result<()> {
    let channel = handle
        .channel_open_direct_tcpip(host, port as u32, peer.ip().to_string(), peer.port() as u32)
        .await
        .with_context(|| format!("The server could not reach {host}:{port}"))?;
    let mut remote = channel.into_stream();
    tokio::io::copy_bidirectional(&mut stream, &mut remote).await?;
    Ok(())
}

/// Serves one SOCKS5 client: reads where it wants to go, then tunnels there.
/// Only CONNECT without authentication is offered, which is what browsers and most
/// tools use.
async fn socks(mut stream: TcpStream, peer: SocketAddr, handle: &client::Handle<Client>) -> Result<()> {
    let (host, port) = socks_handshake(&mut stream).await?;
    let channel = handle
        .channel_open_direct_tcpip(host.as_str(), port as u32, peer.ip().to_string(), peer.port() as u32)
        .await;
    let channel = match channel {
        Ok(channel) => channel,
        Err(err) => {
            // 5: connection refused.
            let _ = stream.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await;
            return Err(anyhow!(err).context(format!("The server could not reach {host}:{port}")));
        }
    };
    stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    let mut remote = channel.into_stream();
    tokio::io::copy_bidirectional(&mut stream, &mut remote).await?;
    Ok(())
}

/// The SOCKS5 greeting and request. Returns the destination.
async fn socks_handshake<S: AsyncReadExt + AsyncWriteExt + Unpin>(stream: &mut S) -> Result<(String, u16)> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).await?;
    if head[0] != 5 {
        bail!("Not a SOCKS5 client (version {})", head[0]);
    }
    let mut methods = vec![0u8; head[1] as usize];
    stream.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        stream.write_all(&[5, 0xff]).await?;
        bail!("The SOCKS client wants authentication, which isn't offered");
    }
    stream.write_all(&[5, 0]).await?;

    let mut request = [0u8; 4];
    stream.read_exact(&mut request).await?;
    if request[1] != 1 {
        // 7: command not supported.
        stream.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        bail!("Only SOCKS CONNECT is supported");
    }
    let host = match request[3] {
        1 => {
            let mut ip = [0u8; 4];
            stream.read_exact(&mut ip).await?;
            std::net::Ipv4Addr::from(ip).to_string()
        }
        3 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            let mut name = vec![0u8; len[0] as usize];
            stream.read_exact(&mut name).await?;
            String::from_utf8(name).map_err(|_| anyhow!("The SOCKS destination isn't valid text"))?
        }
        4 => {
            let mut ip = [0u8; 16];
            stream.read_exact(&mut ip).await?;
            std::net::Ipv6Addr::from(ip).to_string()
        }
        other => {
            // 8: address type not supported.
            stream.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            bail!("Unknown SOCKS address type {other}");
        }
    };
    let mut port = [0u8; 2];
    stream.read_exact(&mut port).await?;
    Ok((host, u16::from_be_bytes(port)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socks_requests_are_read() {
        runtime().block_on(async {
            let (mut client, mut server) = tokio::io::duplex(256);
            let talk = tokio::spawn(async move {
                client.write_all(&[5, 1, 0]).await.unwrap();
                let mut reply = [0u8; 2];
                client.read_exact(&mut reply).await.unwrap();
                assert_eq!(reply, [5, 0]);
                let mut request = vec![5, 1, 0, 3, 11];
                request.extend_from_slice(b"example.com");
                request.extend_from_slice(&443u16.to_be_bytes());
                client.write_all(&request).await.unwrap();
            });
            let (host, port) = socks_handshake(&mut server).await.unwrap();
            talk.await.unwrap();
            assert_eq!((host.as_str(), port), ("example.com", 443));
        });
    }

    #[test]
    fn socks_rejects_authentication_only_clients() {
        runtime().block_on(async {
            let (mut client, mut server) = tokio::io::duplex(64);
            client.write_all(&[5, 1, 2]).await.unwrap();
            assert!(socks_handshake(&mut server).await.is_err());
            let mut reply = [0u8; 2];
            client.read_exact(&mut reply).await.unwrap();
            assert_eq!(reply, [5, 0xff]);
        });
    }
}
