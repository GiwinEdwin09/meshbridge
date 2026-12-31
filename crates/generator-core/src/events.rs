//! Types the generator app's own UI uses (not sent to dev apps, except `Wire`).

use meshbridge_protocol::{JobInfo, ServerMessage, Stats};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::adapters::AdapterStatus;
use crate::install::AdapterSetup;
use crate::machine::MachineInfo;
use crate::settings::GeneratorSettings;

/// Everything that happens inside the generator, for the local UI and the WebSocket sessions.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum GeneratorEvent {
    /// A protocol message for dev clients (job changes, progress, stats, adapters).
    Wire { message: ServerMessage },
    /// A log line from the generator or a worker.
    Log { line: LogLine },
    /// Connected dev apps changed.
    Clients { clients: Vec<ConnectedClient> },
    /// The server started, stopped or failed to bind.
    Server { status: ServerStatus },
    /// The pairing code or the list of paired apps changed.
    Pairing { pairing: PairingInfo },
    /// Adapter folders were rescanned (includes invalid ones, with errors).
    Adapters { statuses: Vec<AdapterStatus>, machine: MachineInfo },
    /// An adapter's install started, moved on or ended.
    Setup { adapter_id: String, setup: AdapterSetup },
    /// Every token was revoked; sessions must close.
    TokensRevoked {},
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct LogLine {
    #[ts(type = "number")]
    pub timestamp: i64,
    /// `debug`, `info`, `warn` or `error`.
    pub level: String,
    pub job_id: Option<String>,
    /// `generator`, `worker`, `stderr`, or `install:<adapter id>` while installing an adapter.
    pub source: String,
    pub message: String,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct ConnectedClient {
    pub client_id: String,
    pub client_name: Option<String>,
    pub address: String,
    pub app_version: String,
    #[ts(type = "number")]
    pub connected_at: i64,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq, Default)]
#[ts(export)]
pub struct ServerStatus {
    /// Socket addresses the server listens on.
    pub listening: Vec<String>,
    pub port: u16,
    /// Addresses a dev app can use (best guess): LAN, e.g. `192.168.1.20`, then Tailscale if it's running.
    pub lan_addresses: Vec<String>,
    /// Why the server isn't running, if it isn't.
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct PairedClient {
    pub client_id: String,
    pub client_name: Option<String>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number | null")]
    pub last_used_at: Option<i64>,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct PairingInfo {
    /// The current single-use pairing code.
    pub code: String,
    #[ts(type = "number")]
    pub expires_at: i64,
    pub paired: Vec<PairedClient>,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct AdapterFolders {
    pub bundled: Option<String>,
    pub user: String,
}

/// Full state for the generator UI on start-up; afterwards it follows `GeneratorEvent`s.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct GeneratorSnapshot {
    pub generator_id: String,
    pub version: String,
    pub protocol_version: String,
    pub settings: GeneratorSettings,
    pub machine: MachineInfo,
    pub jobs: Vec<JobInfo>,
    pub adapters: Vec<AdapterStatus>,
    pub adapter_folders: AdapterFolders,
    pub clients: Vec<ConnectedClient>,
    pub server: ServerStatus,
    pub pairing: PairingInfo,
    pub stats_history: Vec<Stats>,
    pub logs: Vec<LogLine>,
    pub data_dir: String,
}
