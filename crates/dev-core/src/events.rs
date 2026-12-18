//! What the dev core tells its UI. Exported to TypeScript like the wire types.

use meshbridge_protocol::*;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::store::{DevSettings, ResultRecord, SavedConnection};

/// State of the connection to the selected generator.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export)]
pub enum ConnectionStatus {
    /// No generator selected, or the user disconnected.
    Idle {},
    /// Opening the connection (`attempt` counts since the last success).
    Connecting { attempt: u32 },
    Connected { generator_name: String, generator_version: String, protocol_version: String },
    /// The connection failed or dropped; the next attempt starts at `retry_at`.
    Retrying {
        attempt: u32,
        #[ts(type = "number")]
        retry_at: i64,
        error: String,
    },
    /// Stopped retrying: the user has to act (pair again, update one of the apps).
    Failed { code: Option<ErrorCode>, error: String },
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TransferDirection {
    Upload,
    Download,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TransferState {
    Active,
    Done,
    Failed,
}

/// An upload of an input file or a download of an output file.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct Transfer {
    pub id: String,
    pub direction: TransferDirection,
    pub job_id: Option<String>,
    pub name: String,
    #[ts(type = "number")]
    pub done: u64,
    #[ts(type = "number")]
    pub total: u64,
    pub state: TransferState,
    pub error: Option<String>,
}

/// One input for a new job, as the UI picked it.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct LocalInput {
    pub kind: InputKind,
    /// File on this machine (image, multiview image, mesh).
    pub path: Option<String>,
    /// Prompt, for `text` inputs.
    pub text: Option<String>,
}

/// A job as the UI submits it: local files instead of upload ids.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct SubmitRequest {
    pub label: Option<String>,
    pub inputs: Vec<LocalInput>,
    pub stages: Vec<StageSpec>,
}

/// Everything the UI needs to draw itself from scratch.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct DevSnapshot {
    pub app_version: String,
    pub protocol_version: String,
    pub settings: DevSettings,
    /// The folder results are saved in (the setting, or the default).
    pub output_dir: String,
    pub connection: Option<SavedConnection>,
    pub status: ConnectionStatus,
    pub jobs: Vec<JobInfo>,
    pub adapters: Vec<AdapterInfo>,
    pub transfers: Vec<Transfer>,
    pub history: Vec<ResultRecord>,
    pub stats: Option<Stats>,
}

/// Incremental updates. The UI applies them to its copy of [`DevSnapshot`].
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum DevEvent {
    Status { status: ConnectionStatus, connection: Option<SavedConnection> },
    /// Full queue and adapter list (after connecting or a re-sync).
    Synced { jobs: Vec<JobInfo>, adapters: Vec<AdapterInfo> },
    /// A job was added or changed; replace the UI's copy.
    Job { job: JobInfo },
    Progress { job_id: String, progress: Progress },
    JobRemoved { job_id: String },
    /// Queued jobs in their new order.
    Order { job_ids: Vec<String> },
    Adapters { adapters: Vec<AdapterInfo> },
    Stats { stats: Stats },
    Transfer { transfer: Transfer },
    /// A finished job's files were downloaded and verified.
    Result { record: ResultRecord },
    HistoryRemoved { job_id: String },
    Settings { settings: DevSettings, output_dir: String },
    /// Something the user should know about (errors from the generator, failed downloads).
    Notice { level: String, message: String, job_id: Option<String> },
}
