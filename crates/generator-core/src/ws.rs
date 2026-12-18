//! One WebSocket session with a dev client.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use meshbridge_protocol::*;
use tokio::sync::broadcast::error::RecvError;

use crate::engine::Engine;
use crate::events::{ConnectedClient, GeneratorEvent};

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(20);
const IDLE_LIMIT: Duration = Duration::from_secs(60);

static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

fn text(msg: &ServerMessage) -> Message {
    Message::Text(serde_json::to_string(msg).unwrap_or_default().into())
}

fn error_msg(code: ErrorCode, message: impl Into<String>, request_id: Option<String>, job_id: Option<String>) -> ServerMessage {
    ServerMessage::Error { code, message: message.into(), request_id, job_id }
}

pub(crate) async fn session(engine: Arc<Engine>, socket: WebSocket, addr: SocketAddr) {
    let (mut tx, mut rx) = socket.split();

    // 1. hello
    let first = tokio::time::timeout(HELLO_TIMEOUT, rx.next()).await;
    let Ok(Some(Ok(Message::Text(first)))) = first else {
        let _ = tx.send(text(&error_msg(ErrorCode::BadRequest, "Expected hello", None, None))).await;
        let _ = tx.close().await;
        return;
    };
    let hello: ClientMessage = match serde_json::from_str(&first) {
        Ok(m) => m,
        Err(e) => {
            let _ = tx.send(text(&error_msg(ErrorCode::BadRequest, format!("Invalid hello: {e}"), None, None))).await;
            let _ = tx.close().await;
            return;
        }
    };
    let ClientBody::Hello { protocol_version: version, app_version, token, client_name } = hello.body else {
        let _ = tx.send(text(&error_msg(ErrorCode::BadRequest, "The first message must be hello", None, None))).await;
        let _ = tx.close().await;
        return;
    };
    if let Err(e) = check_compatible(&version) {
        let _ = tx.send(text(&error_msg(ErrorCode::ProtocolMismatch, e, None, None))).await;
        let _ = tx.close().await;
        return;
    }
    let client_id = hello.client_id;
    match engine.authenticate(&token) {
        Some(owner) if owner == client_id => {}
        Some(_) => {
            let _ = tx.send(text(&error_msg(ErrorCode::Unauthorized, "This token belongs to another app. Pair again.", None, None))).await;
            let _ = tx.close().await;
            return;
        }
        None => {
            let _ = tx.send(text(&error_msg(ErrorCode::Unauthorized, "Unknown or revoked token. Pair this app again.", None, None))).await;
            let _ = tx.close().await;
            return;
        }
    }

    // 2. welcome (subscribe first so nothing that happens meanwhile is lost)
    let mut events = engine.subscribe();
    let welcome = ServerMessage::Welcome {
        protocol_version: protocol_version(),
        generator_version: engine.version.clone(),
        generator_id: engine.generator_id.clone(),
        generator_name: engine.name(),
        jobs: engine.jobs(),
        adapters: engine.adapters(),
    };
    if tx.send(text(&welcome)).await.is_err() {
        return;
    }
    let conn = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
    engine.client_connected(
        conn,
        ConnectedClient { client_id: client_id.clone(), client_name: client_name.clone(), address: addr.to_string(), app_version, connected_at: now_ms() },
    );

    // 3. commands and events
    let mut stats = false;
    let mut last_seen = Instant::now();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.reset();
    loop {
        tokio::select! {
            incoming = rx.next() => {
                let Some(Ok(frame)) = incoming else { break };
                last_seen = Instant::now();
                let raw = match frame {
                    Message::Text(t) => t,
                    Message::Close(_) => break,
                    _ => continue,
                };
                let msg: ClientMessage = match serde_json::from_str(&raw) {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = tx.send(text(&error_msg(ErrorCode::BadRequest, format!("Invalid message: {e}"), None, None))).await;
                        continue;
                    }
                };
                if msg.client_id != client_id {
                    let _ = tx.send(text(&error_msg(ErrorCode::BadRequest, "client_id doesn't match this session", None, None))).await;
                    continue;
                }
                let replies = handle(&engine, &client_id, client_name.as_deref(), msg.body, &mut stats).await;
                for r in replies {
                    if tx.send(text(&r)).await.is_err() { break; }
                }
            }
            ev = events.recv() => match ev {
                Ok(GeneratorEvent::Wire { message }) => {
                    if matches!(message, ServerMessage::Stats(_)) && !stats { continue; }
                    if tx.send(text(&message)).await.is_err() { break; }
                }
                Ok(GeneratorEvent::TokensRevoked {}) => {
                    let _ = tx.send(text(&error_msg(ErrorCode::Unauthorized, "Tokens were revoked on the generator. Pair again.", None, None))).await;
                    break;
                }
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => {
                    // Too slow to keep up: resync with the full queue.
                    if tx.send(text(&ServerMessage::QueueSnapshot { jobs: engine.jobs() })).await.is_err() { break; }
                }
                Err(RecvError::Closed) => break,
            },
            _ = ping.tick() => {
                if last_seen.elapsed() > IDLE_LIMIT { break; }
                if tx.send(Message::Ping(Default::default())).await.is_err() { break; }
            }
            _ = engine.shutdown.cancelled() => break,
        }
    }
    let _ = tx.close().await;
    engine.client_disconnected(conn);
}

async fn handle(engine: &Engine, client_id: &str, client_name: Option<&str>, body: ClientBody, stats: &mut bool) -> Vec<ServerMessage> {
    let fail = |(code, message): (ErrorCode, String), job_id: Option<String>| vec![error_msg(code, message, None, job_id)];
    match body {
        ClientBody::Hello { .. } => vec![error_msg(ErrorCode::BadRequest, "Already said hello", None, None)],
        ClientBody::SubmitJob { request_id, job } => match engine.submit(client_id, client_name, job) {
            Ok(job) => vec![ServerMessage::JobAccepted { request_id, job }],
            Err((code, message)) => vec![error_msg(code, message, Some(request_id), None)],
        },
        ClientBody::CancelJob { job_id } => engine.cancel(&job_id).err().map(|e| fail(e, Some(job_id))).unwrap_or_default(),
        ClientBody::ReorderQueue { job_ids } => engine.reorder(&job_ids).err().map(|e| fail(e, None)).unwrap_or_default(),
        ClientBody::RemoveJob { job_id } => match engine.remove(&job_id).await {
            Ok(()) => vec![],
            Err(e) => fail(e, Some(job_id)),
        },
        ClientBody::ListAdapters {} => vec![ServerMessage::AdaptersChanged { adapters: engine.adapters() }],
        ClientBody::ListJobs {} => vec![ServerMessage::QueueSnapshot { jobs: engine.jobs() }],
        ClientBody::SubscribeStats { enabled } => {
            *stats = enabled;
            match (enabled, engine.stats_history().last()) {
                (true, Some(s)) => vec![ServerMessage::Stats(s.clone())],
                _ => vec![],
            }
        }
        ClientBody::ResultsFetched { job_id } => match engine.results_fetched(&job_id).await {
            Ok(()) => vec![],
            Err(e) => fail(e, Some(job_id)),
        },
    }
}
