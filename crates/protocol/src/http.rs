//! HTTP endpoints, headers and bodies.
//!
//! | Method | Path                          | Auth   | Purpose                                   |
//! |--------|-------------------------------|--------|-------------------------------------------|
//! | GET    | `/health`                     | none   | Liveness + identity + protocol version    |
//! | POST   | `/pair`                       | none   | Exchange a pairing code for a token       |
//! | GET    | `/ws`                         | hello  | WebSocket; first message must be `hello`  |
//! | HEAD   | `/uploads/{upload_id}`        | bearer | How many bytes of an upload arrived       |
//! | PUT    | `/uploads/{upload_id}`        | bearer | Upload (or resume) an input file          |
//! | GET    | `/jobs/{job_id}/files/{name}` | bearer | Download an output file (supports Range)  |

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::messages::ErrorCode;

pub const HEALTH_PATH: &str = "/health";
pub const PAIR_PATH: &str = "/pair";
pub const WS_PATH: &str = "/ws";

/// Lower-case hex SHA-256 of the whole file, sent with every upload chunk.
pub const SHA256_HEADER: &str = "x-meshbridge-sha256";
/// Byte offset where this upload chunk starts (resume). Also returned by `HEAD /uploads/{id}`.
pub const UPLOAD_OFFSET_HEADER: &str = "upload-offset";
/// `true` or `false`: whether an upload is complete (returned by `HEAD /uploads/{id}`).
pub const UPLOAD_COMPLETE_HEADER: &str = "upload-complete";
/// Total size of the file being uploaded, in bytes.
pub const UPLOAD_LENGTH_HEADER: &str = "upload-length";
/// Original file name of an upload, percent-encoded UTF-8.
pub const UPLOAD_NAME_HEADER: &str = "x-meshbridge-filename";

/// Max size of one uploaded input file.
pub const MAX_UPLOAD_BYTES: u64 = 512 * 1024 * 1024;

pub fn upload_path(upload_id: &str) -> String {
    format!("/uploads/{}", percent_encode(upload_id))
}

pub fn job_file_path(job_id: &str, file_name: &str) -> String {
    format!("/jobs/{}/files/{}", percent_encode(job_id), percent_encode(file_name))
}

/// Percent-encodes everything except RFC 3986 unreserved characters.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Reverses [`percent_encode`]. Invalid sequences are kept as-is; invalid UTF-8 is replaced.
pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `GET /health`
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct HealthResponse {
    pub ok: bool,
    pub name: String,
    pub generator_id: String,
    pub version: String,
    pub protocol_version: String,
}

/// `POST /pair` body.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct PairRequest {
    /// The short code shown in the generator app.
    pub code: String,
    pub client_id: String,
    pub client_name: String,
    pub protocol_version: String,
}

/// `POST /pair` success body. Store `token` in the OS keychain; never log it.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct PairResponse {
    pub token: String,
    pub generator_id: String,
    pub generator_name: String,
}

/// `PUT /uploads/{id}` success body (also used for partial chunks).
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct UploadStatus {
    pub upload_id: String,
    /// Bytes stored so far.
    #[ts(type = "number")]
    pub offset: u64,
    /// True once the whole file arrived and its SHA-256 matched.
    pub complete: bool,
}

/// Body of every non-2xx HTTP response.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
}
