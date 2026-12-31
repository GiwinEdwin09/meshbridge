//! HTTP + WebSocket server (axum). Only `/health` and `/pair` are unauthenticated.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{ConnectInfo, Path, Request, State, WebSocketUpgrade};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::StreamExt;
use meshbridge_protocol::*;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower_http::services::ServeDir;

use crate::db::UploadRow;
use crate::engine::Engine;
use crate::events::ServerStatus;
use crate::util::sha256_file;

pub struct ServerHandle {
    pub addrs: Vec<SocketAddr>,
    stop: CancellationToken,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl ServerHandle {
    pub async fn stop(self) {
        self.stop.cancel();
        for t in self.tasks {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), t).await;
        }
    }

    pub fn port(&self) -> Option<u16> {
        self.addrs.first().map(|a| a.port())
    }
}

fn api_error(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Response {
    (status, Json(ApiError { code, message: message.into() })).into_response()
}

pub fn router(engine: Arc<Engine>) -> Router {
    let files = Router::new()
        .nest_service("/jobs", ServeDir::new(&engine.paths.jobs).append_index_html_on_directories(false))
        .layer(middleware::from_fn(only_output_files));
    let protected = Router::new()
        .route("/uploads/{upload_id}", put(put_upload).head(head_upload))
        .merge(files)
        .layer(middleware::from_fn_with_state(engine.clone(), require_auth));
    Router::new()
        .route(HEALTH_PATH, get(health))
        .route(PAIR_PATH, post(pair))
        .route(WS_PATH, get(ws_upgrade))
        .merge(protected)
        .with_state(engine)
}

/// Binds on all interfaces (IPv6 + IPv4) or on `host`, and serves until stopped.
pub async fn start(engine: Arc<Engine>, host: Option<IpAddr>, port: u16) -> std::io::Result<ServerHandle> {
    let mut listeners = Vec::new();
    match host {
        Some(h) => listeners.push(TcpListener::bind((h, port)).await?),
        None => {
            // IPv6 wildcard first: on Linux/macOS it is dual-stack and also takes IPv4; on Windows
            // it is IPv6-only and the IPv4 bind below succeeds as well.
            let mut v6_err = None;
            match TcpListener::bind((Ipv6Addr::UNSPECIFIED, port)).await {
                Ok(l) => listeners.push(l),
                Err(e) => v6_err = Some(e),
            }
            let p = listeners.first().and_then(|l| l.local_addr().ok()).map(|a| a.port()).unwrap_or(port);
            match TcpListener::bind((Ipv4Addr::UNSPECIFIED, p)).await {
                Ok(l) => listeners.push(l),
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && !listeners.is_empty() => {}
                Err(e) => {
                    if listeners.is_empty() {
                        return Err(v6_err.unwrap_or(e));
                    }
                }
            }
        }
    }
    let addrs: Vec<SocketAddr> = listeners.iter().filter_map(|l| l.local_addr().ok()).collect();
    let stop = CancellationToken::new();
    let app = router(engine.clone());
    let mut tasks = Vec::new();
    for listener in listeners {
        let app = app.clone();
        let stop = stop.clone();
        tasks.push(tokio::spawn(async move {
            let service = app.into_make_service_with_connect_info::<SocketAddr>();
            if let Err(e) = axum::serve(listener, service).with_graceful_shutdown(stop.cancelled_owned()).await {
                tracing::error!("server stopped: {e}");
            }
        }));
    }
    let port = addrs.first().map(|a| a.port()).unwrap_or(port);
    engine.set_server_status(ServerStatus {
        listening: addrs.iter().map(|a| a.to_string()).collect(),
        port,
        lan_addresses: lan_addresses(),
        error: None,
    });
    engine.log("info", None, "generator", format!("Listening on port {port}"));
    Ok(ServerHandle { addrs, stop, tasks })
}

/// Best-guess addresses other machines can reach us on (no packets are sent): the LAN IPv4 address,
/// the Tailscale one if Tailscale is running, then IPv6.
pub fn lan_addresses() -> Vec<String> {
    address_list(
        source_address(Ipv4Addr::UNSPECIFIED.into(), Ipv4Addr::new(192, 0, 2, 1).into()),
        // Tailscale's own service address, which is routed into the tailnet only while it runs.
        source_address(Ipv4Addr::UNSPECIFIED.into(), Ipv4Addr::new(100, 100, 100, 100).into()),
        source_address(Ipv6Addr::UNSPECIFIED.into(), Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).into()),
    )
}

/// The address this machine would use to reach `target`. Connecting a UDP socket only looks up the route.
fn source_address(any: IpAddr, target: IpAddr) -> Option<IpAddr> {
    let s = std::net::UdpSocket::bind((any, 0)).ok()?;
    s.connect((target, 9)).ok()?;
    s.local_addr().ok().map(|a| a.ip()).filter(|ip| !ip.is_unspecified())
}

fn address_list(lan: Option<IpAddr>, tailnet: Option<IpAddr>, v6: Option<IpAddr>) -> Vec<String> {
    // Without Tailscale, the tailnet lookup only finds the default route's address again.
    let tailnet = tailnet.filter(is_tailscale);
    let mut out: Vec<String> = Vec::new();
    for ip in [lan, tailnet, v6].into_iter().flatten().map(|ip| ip.to_string()) {
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

/// Tailscale gives every machine an IPv4 address in 100.64.0.0/10.
fn is_tailscale(ip: &IpAddr) -> bool {
    matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 100 && v4.octets()[1] & 0xc0 == 64)
}

// ------------------------------------------------------------ middleware

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)
}

async fn require_auth(State(engine): State<Arc<Engine>>, req: Request, next: Next) -> Response {
    match bearer(req.headers()).and_then(|t| engine.authenticate(t)) {
        Some(_) => next.run(req).await,
        None => api_error(StatusCode::UNAUTHORIZED, ErrorCode::Unauthorized, "Missing or invalid token. Pair this app again."),
    }
}

/// Under `/jobs`, only `/{job_id}/files/{name}` may be fetched (never inputs or work folders).
async fn only_output_files(req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let ok = parts.len() == 4 && parts[0] == "jobs" && valid_id(parts[1]) && parts[2] == "files" && !parts[3].is_empty();
    // When nested, axum strips the prefix; accept both forms.
    let ok_nested = parts.len() == 3 && valid_id(parts[0]) && parts[1] == "files" && !parts[2].is_empty();
    if ok || ok_nested {
        next.run(req).await
    } else {
        api_error(StatusCode::NOT_FOUND, ErrorCode::NotFound, "Not found")
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// ------------------------------------------------------------ handlers

async fn health(State(engine): State<Arc<Engine>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        name: engine.name(),
        generator_id: engine.generator_id.clone(),
        version: engine.version.clone(),
        protocol_version: protocol_version(),
    })
}

async fn pair(State(engine): State<Arc<Engine>>, body: Result<Json<PairRequest>, axum::extract::rejection::JsonRejection>) -> Response {
    let Ok(Json(req)) = body else {
        return api_error(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, "Invalid pairing request");
    };
    match engine.pair(&req) {
        Ok(resp) => Json(resp).into_response(),
        Err((status, code, msg)) => api_error(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST), code, msg),
    }
}

async fn ws_upgrade(
    State(engine): State<Arc<Engine>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    ws: WebSocketUpgrade,
) -> Response {
    ws.max_message_size(8 << 20).on_upgrade(move |socket| crate::ws::session(engine, socket, addr))
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok().map(str::trim)
}

fn upload_paths(engine: &Engine, id: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    (engine.paths.uploads.join(format!("{id}.part")), engine.paths.uploads.join(format!("{id}.bin")))
}

async fn head_upload(State(engine): State<Arc<Engine>>, Path(id): Path<String>) -> Response {
    if !valid_id(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let row = engine.db.upload(&id).ok().flatten();
    let (part, _) = upload_paths(&engine, &id);
    let offset = match &row {
        Some(u) if u.complete => u.size,
        _ => tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0),
    };
    let mut resp = StatusCode::OK.into_response();
    let h = resp.headers_mut();
    h.insert(UPLOAD_OFFSET_HEADER, HeaderValue::from(offset));
    h.insert(UPLOAD_COMPLETE_HEADER, HeaderValue::from_static(if row.as_ref().is_some_and(|u| u.complete) { "true" } else { "false" }));
    if let Some(u) = row {
        if let Ok(v) = HeaderValue::from_str(&u.sha256) {
            h.insert(SHA256_HEADER, v);
        }
    }
    resp
}

async fn put_upload(State(engine): State<Arc<Engine>>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> Response {
    if !valid_id(&id) {
        return api_error(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, "Invalid upload id");
    }
    let Some(length) = header_str(&headers, UPLOAD_LENGTH_HEADER).and_then(|v| v.parse::<u64>().ok()) else {
        return api_error(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, "Upload-Length header is required");
    };
    if length > MAX_UPLOAD_BYTES {
        return api_error(StatusCode::PAYLOAD_TOO_LARGE, ErrorCode::BadRequest, "File is too large (max 512 MiB)");
    }
    let offset = header_str(&headers, UPLOAD_OFFSET_HEADER).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let Some(sha) = header_str(&headers, SHA256_HEADER)
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        return api_error(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, "X-Meshbridge-Sha256 header is required");
    };
    let name = header_str(&headers, UPLOAD_NAME_HEADER).map(percent_decode).unwrap_or_else(|| "input".into());
    let name = crate::util::sanitize_file_name(&name);

    let (part, done) = upload_paths(&engine, &id);
    let existing = engine.db.upload(&id).ok().flatten();
    if let Some(u) = &existing {
        if u.complete && u.sha256 == sha && u.size == length {
            return Json(UploadStatus { upload_id: id, offset: length, complete: true }).into_response();
        }
        if u.sha256 != sha || u.size != length {
            if offset != 0 {
                return api_error(StatusCode::CONFLICT, ErrorCode::BadRequest, "A different file was uploaded with this id");
            }
            let _ = tokio::fs::remove_file(&part).await;
            let _ = tokio::fs::remove_file(&done).await;
        }
    }
    let current = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    if offset != current {
        let mut resp = api_error(StatusCode::CONFLICT, ErrorCode::BadRequest, format!("Upload-Offset must be {current}"));
        resp.headers_mut().insert(UPLOAD_OFFSET_HEADER, HeaderValue::from(current));
        return resp;
    }
    let row = UploadRow { id: id.clone(), name, size: length, sha256: sha.clone(), received: current, complete: false, created_at: now_ms() };
    if let Err(e) = engine.db.put_upload(&row) {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, e.to_string());
    }

    let mut file = match tokio::fs::OpenOptions::new().create(true).append(true).open(&part).await {
        Ok(f) => f,
        Err(e) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, format!("can't store upload: {e}")),
    };
    let mut received = current;
    let mut stream = body.into_data_stream();
    let mut failure = None;
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(bytes) => {
                received += bytes.len() as u64;
                if received > length {
                    failure = Some(api_error(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, "More data than Upload-Length"));
                    break;
                }
                if let Err(e) = file.write_all(&bytes).await {
                    failure = Some(api_error(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, format!("write failed: {e}")));
                    break;
                }
            }
            Err(_) => break, // connection dropped: keep what arrived so the client can resume
        }
    }
    let _ = file.flush().await;
    drop(file);
    if let Some(resp) = failure {
        let _ = tokio::fs::remove_file(&part).await;
        let _ = engine.db.delete_upload(&id);
        return resp;
    }
    let received = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    if received < length {
        let _ = engine.db.put_upload(&UploadRow { received, ..row });
        return Json(UploadStatus { upload_id: id, offset: received, complete: false }).into_response();
    }
    match sha256_file(&part).await {
        Ok((actual, _)) if actual == sha => {
            if let Err(e) = tokio::fs::rename(&part, &done).await {
                return api_error(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, format!("can't store upload: {e}"));
            }
            let _ = engine.db.put_upload(&UploadRow { received, complete: true, ..row });
            Json(UploadStatus { upload_id: id, offset: received, complete: true }).into_response()
        }
        Ok(_) => {
            let _ = tokio::fs::remove_file(&part).await;
            let _ = engine.db.delete_upload(&id);
            api_error(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, "Checksum mismatch: the upload was corrupted, send it again")
        }
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> Option<IpAddr> {
        Some(s.parse().unwrap())
    }

    #[test]
    fn lists_the_tailscale_address_after_the_lan_one() {
        assert_eq!(
            address_list(ip("192.168.4.20"), ip("100.101.102.103"), ip("2001:db8::5")),
            ["192.168.4.20", "100.101.102.103", "2001:db8::5"]
        );
        // An exit node sends everything through Tailscale: one address, once.
        assert_eq!(address_list(ip("100.101.102.103"), ip("100.101.102.103"), None), ["100.101.102.103"]);
        assert_eq!(address_list(None, ip("100.101.102.103"), None), ["100.101.102.103"]);
    }

    #[test]
    fn without_tailscale_only_the_lan_address_is_listed() {
        assert_eq!(address_list(ip("192.168.4.20"), ip("192.168.4.20"), None), ["192.168.4.20"]);
        // A second network card can own the route; it still isn't a Tailscale address.
        assert_eq!(address_list(ip("192.168.4.20"), ip("10.0.0.7"), None), ["192.168.4.20"]);
        assert!(address_list(None, None, None).is_empty());
    }

    #[test]
    fn tailscale_range() {
        for (addr, expected) in [
            ("100.63.255.255", false),
            ("100.64.0.0", true),
            ("100.127.255.255", true),
            ("100.128.0.0", false),
            ("192.168.1.20", false),
            ("fd7a:115c:a1e0::1", false),
        ] {
            assert_eq!(is_tailscale(&addr.parse().unwrap()), expected, "{addr}");
        }
    }
}
