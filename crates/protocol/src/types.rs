use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

/// One step of a job's pipeline. `generate` is required and comes first; the others are optional
/// and run in this order.
#[derive(Serialize, Deserialize, TS, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StageKind {
    Generate,
    Refine,
    Texture,
    Postprocess,
}

impl StageKind {
    pub const ALL: [StageKind; 4] = [
        StageKind::Generate,
        StageKind::Refine,
        StageKind::Texture,
        StageKind::Postprocess,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            StageKind::Generate => "generate",
            StageKind::Refine => "refine",
            StageKind::Texture => "texture",
            StageKind::Postprocess => "postprocess",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// What kind of input an adapter accepts.
#[derive(Serialize, Deserialize, TS, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum InputKind {
    Image,
    Multiview,
    Text,
    Mesh,
}

impl InputKind {
    pub const ALL: [InputKind; 4] = [InputKind::Image, InputKind::Multiview, InputKind::Text, InputKind::Mesh];

    pub fn as_str(self) -> &'static str {
        match self {
            InputKind::Image => "image",
            InputKind::Multiview => "multiview",
            InputKind::Text => "text",
            InputKind::Mesh => "mesh",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// Lifecycle of a job. `done`, `failed` and `cancelled` are terminal.
#[derive(Serialize, Deserialize, TS, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum JobState {
    Queued,
    Running,
    Postprocessing,
    Done,
    Failed,
    Cancelled,
}

impl JobState {
    pub const ALL: [JobState; 6] = [
        JobState::Queued,
        JobState::Running,
        JobState::Postprocessing,
        JobState::Done,
        JobState::Failed,
        JobState::Cancelled,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            JobState::Queued => "queued",
            JobState::Running => "running",
            JobState::Postprocessing => "postprocessing",
            JobState::Done => "done",
            JobState::Failed => "failed",
            JobState::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, JobState::Done | JobState::Failed | JobState::Cancelled)
    }

    /// Running or post-processing: a worker process is alive for this job.
    pub fn is_active(self) -> bool {
        matches!(self, JobState::Running | JobState::Postprocessing)
    }
}

/// One input of a job: an uploaded file (image, multiview image, mesh) or a text prompt.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct JobInput {
    pub kind: InputKind,
    /// Original file name (for display and to keep the extension). For text inputs: `"prompt"`.
    pub name: String,
    /// Id returned by the upload endpoint. Required unless `kind` is `text`.
    pub upload_id: Option<String>,
    /// The prompt. Required when `kind` is `text`.
    pub text: Option<String>,
}

/// One stage of a job's pipeline: which adapter runs it, and with which parameter values.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct StageSpec {
    pub kind: StageKind,
    pub adapter_id: String,
    /// Values for the adapter's `[params]`, keyed by parameter name. Missing keys use defaults.
    pub params: Map<String, Value>,
}

/// What the dev app asks the generator to do.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct JobRequest {
    /// Optional human label, e.g. the input file name.
    pub label: Option<String>,
    pub inputs: Vec<JobInput>,
    /// Ordered pipeline. The first stage must be `generate`; each stage's output feeds the next.
    pub stages: Vec<StageSpec>,
}

/// A finished file the dev app can download.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq, Eq)]
#[ts(export)]
pub struct OutputFile {
    pub name: String,
    #[ts(type = "number")]
    pub size: u64,
    /// Lower-case hex SHA-256 of the file. The receiver must verify it.
    pub sha256: String,
    /// Path on the generator, relative to its base URL, e.g. `/jobs/<id>/files/model.glb`.
    pub url: String,
}

/// Live progress of a running job.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct Progress {
    /// Index into the job's `stages`.
    pub stage_index: u32,
    pub stage_kind: StageKind,
    pub adapter_id: String,
    /// Sub-stage name reported by the worker, e.g. `"shape"`.
    pub stage: String,
    pub step: u32,
    /// 0 when the worker does not know how many steps there are.
    pub total: u32,
    pub message: Option<String>,
}

/// Everything the generator knows about a job. The generator is the source of truth.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct JobInfo {
    pub id: String,
    /// The dev client that submitted the job.
    pub client_id: String,
    pub client_name: Option<String>,
    pub label: Option<String>,
    pub state: JobState,
    pub request: JobRequest,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number | null")]
    pub started_at: Option<i64>,
    #[ts(type = "number | null")]
    pub finished_at: Option<i64>,
    /// 0-based place in the queue while `queued`; `null` otherwise.
    pub position: Option<u32>,
    pub progress: Option<Progress>,
    /// Why the job failed or was cancelled.
    pub error: Option<String>,
    pub outputs: Vec<OutputFile>,
    /// True once the generator deleted the output files (retention), so they can't be fetched.
    pub outputs_expired: bool,
}

/// GPU an adapter needs.
#[derive(Serialize, Deserialize, TS, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GpuRequirement {
    /// An NVIDIA GPU with a working CUDA driver.
    Cuda,
    /// Uses a GPU if there is one, runs without.
    Any,
    /// CPU only.
    None,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct AdapterRequirements {
    pub gpu: GpuRequirement,
    pub min_vram_gb: Option<f64>,
    /// Allowed operating systems (`windows`, `linux`, `macos`); empty means any.
    pub os: Vec<String>,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ParamType {
    Int,
    Float,
    Bool,
    Enum,
    String,
}

/// One adapter parameter, from its `[params]` table. The dev app builds its form from these.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct ParamSpec {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub ty: ParamType,
    pub default: serde_json::Value,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    /// Allowed values for `enum` parameters.
    pub options: Vec<serde_json::Value>,
    pub help: Option<String>,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum AdapterSource {
    /// Shipped with the generator app.
    Bundled,
    /// Dropped into the user's adapters folder.
    User,
}

/// An installed adapter as the generator sees it, including whether it can run on this machine.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct AdapterInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: StageKind,
    pub description: Option<String>,
    pub inputs: Vec<InputKind>,
    /// File formats it produces, e.g. `["glb"]`.
    pub outputs: Vec<String>,
    pub requirements: AdapterRequirements,
    /// Parameters in manifest order.
    pub params: Vec<ParamSpec>,
    /// False when this machine can't run it; `unavailable_reason` says why.
    pub available: bool,
    pub unavailable_reason: Option<String>,
    pub source: AdapterSource,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct GpuStats {
    pub index: u32,
    pub name: String,
    pub util_pct: Option<f32>,
    #[ts(type = "number")]
    pub vram_used: u64,
    #[ts(type = "number")]
    pub vram_total: u64,
    pub temp_c: Option<f32>,
    pub power_w: Option<f32>,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct CpuStats {
    pub usage_pct: f32,
    pub cores: u32,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct RamStats {
    #[ts(type = "number")]
    pub used: u64,
    #[ts(type = "number")]
    pub total: u64,
}

/// One resource sample from the generator machine (about once a second).
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct Stats {
    #[ts(type = "number")]
    pub timestamp: i64,
    /// One entry per NVIDIA GPU; empty when GPU stats are unavailable.
    pub gpu: Vec<GpuStats>,
    /// Why there are no GPU stats (no NVML, no NVIDIA driver, macOS, ...).
    pub gpu_note: Option<String>,
    pub cpu: CpuStats,
    pub ram: RamStats,
}
