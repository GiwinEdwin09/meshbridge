//! The meshbridge wire protocol.
//!
//! Everything the dev app and the generator app say to each other is defined here, once.
//! TypeScript types are generated from these definitions by ts-rs (run `cargo test`), and every
//! message is documented in `docs/protocol.md` (a test checks that none is missing).
//!
//! Transport: one WebSocket per dev client (`/ws`) carrying JSON text frames, plus plain HTTP for
//! files. Timestamps are UTC unix milliseconds. Sizes are bytes.

mod http;
mod messages;
mod types;

pub use http::*;
pub use messages::*;
pub use types::*;

/// Major protocol version. Peers with a different major version refuse to talk.
pub const PROTOCOL_MAJOR: u32 = 1;
/// Minor protocol version. Additive changes only; peers tolerate a different minor.
pub const PROTOCOL_MINOR: u32 = 0;

/// Default TCP port the generator listens on.
pub const DEFAULT_PORT: u16 = 47800;

/// `"MAJOR.MINOR"` of this build.
pub fn protocol_version() -> String {
    format!("{PROTOCOL_MAJOR}.{PROTOCOL_MINOR}")
}

/// Major part of a `"MAJOR.MINOR"` version string.
pub fn major_of(version: &str) -> Option<u32> {
    version.trim().split('.').next()?.parse().ok()
}

/// Checks a peer's protocol version against ours. The error text is meant for the UI.
pub fn check_compatible(peer_version: &str) -> Result<(), String> {
    match major_of(peer_version) {
        Some(major) if major == PROTOCOL_MAJOR => Ok(()),
        Some(major) => Err(format!(
            "Protocol version mismatch: this app speaks v{}, the other side speaks v{peer_version}. \
             Update {} so both apps are on the same major version.",
            protocol_version(),
            if major > PROTOCOL_MAJOR { "this app" } else { "the other app" }
        )),
        None => Err(format!("The other side sent an unreadable protocol version: {peer_version:?}")),
    }
}

/// Current time as UTC unix milliseconds.
pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
