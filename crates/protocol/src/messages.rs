use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::types::*;

/// Every WebSocket message from a dev client: the sender's `client_id` plus one command.
///
/// On the wire the two are merged into one JSON object:
/// `{"client_id": "…", "type": "cancel_job", "job_id": "…"}`.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct ClientMessage {
    pub client_id: String,
    #[serde(flatten)]
    pub body: ClientBody,
}

impl ClientMessage {
    pub fn new(client_id: impl Into<String>, body: ClientBody) -> Self {
        Self { client_id: client_id.into(), body }
    }
}

/// Commands a dev client sends. The first message on a connection must be `hello`.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum ClientBody {
    /// Opens the session. Anything else before a valid `hello` closes the connection.
    Hello {
        protocol_version: String,
        app_version: String,
        /// Long-lived token from pairing.
        token: String,
        client_name: Option<String>,
    },
    /// Queue a job. Inputs must already be uploaded. Answered by `job_accepted` or `error`
    /// carrying the same `request_id`.
    SubmitJob { request_id: String, job: JobRequest },
    /// Cancel a queued or running job. A running job's whole process tree is killed.
    CancelJob { job_id: String },
    /// New order for queued jobs. Listed jobs go first, in this order; unlisted queued jobs keep
    /// their relative order after them.
    ReorderQueue { job_ids: Vec<String> },
    /// Delete a finished (done, failed or cancelled) job and its files on the generator.
    RemoveJob { job_id: String },
    /// Ask for the adapter list. Answered by `adapters_changed`.
    ListAdapters {},
    /// Ask for the full queue. Answered by `queue_snapshot`.
    ListJobs {},
    /// Start (`true`) or stop (`false`) receiving `stats` about once a second.
    SubscribeStats { enabled: bool },
    /// The client downloaded and verified a job's outputs; the generator may clean up its
    /// working files (outputs are kept until the retention period ends).
    ResultsFetched { job_id: String },
}

impl ClientBody {
    /// The `type` tag of this message on the wire.
    pub fn tag(&self) -> &'static str {
        match self {
            ClientBody::Hello { .. } => "hello",
            ClientBody::SubmitJob { .. } => "submit_job",
            ClientBody::CancelJob { .. } => "cancel_job",
            ClientBody::ReorderQueue { .. } => "reorder_queue",
            ClientBody::RemoveJob { .. } => "remove_job",
            ClientBody::ListAdapters {} => "list_adapters",
            ClientBody::ListJobs {} => "list_jobs",
            ClientBody::SubscribeStats { .. } => "subscribe_stats",
            ClientBody::ResultsFetched { .. } => "results_fetched",
        }
    }
}

/// Error codes used in `error` messages and HTTP error bodies.
#[derive(Serialize, Deserialize, TS, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ErrorCode {
    /// Major protocol versions differ. The connection is closed after this message.
    ProtocolMismatch,
    /// Missing, wrong or revoked token, or a bad pairing code.
    Unauthorized,
    /// The message or request is malformed or fails validation.
    BadRequest,
    /// Unknown job, upload or file.
    NotFound,
    /// The job is not in a state that allows this (e.g. removing a running job).
    InvalidState,
    /// The requested adapter is missing or can't run on this machine.
    AdapterUnavailable,
    /// Too many attempts (pairing).
    RateLimited,
    /// Something went wrong on the generator.
    Internal,
}

/// Messages the generator sends to a dev client.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum ServerMessage {
    /// Reply to a valid `hello`: who the generator is plus the full queue and adapter list.
    /// Sent again after every reconnect, so the client can re-sync from scratch.
    Welcome {
        protocol_version: String,
        generator_version: String,
        generator_id: String,
        generator_name: String,
        jobs: Vec<JobInfo>,
        adapters: Vec<AdapterInfo>,
    },
    /// The job from `submit_job` with this `request_id` was queued.
    JobAccepted { request_id: String, job: JobInfo },
    /// A job changed state (queued, running, postprocessing, done, failed, cancelled).
    /// Carries the whole job so clients can replace their copy.
    JobState { job_id: String, state: JobState, error: Option<String>, job: JobInfo },
    /// Live progress of a running job, throttled to about 2 per second per job.
    JobProgress {
        job_id: String,
        #[serde(flatten)]
        progress: Progress,
    },
    /// The job's final files are ready to download. Sent just before `job_state` = `done`.
    JobOutput { job_id: String, files: Vec<OutputFile> },
    /// A job was removed from the generator.
    JobRemoved { job_id: String },
    /// Queued jobs in their new order (first runs next).
    QueueOrder { job_ids: Vec<String> },
    /// Reply to `list_jobs`: every job the generator knows.
    QueueSnapshot { jobs: Vec<JobInfo> },
    /// Resource sample, about once a second, to clients that subscribed.
    Stats(Stats),
    /// The adapter list changed (or reply to `list_adapters`).
    AdaptersChanged { adapters: Vec<AdapterInfo> },
    /// Something went wrong. `request_id`/`job_id` say what it refers to, when known.
    Error {
        code: ErrorCode,
        message: String,
        request_id: Option<String>,
        job_id: Option<String>,
    },
}

impl ServerMessage {
    /// The `type` tag of this message on the wire.
    pub fn tag(&self) -> &'static str {
        match self {
            ServerMessage::Welcome { .. } => "welcome",
            ServerMessage::JobAccepted { .. } => "job_accepted",
            ServerMessage::JobState { .. } => "job_state",
            ServerMessage::JobProgress { .. } => "job_progress",
            ServerMessage::JobOutput { .. } => "job_output",
            ServerMessage::JobRemoved { .. } => "job_removed",
            ServerMessage::QueueOrder { .. } => "queue_order",
            ServerMessage::QueueSnapshot { .. } => "queue_snapshot",
            ServerMessage::Stats(_) => "stats",
            ServerMessage::AdaptersChanged { .. } => "adapters_changed",
            ServerMessage::Error { .. } => "error",
        }
    }

    pub fn error(code: ErrorCode, message: impl Into<String>) -> Self {
        ServerMessage::Error { code, message: message.into(), request_id: None, job_id: None }
    }
}
