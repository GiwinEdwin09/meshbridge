//! The WebSocket connection to a generator: hello/welcome, message loop, reconnect with backoff.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use meshbridge_protocol::*;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_util::sync::CancellationToken;

use crate::events::ConnectionStatus;
use crate::store::SavedConnection;
use crate::{lock, DevCore};

const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WELCOME_TIMEOUT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(20);
/// No frame at all for this long (the generator pings every 20 s) means the link is dead.
const SILENCE_LIMIT: Duration = Duration::from_secs(60);

enum End {
    Cancelled,
    /// Retrying won't help: the user has to act.
    Fatal(Option<ErrorCode>, String),
    Retry { error: String, was_connected: bool },
}

fn retry(error: impl Into<String>, was_connected: bool) -> End {
    End::Retry { error: error.into(), was_connected }
}

/// Backoff plus up to 25% random jitter, so many clients don't reconnect in lockstep.
fn jittered(d: Duration) -> Duration {
    let r = (uuid::Uuid::new_v4().as_u128() % 1000) as u64;
    d + d.mul_f64(r as f64 / 4000.0)
}

pub(crate) async fn run(core: Arc<DevCore>, conn: SavedConnection, session: u64, cancel: CancellationToken) {
    let mut attempt = 1u32;
    let mut backoff = MIN_BACKOFF;
    loop {
        core.set_status(session, ConnectionStatus::Connecting { attempt });
        let end = tokio::select! {
            end = open(&core, &conn, session) => end,
            _ = cancel.cancelled() => End::Cancelled,
        };
        core.session_closed(session);
        match end {
            End::Cancelled => return,
            End::Fatal(code, error) => {
                tracing::warn!("connection to {} failed: {error}", conn.name);
                core.set_status(session, ConnectionStatus::Failed { code, error });
                return;
            }
            End::Retry { error, was_connected } => {
                if was_connected {
                    backoff = MIN_BACKOFF;
                    attempt = 1;
                }
                let delay = jittered(backoff);
                tracing::info!("connection to {}: {error}; retrying in {delay:?}", conn.name);
                core.set_status(
                    session,
                    ConnectionStatus::Retrying { attempt, retry_at: now_ms() + delay.as_millis() as i64, error },
                );
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = core.retry_now.notified() => {}
                    _ = cancel.cancelled() => return,
                }
                attempt += 1;
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

fn describe_ws_error(e: &tungstenite::Error, addr: &str, port: u16) -> String {
    match e {
        tungstenite::Error::Io(io) if io.kind() == std::io::ErrorKind::ConnectionRefused => {
            format!("Can't reach {addr}: connection refused. Is the generator app running?")
        }
        tungstenite::Error::Io(io) if io.kind() == std::io::ErrorKind::TimedOut => {
            format!("{addr} didn't answer. Check the address and that the generator's firewall allows port {port}.")
        }
        tungstenite::Error::Io(io) => format!("Can't reach {addr}: {io}"),
        tungstenite::Error::Http(resp) => {
            format!("Something else answers at {addr} (HTTP {}): it isn't a meshbridge generator", resp.status())
        }
        other => format!("Connection to {addr} failed: {other}"),
    }
}

async fn open(core: &Arc<DevCore>, conn: &SavedConnection, session: u64) -> End {
    let Some(ep) = core.endpoint().filter(|_| core.is_current(session)) else { return End::Cancelled };
    let url = format!("{}{WS_PATH}", ep.base.replacen("http://", "ws://", 1));
    let mut ws = match tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(url.as_str())).await {
        Err(_) => {
            return retry(
                format!("{} didn't answer. Check the address and that the generator's firewall allows port {}.", ep.addr, conn.port),
                false,
            )
        }
        Ok(Err(e)) => return retry(describe_ws_error(&e, &ep.addr, conn.port), false),
        Ok(Ok((ws, _))) => ws,
    };

    let (client_id, client_name) = {
        let s = lock(&core.settings);
        (s.client_id.clone(), s.client_name.clone())
    };
    let hello = ClientMessage::new(
        client_id.clone(),
        ClientBody::Hello {
            protocol_version: protocol_version(),
            app_version: core.opts.app_version.clone(),
            token: ep.token.clone(),
            client_name: Some(client_name),
        },
    );
    let hello = serde_json::to_string(&hello).unwrap_or_default();
    if let Err(e) = ws.send(Message::text(hello)).await {
        return retry(format!("Connection lost during the handshake: {e}"), false);
    }

    // The first answer is welcome or an error.
    let first = tokio::time::timeout(WELCOME_TIMEOUT, async {
        while let Some(frame) = ws.next().await {
            match frame {
                Ok(Message::Text(t)) => return Some(serde_json::from_str::<ServerMessage>(t.as_str())),
                Ok(Message::Close(_)) | Err(_) => return None,
                Ok(_) => continue,
            }
        }
        None
    })
    .await;
    let (generator_id, generator_name, generator_version, version, jobs, adapters) = match first {
        Ok(Some(Ok(ServerMessage::Welcome {
            protocol_version,
            generator_version,
            generator_id,
            generator_name,
            jobs,
            adapters,
        }))) => (generator_id, generator_name, generator_version, protocol_version, jobs, adapters),
        Ok(Some(Ok(ServerMessage::Error { code, message, .. }))) => {
            return match code {
                ErrorCode::ProtocolMismatch | ErrorCode::Unauthorized => End::Fatal(Some(code), message),
                _ => retry(message, false),
            }
        }
        Ok(Some(Ok(other))) => return retry(format!("Unexpected first message from the generator: {}", other.tag()), false),
        Ok(Some(Err(e))) => return retry(format!("Unreadable answer from the generator: {e}"), false),
        Ok(None) => return retry("The generator closed the connection during the handshake", false),
        Err(_) => return retry("The generator didn't finish the handshake in time", false),
    };
    if let Err(e) = check_compatible(&version) {
        return End::Fatal(Some(ErrorCode::ProtocolMismatch), e);
    }
    if generator_id != conn.id {
        return End::Fatal(
            None,
            format!("A different generator (\"{generator_name}\") now answers at {}. Pair with it again.", ep.addr),
        );
    }

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ClientBody>();
    let status = ConnectionStatus::Connected {
        generator_name: generator_name.clone(),
        generator_version,
        protocol_version: version,
    };
    if !core.session_open(session, out_tx, status, jobs, adapters) {
        return End::Cancelled;
    }
    // Keep the saved name in sync with the generator's settings.
    rename_connection(core, &generator_id, &generator_name);

    let mut last_seen = Instant::now();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.reset();
    loop {
        tokio::select! {
            frame = ws.next() => {
                last_seen = Instant::now();
                match frame {
                    None | Some(Ok(Message::Close(_))) => return retry("The generator closed the connection", true),
                    Some(Err(e)) => return retry(format!("Connection lost: {e}"), true),
                    Some(Ok(Message::Text(t))) => match serde_json::from_str::<ServerMessage>(t.as_str()) {
                        Ok(msg) => {
                            if let Some((code, error)) = core.apply(session, msg) {
                                let _ = ws.close(None).await;
                                return End::Fatal(code, error);
                            }
                        }
                        Err(e) => tracing::warn!("ignoring an unreadable message from the generator: {e}"),
                    },
                    Some(Ok(_)) => {} // ping/pong (tungstenite answers pings itself)
                }
            }
            out = out_rx.recv() => {
                let Some(body) = out else { return End::Cancelled };
                let text = serde_json::to_string(&ClientMessage::new(client_id.clone(), body)).unwrap_or_default();
                if let Err(e) = ws.send(Message::text(text)).await {
                    return retry(format!("Connection lost: {e}"), true);
                }
            }
            _ = ping.tick() => {
                if last_seen.elapsed() > SILENCE_LIMIT {
                    return retry("The generator stopped answering", true);
                }
                if ws.send(Message::Ping(Default::default())).await.is_err() {
                    return retry("Connection lost", true);
                }
            }
        }
    }
}

fn rename_connection(core: &DevCore, id: &str, name: &str) {
    let changed = {
        let mut s = lock(&core.settings);
        let mut changed = false;
        for c in s.connections.iter_mut().filter(|c| c.id == id && c.name != name) {
            c.name = name.to_string();
            changed = true;
        }
        changed.then(|| s.clone())
    };
    if let Some(settings) = changed {
        let _ = core.save_settings(&settings);
        if let Some(c) = lock(&core.live).connection.as_mut().filter(|c| c.id == id) {
            c.name = name.to_string();
        }
        core.emit_settings();
    }
}
