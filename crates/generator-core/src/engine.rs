//! The job engine: queue operations, the scheduler, running pipelines stage by stage,
//! pairing, connected clients, logs and housekeeping.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use meshbridge_protocol::{
    check_compatible, job_file_path, now_ms, AdapterInfo, AdapterSource, ErrorCode, InputKind, JobInfo, JobRequest,
    JobState, OutputFile, PairRequest, PairResponse, Progress, ServerMessage, StageKind, Stats,
};
use serde_json::json;
use tokio::sync::{broadcast, mpsc, Notify};
use tokio_util::sync::CancellationToken;

use crate::adapters::{resolve_params, Adapter, Registry, Runtime};
use crate::db::{Db, JobRow};
use crate::events::*;
use crate::install::InstallRun;
use crate::machine::{venv_python, MachineInfo};
use crate::settings::{DataPaths, GeneratorSettings};
use crate::util::{
    constant_time_eq, new_id, plain_path, random_code, random_token, safe_extension, sanitize_file_name, sha256_file, sha256_hex,
};
use crate::worker::{run_worker, WorkerEvent, WorkerSpec};

pub type ApiResult<T> = Result<T, (ErrorCode, String)>;

const PAIRING_TTL_MS: i64 = 10 * 60 * 1000;
const PAIRING_MAX_FAILURES: u32 = 5;
const PAIRING_LOCKOUT_MS: i64 = 60 * 1000;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);
const MAX_LOG_LINES: usize = 1000;
const MAX_STATS_HISTORY: usize = 300;
const UPLOAD_MAX_AGE_MS: i64 = 24 * 3600 * 1000;

struct PairingState {
    code: String,
    expires_at: i64,
    failures: u32,
    locked_until: i64,
}

pub struct Engine {
    pub(crate) db: Db,
    pub(crate) paths: DataPaths,
    pub(crate) generator_id: String,
    pub(crate) version: String,
    settings: RwLock<GeneratorSettings>,
    registry: RwLock<Registry>,
    pub(crate) adapter_dirs: Vec<(PathBuf, AdapterSource)>,
    pub(crate) envs_root: PathBuf,
    bundled_uv: Option<PathBuf>,
    machine: RwLock<MachineInfo>,
    events: broadcast::Sender<GeneratorEvent>,
    progress: Mutex<HashMap<String, Progress>>,
    running: Mutex<HashMap<String, CancellationToken>>,
    /// Installs in progress, and the last failed one of each adapter.
    pub(crate) installs: Mutex<HashMap<String, InstallRun>>,
    /// Held while scanning, so a slow scan can't overwrite the result of a newer one.
    scan_lock: tokio::sync::Mutex<()>,
    wake: Notify,
    keep_awake: Mutex<Option<keepawake::KeepAwake>>,
    clients: Mutex<HashMap<u64, ConnectedClient>>,
    stats_history: Mutex<VecDeque<Stats>>,
    logs: Mutex<VecDeque<LogLine>>,
    pairing: Mutex<PairingState>,
    pub(crate) server_status: Mutex<ServerStatus>,
    pub(crate) shutdown: CancellationToken,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn internal(e: impl std::fmt::Display) -> (ErrorCode, String) {
    (ErrorCode::Internal, e.to_string())
}

pub(crate) enum JobEnd {
    Cancelled,
    Failed(String),
}

impl Engine {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        db: Db,
        paths: DataPaths,
        generator_id: String,
        version: String,
        settings: GeneratorSettings,
        registry: Registry,
        adapter_dirs: Vec<(PathBuf, AdapterSource)>,
        envs_root: PathBuf,
        bundled_uv: Option<PathBuf>,
        machine: MachineInfo,
    ) -> Self {
        let (events, _) = broadcast::channel(1024);
        Self {
            db,
            paths,
            generator_id,
            version,
            settings: RwLock::new(settings),
            registry: RwLock::new(registry),
            adapter_dirs,
            envs_root,
            bundled_uv,
            machine: RwLock::new(machine),
            events,
            progress: Mutex::new(HashMap::new()),
            running: Mutex::new(HashMap::new()),
            installs: Mutex::new(HashMap::new()),
            scan_lock: tokio::sync::Mutex::new(()),
            wake: Notify::new(),
            keep_awake: Mutex::new(None),
            clients: Mutex::new(HashMap::new()),
            stats_history: Mutex::new(VecDeque::new()),
            logs: Mutex::new(VecDeque::new()),
            pairing: Mutex::new(PairingState { code: random_code(), expires_at: now_ms() + PAIRING_TTL_MS, failures: 0, locked_until: 0 }),
            server_status: Mutex::new(ServerStatus::default()),
            shutdown: CancellationToken::new(),
        }
    }

    // ------------------------------------------------------------ events, logs

    pub fn subscribe(&self) -> broadcast::Receiver<GeneratorEvent> {
        self.events.subscribe()
    }

    pub(crate) fn emit(&self, ev: GeneratorEvent) {
        let _ = self.events.send(ev);
    }

    fn wire(&self, message: ServerMessage) {
        self.emit(GeneratorEvent::Wire { message });
    }

    pub fn log(&self, level: &str, job_id: Option<&str>, source: &str, message: impl Into<String>) {
        let message = message.into();
        match level {
            "error" => tracing::error!(job = job_id, "{source}: {message}"),
            "warn" => tracing::warn!(job = job_id, "{source}: {message}"),
            "debug" => tracing::debug!(job = job_id, "{source}: {message}"),
            _ => tracing::info!(job = job_id, "{source}: {message}"),
        }
        let line = LogLine {
            timestamp: now_ms(),
            level: level.to_string(),
            job_id: job_id.map(str::to_string),
            source: source.to_string(),
            message,
        };
        {
            let mut logs = lock(&self.logs);
            logs.push_back(line.clone());
            while logs.len() > MAX_LOG_LINES {
                logs.pop_front();
            }
        }
        self.emit(GeneratorEvent::Log { line });
    }

    pub fn logs(&self) -> Vec<LogLine> {
        lock(&self.logs).iter().cloned().collect()
    }

    pub(crate) fn push_stats(&self, stats: Stats) {
        {
            let mut h = lock(&self.stats_history);
            h.push_back(stats.clone());
            while h.len() > MAX_STATS_HISTORY {
                h.pop_front();
            }
        }
        self.wire(ServerMessage::Stats(stats));
    }

    pub fn stats_history(&self) -> Vec<Stats> {
        lock(&self.stats_history).iter().cloned().collect()
    }

    // ------------------------------------------------------------ settings, machine, adapters

    pub fn settings(&self) -> GeneratorSettings {
        self.settings.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(crate) fn set_settings(&self, s: GeneratorSettings) {
        *self.settings.write().unwrap_or_else(|e| e.into_inner()) = s;
        self.update_keep_awake();
        self.wake.notify_one();
    }

    pub fn machine(&self) -> MachineInfo {
        self.machine.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn name(&self) -> String {
        self.settings().name
    }

    /// Adapter list for dev clients.
    pub fn adapters(&self) -> Vec<AdapterInfo> {
        self.registry.read().unwrap_or_else(|e| e.into_inner()).infos()
    }

    pub fn adapter_statuses(&self) -> Vec<crate::adapters::AdapterStatus> {
        let mut statuses = self.registry.read().unwrap_or_else(|e| e.into_inner()).statuses();
        for s in &mut statuses {
            if let (Some(info), Some(setup)) = (&s.info, &mut s.setup) {
                self.add_install_state(&info.id, setup);
            }
        }
        statuses
    }

    pub(crate) fn adapter(&self, id: &str) -> Option<Adapter> {
        self.registry.read().unwrap_or_else(|e| e.into_inner()).get(id).cloned()
    }

    /// Re-detects Python/Blender/GPUs and rescans the adapter folders.
    pub async fn rescan_adapters(&self) {
        let s = self.settings();
        let machine =
            crate::machine::detect(s.python_path.as_deref(), s.blender_path.as_deref(), self.bundled_uv.as_deref()).await;
        *self.machine.write().unwrap_or_else(|e| e.into_inner()) = machine;
        self.scan_adapters().await;
        self.log("info", None, "generator", format!("Adapters rescanned: {} found", self.adapter_statuses().len()));
    }

    /// Reads the adapter folders and environments again and tells everyone what changed.
    pub(crate) async fn scan_adapters(&self) {
        let _guard = self.scan_lock.lock().await;
        let (dirs, envs, m2) = (self.adapter_dirs.clone(), self.envs_root.clone(), self.machine());
        let registry = tokio::task::spawn_blocking(move || Registry::scan(&dirs, &m2, &envs)).await.unwrap_or_default();
        self.publish_adapters(Some(registry));
    }

    /// Puts a new registry in place (or keeps the current one), greys out adapters that are being
    /// installed right now, and tells everyone.
    pub(crate) fn publish_adapters(&self, new: Option<Registry>) {
        let before = self.adapters();
        {
            let mut registry = self.registry.write().unwrap_or_else(|e| e.into_inner());
            if let Some(new) = new {
                *registry = new;
            }
            for (id, run) in lock(&self.installs).iter().filter(|(_, run)| run.is_active()) {
                registry.block(id, run.blocked_reason());
            }
        }
        let after = self.adapters();
        self.emit(GeneratorEvent::Adapters { statuses: self.adapter_statuses(), machine: self.machine() });
        if before != after {
            self.wire(ServerMessage::AdaptersChanged { adapters: after });
        }
    }

    // ------------------------------------------------------------ jobs: reading

    /// Adds live progress to running jobs. Failed and cancelled jobs keep their last progress
    /// (until a restart) so the UI can show where they stopped.
    fn with_progress(&self, mut info: JobInfo) -> JobInfo {
        if info.state.is_active() || matches!(info.state, JobState::Failed | JobState::Cancelled) {
            info.progress = lock(&self.progress).get(&info.id).cloned();
        }
        info
    }

    /// Folder of one job: inputs, per-stage work folders and outputs.
    pub fn job_dir(&self, id: &str) -> PathBuf {
        self.paths.job_dir(id)
    }

    pub fn job(&self, id: &str) -> Option<JobInfo> {
        self.db.job(id).ok().flatten().map(|r| self.with_progress(r.to_info()))
    }

    pub fn jobs(&self) -> Vec<JobInfo> {
        match self.db.jobs() {
            Ok(rows) => rows.into_iter().map(|r| self.with_progress(r.to_info())).collect(),
            Err(e) => {
                tracing::error!("listing jobs failed: {e}");
                vec![]
            }
        }
    }

    fn broadcast_state(&self, id: &str) {
        if let Some(job) = self.job(id) {
            self.wire(ServerMessage::JobState { job_id: job.id.clone(), state: job.state, error: job.error.clone(), job });
        }
    }

    fn broadcast_queue_order(&self) {
        if let Ok(job_ids) = self.db.queued_ids() {
            self.wire(ServerMessage::QueueOrder { job_ids });
        }
    }

    // ------------------------------------------------------------ jobs: commands

    /// Validates and queues a job. Inputs must already be uploaded.
    pub fn submit(&self, client_id: &str, client_name: Option<&str>, mut request: JobRequest) -> ApiResult<JobInfo> {
        if request.stages.is_empty() {
            return Err((ErrorCode::BadRequest, "A job needs at least a generate stage".into()));
        }
        if request.stages[0].kind != StageKind::Generate {
            return Err((ErrorCode::BadRequest, "The first stage must be generate".into()));
        }
        if request.stages.windows(2).any(|w| w[0].kind >= w[1].kind) {
            return Err((
                ErrorCode::BadRequest,
                "Stages must be in the order generate, refine, texture, postprocess, each at most once".into(),
            ));
        }
        for stage in request.stages.iter_mut() {
            let adapter = self.adapter(&stage.adapter_id).ok_or_else(|| {
                (ErrorCode::AdapterUnavailable, format!("Adapter \"{}\" is not installed on this generator", stage.adapter_id))
            })?;
            if adapter.info.kind != stage.kind {
                return Err((
                    ErrorCode::BadRequest,
                    format!("{} is a {} adapter, not {}", adapter.info.name, adapter.info.kind.as_str(), stage.kind.as_str()),
                ));
            }
            if !adapter.info.available {
                return Err((
                    ErrorCode::AdapterUnavailable,
                    format!(
                        "{} can't run on this generator: {}",
                        adapter.info.name,
                        adapter.info.unavailable_reason.clone().unwrap_or_default()
                    ),
                ));
            }
            stage.params = resolve_params(&adapter.info.params, &stage.params)
                .map_err(|e| (ErrorCode::BadRequest, format!("{}: {e}", adapter.info.name)))?;
        }

        if request.inputs.is_empty() {
            return Err((ErrorCode::BadRequest, "A job needs at least one input".into()));
        }
        let generator = self.adapter(&request.stages[0].adapter_id).expect("checked above");
        let id = new_id();
        let inputs_dir = self.paths.job_dir(&id).join("inputs");
        let mut copies: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (i, input) in request.inputs.iter().enumerate() {
            if !generator.info.inputs.contains(&input.kind) {
                return Err((
                    ErrorCode::BadRequest,
                    format!("{} doesn't accept {} inputs", generator.info.name, input.kind.as_str()),
                ));
            }
            if input.kind == InputKind::Text {
                if input.text.as_deref().is_none_or(|t| t.trim().is_empty()) {
                    return Err((ErrorCode::BadRequest, "Text input is empty".into()));
                }
                continue;
            }
            let upload_id = input.upload_id.as_deref().ok_or((ErrorCode::BadRequest, "File input without upload_id".into()))?;
            let upload = self.db.upload(upload_id).map_err(internal)?;
            if !upload.is_some_and(|u| u.complete) {
                return Err((ErrorCode::BadRequest, format!("Upload {upload_id} is missing or incomplete")));
            }
            let src = self.paths.uploads.join(format!("{upload_id}.bin"));
            copies.push((src, inputs_dir.join(input_file_name(i, &input.name))));
        }

        std::fs::create_dir_all(&inputs_dir).map_err(internal)?;
        for (src, dst) in &copies {
            if std::fs::hard_link(src, dst).is_err() {
                std::fs::copy(src, dst).map_err(|e| internal(format!("copying input failed: {e}")))?;
            }
        }

        let label = request
            .label
            .clone()
            .filter(|l| !l.trim().is_empty())
            .or_else(|| request.inputs.first().map(|i| if i.kind == InputKind::Text { i.text.clone().unwrap_or_default() } else { i.name.clone() }));
        let row = JobRow {
            id: id.clone(),
            client_id: client_id.to_string(),
            client_name: client_name.map(str::to_string),
            label,
            state: JobState::Queued,
            position: None,
            request,
            created_at: now_ms(),
            started_at: None,
            finished_at: None,
            error: None,
            outputs: vec![],
            outputs_expired: false,
            fetched_at: None,
        };
        self.db.insert_job(&row).map_err(internal)?;
        self.log("info", Some(&id), "generator", format!("Queued \"{}\" from {}", row.label.clone().unwrap_or_default(), client_name.unwrap_or(client_id)));
        self.broadcast_state(&id);
        self.wake.notify_one();
        self.job(&id).ok_or_else(|| internal("job vanished"))
    }

    pub fn cancel(&self, id: &str) -> ApiResult<()> {
        if let Some(token) = lock(&self.running).get(id) {
            token.cancel();
            self.log("info", Some(id), "generator", "Cancelling: stopping the worker process tree");
            return Ok(());
        }
        let row = self.db.job(id).map_err(internal)?.ok_or((ErrorCode::NotFound, format!("No job {id}")))?;
        match row.state {
            JobState::Queued => {
                self.db.set_state(id, JobState::Cancelled, Some("Cancelled before it started"), now_ms()).map_err(internal)?;
                self.log("info", Some(id), "generator", "Cancelled while queued");
                self.broadcast_state(id);
                self.broadcast_queue_order();
                Ok(())
            }
            s if s.is_terminal() => Err((ErrorCode::InvalidState, "The job already finished".into())),
            _ => Err((ErrorCode::InvalidState, "The job is starting; try again in a moment".into())),
        }
    }

    pub fn reorder(&self, ids: &[String]) -> ApiResult<()> {
        let queued = self.db.queued_ids().map_err(internal)?;
        let queued_set: HashSet<&String> = queued.iter().collect();
        let mut seen = HashSet::new();
        let mut order: Vec<String> =
            ids.iter().filter(|id| queued_set.contains(id) && seen.insert((*id).clone())).cloned().collect();
        order.extend(queued.iter().filter(|id| !seen.contains(*id)).cloned());
        self.db.set_queue_order(&order).map_err(internal)?;
        self.wire(ServerMessage::QueueOrder { job_ids: order });
        Ok(())
    }

    /// Deletes a finished job and its files on this machine.
    pub async fn remove(&self, id: &str) -> ApiResult<()> {
        let row = self.db.job(id).map_err(internal)?.ok_or((ErrorCode::NotFound, format!("No job {id}")))?;
        if !row.state.is_terminal() || lock(&self.running).contains_key(id) {
            return Err((ErrorCode::InvalidState, "Cancel the job before removing it".into()));
        }
        let dir = self.paths.job_dir(id);
        let _ = tokio::task::spawn_blocking(move || remove_dir_quietly(&dir)).await;
        self.db.delete_job(id).map_err(internal)?;
        lock(&self.progress).remove(id);
        self.wire(ServerMessage::JobRemoved { job_id: id.to_string() });
        Ok(())
    }

    /// The client has the outputs: delete inputs and intermediate stage folders (outputs stay
    /// until retention ends).
    pub async fn results_fetched(&self, id: &str) -> ApiResult<()> {
        let row = self.db.job(id).map_err(internal)?.ok_or((ErrorCode::NotFound, format!("No job {id}")))?;
        self.db.mark_fetched(id, now_ms()).map_err(internal)?;
        if row.state.is_terminal() {
            let dir = self.paths.job_dir(id);
            let _ = tokio::task::spawn_blocking(move || clean_work_dirs(&dir)).await;
        }
        Ok(())
    }

    // ------------------------------------------------------------ scheduler

    pub(crate) async fn run_scheduler(self: Arc<Self>) {
        loop {
            self.start_ready_jobs();
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                _ = self.shutdown.cancelled() => break,
            }
        }
    }

    fn start_ready_jobs(self: &Arc<Self>) {
        if self.shutdown.is_cancelled() {
            return;
        }
        loop {
            let mut running = lock(&self.running);
            if running.len() >= self.settings().max_concurrent.max(1) as usize {
                return;
            }
            let next = match self.db.queued_ids() {
                Ok(ids) => ids.into_iter().find(|id| !running.contains_key(id)),
                Err(e) => {
                    tracing::error!("reading queue failed: {e}");
                    return;
                }
            };
            let Some(id) = next else { return };
            let token = CancellationToken::new();
            running.insert(id.clone(), token.clone());
            if let Err(e) = self.db.set_state(&id, JobState::Running, None, now_ms()) {
                tracing::error!("starting job {id} failed: {e}");
                running.remove(&id);
                return;
            }
            drop(running);
            self.update_keep_awake();
            let engine = self.clone();
            tokio::spawn(async move { engine.run_job(id, token).await });
        }
    }

    pub(crate) fn update_keep_awake(&self) {
        let busy = !lock(&self.running).is_empty() || self.is_installing();
        let want = busy && self.settings().keep_awake;
        let mut guard = lock(&self.keep_awake);
        if want && guard.is_none() {
            match keepawake::Builder::default()
                .idle(true)
                .sleep(true)
                .reason("Generating a 3D model")
                .app_name("meshbridge generator")
                .app_reverse_domain("com.meshbridge.generator")
                .create()
            {
                Ok(k) => *guard = Some(k),
                Err(e) => tracing::warn!("couldn't keep the machine awake: {e}"),
            }
        } else if !want && guard.is_some() {
            *guard = None;
        }
    }

    async fn run_job(self: Arc<Self>, id: String, token: CancellationToken) {
        self.broadcast_state(&id);
        let started = std::time::Instant::now();
        let result = self.clone().execute(&id, &token).await;
        let now = now_ms();
        match result {
            Ok(files) => {
                let _ = self.db.set_outputs(&id, &files);
                self.wire(ServerMessage::JobOutput { job_id: id.clone(), files: files.clone() });
                let _ = self.db.set_state(&id, JobState::Done, None, now);
                self.log("info", Some(&id), "generator", format!("Done in {:.1}s: {} file(s)", started.elapsed().as_secs_f32(), files.len()));
            }
            Err(JobEnd::Cancelled) => {
                let _ = self.db.set_state(&id, JobState::Cancelled, Some("Cancelled"), now);
                self.log("info", Some(&id), "generator", "Cancelled");
            }
            Err(JobEnd::Failed(msg)) => {
                let _ = self.db.set_state(&id, JobState::Failed, Some(&msg), now);
                self.log("error", Some(&id), "generator", format!("Failed: {msg}"));
            }
        }
        if self.db.job(&id).ok().flatten().is_some_and(|r| r.state == JobState::Done) {
            lock(&self.progress).remove(&id);
        }
        lock(&self.running).remove(&id);
        self.broadcast_state(&id);
        self.update_keep_awake();
        self.wake.notify_one();
    }

    fn set_progress(&self, id: &str, p: Progress) {
        lock(&self.progress).insert(id.to_string(), p);
    }

    fn send_progress(&self, id: &str) {
        if let Some(progress) = lock(&self.progress).get(id).cloned() {
            self.wire(ServerMessage::JobProgress { job_id: id.to_string(), progress });
        }
    }

    async fn execute(self: Arc<Self>, id: &str, token: &CancellationToken) -> Result<Vec<OutputFile>, JobEnd> {
        let row = self.db.job(id).ok().flatten().ok_or_else(|| JobEnd::Failed("job record disappeared".into()))?;
        let job_dir = self.paths.job_dir(id);
        let grace = Duration::from_secs(self.settings().cancel_grace_secs as u64);

        // Inputs of the first stage: the uploaded files (copied at submit) and text prompts.
        let mut stage_inputs: Vec<serde_json::Value> = row
            .request
            .inputs
            .iter()
            .enumerate()
            .map(|(i, input)| {
                if input.kind == InputKind::Text {
                    json!({"kind": "text", "name": input.name, "path": null, "text": input.text})
                } else {
                    let path = job_dir.join("inputs").join(input_file_name(i, &input.name));
                    json!({"kind": input.kind.as_str(), "name": input.name, "path": path, "text": null})
                }
            })
            .collect();
        let mut outputs: Vec<PathBuf> = Vec::new();

        for (index, stage) in row.request.stages.iter().enumerate() {
            if token.is_cancelled() {
                return Err(JobEnd::Cancelled);
            }
            let adapter = self
                .adapter(&stage.adapter_id)
                .ok_or_else(|| JobEnd::Failed(format!("Adapter \"{}\" is no longer installed", stage.adapter_id)))?;
            if !adapter.info.available {
                return Err(JobEnd::Failed(format!(
                    "{} can't run here: {}",
                    adapter.info.name,
                    adapter.info.unavailable_reason.unwrap_or_default()
                )));
            }
            if stage.kind == StageKind::Postprocess {
                let _ = self.db.set_state(id, JobState::Postprocessing, None, now_ms());
                self.broadcast_state(id);
            }

            let stage_dir = job_dir.join(format!("s{index}"));
            let out_dir = stage_dir.join("out");
            let work_dir = stage_dir.join("work");
            for d in [&out_dir, &work_dir] {
                std::fs::create_dir_all(d).map_err(|e| JobEnd::Failed(format!("can't create {}: {e}", d.display())))?;
            }
            let job_json = stage_dir.join("job.json");
            let spec_json = json!({
                "protocol": 1,
                "job_id": id,
                "stage": stage.kind.as_str(),
                "stage_index": index,
                "adapter_id": adapter.info.id,
                "inputs": stage_inputs,
                "params": stage.params,
                "output_dir": out_dir,
                "work_dir": work_dir,
            });
            std::fs::write(&job_json, serde_json::to_vec_pretty(&spec_json).unwrap_or_default())
                .map_err(|e| JobEnd::Failed(format!("can't write job.json: {e}")))?;

            let spec = self.worker_spec(&adapter, &job_json, id, stage.kind)?;
            self.set_progress(
                id,
                Progress {
                    stage_index: index as u32,
                    stage_kind: stage.kind,
                    adapter_id: adapter.info.id.clone(),
                    stage: "starting".into(),
                    step: 0,
                    total: 0,
                    message: Some(format!("Starting {}", adapter.info.name)),
                },
            );
            self.send_progress(id);
            self.log("info", Some(id), "generator", format!("Stage {} ({}): {}", index + 1, stage.kind.as_str(), adapter.info.name));

            let (tx, mut rx) = mpsc::unbounded_channel();
            let worker = tokio::spawn(run_worker(spec, tx, token.clone(), grace));
            let mut reported_error: Option<String> = None;
            let mut stderr_tail: VecDeque<String> = VecDeque::new();
            let mut stage_outputs: Vec<PathBuf> = Vec::new();
            let mut dirty = false;
            let mut last_sent = std::time::Instant::now();
            let mut tick = tokio::time::interval(Duration::from_millis(250));

            loop {
                tokio::select! {
                    ev = rx.recv() => {
                        let Some(ev) = ev else { break };
                        match ev {
                            WorkerEvent::Stage { name, total } => {
                                if let Some(p) = lock(&self.progress).get_mut(id) {
                                    p.stage = name;
                                    p.total = total;
                                    p.step = 0;
                                    p.message = None;
                                }
                                self.send_progress(id);
                                last_sent = std::time::Instant::now();
                                dirty = false;
                            }
                            WorkerEvent::Progress { step, total, message } => {
                                if let Some(p) = lock(&self.progress).get_mut(id) {
                                    p.step = step;
                                    if let Some(t) = total { p.total = t; }
                                    if message.is_some() { p.message = message; }
                                }
                                dirty = true;
                            }
                            WorkerEvent::Log { level, msg } => self.log(&level, Some(id), "worker", msg),
                            WorkerEvent::Output { path } => match resolve_output(&out_dir, &path) {
                                Ok(p) => stage_outputs.push(p),
                                Err(e) => self.log("warn", Some(id), "generator", e),
                            },
                            WorkerEvent::Error { msg } => {
                                self.log("error", Some(id), "worker", msg.clone());
                                reported_error = Some(msg);
                            }
                            WorkerEvent::Stderr(line) => {
                                stderr_tail.push_back(line.clone());
                                if stderr_tail.len() > 15 { stderr_tail.pop_front(); }
                                self.log("debug", Some(id), "stderr", line);
                            }
                            WorkerEvent::Invalid(line) => self.log("debug", Some(id), "worker", line),
                        }
                    }
                    _ = tick.tick() => {
                        if dirty && last_sent.elapsed() >= PROGRESS_INTERVAL {
                            self.send_progress(id);
                            last_sent = std::time::Instant::now();
                            dirty = false;
                        }
                    }
                }
            }
            if dirty {
                self.send_progress(id);
            }

            let outcome = match worker.await {
                Ok(Ok(o)) => o,
                Ok(Err(e)) => {
                    return Err(JobEnd::Failed(format!("Couldn't start {} ({}): {e}", adapter.info.name, adapter.entry.display())))
                }
                Err(e) => return Err(JobEnd::Failed(format!("worker task crashed: {e}"))),
            };
            if outcome.cancelled || token.is_cancelled() {
                if outcome.killed {
                    self.log("warn", Some(id), "generator", "The worker didn't stop in time; its process tree was killed");
                }
                return Err(JobEnd::Cancelled);
            }
            if !outcome.success {
                let mut msg = reported_error.unwrap_or_else(|| match outcome.code {
                    Some(code) => format!("{} exited with code {code}", adapter.info.name),
                    None => format!("{} was killed by a signal", adapter.info.name),
                });
                if !stderr_tail.is_empty() {
                    msg.push_str("\n\n");
                    msg.push_str(&stderr_tail.iter().cloned().collect::<Vec<_>>().join("\n"));
                }
                return Err(JobEnd::Failed(msg));
            }
            if stage_outputs.is_empty() {
                return Err(JobEnd::Failed(format!("{} finished without reporting an output file", adapter.info.name)));
            }
            stage_inputs = stage_outputs
                .iter()
                .map(|p| {
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    json!({"kind": "mesh", "name": name, "path": p, "text": null})
                })
                .collect();
            outputs = stage_outputs;
        }

        // Publish the last stage's outputs under files/, with checksums.
        let files_dir = self.paths.job_files(id);
        std::fs::create_dir_all(&files_dir).map_err(|e| JobEnd::Failed(format!("can't create output folder: {e}")))?;
        let mut used = HashSet::new();
        let mut files = Vec::new();
        for src in outputs {
            let original = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "output".into());
            let mut name = sanitize_file_name(&original);
            let mut n = 2;
            while !used.insert(name.to_lowercase()) {
                name = match safe_extension(&original) {
                    Some(ext) => format!("{}-{n}.{ext}", Path::new(&sanitize_file_name(&original)).file_stem().unwrap_or_default().to_string_lossy()),
                    None => format!("{}-{n}", sanitize_file_name(&original)),
                };
                n += 1;
            }
            let dst = files_dir.join(&name);
            if std::fs::rename(&src, &dst).is_err() {
                std::fs::copy(&src, &dst).map_err(|e| JobEnd::Failed(format!("can't store output {name}: {e}")))?;
            }
            let (sha256, size) = sha256_file(&dst).await.map_err(|e| JobEnd::Failed(format!("can't hash {name}: {e}")))?;
            files.push(OutputFile { url: job_file_path(id, &name), name, size, sha256 });
        }
        Ok(files)
    }

    fn worker_spec(&self, adapter: &Adapter, job_json: &Path, job_id: &str, kind: StageKind) -> Result<WorkerSpec, JobEnd> {
        let mut args: Vec<std::ffi::OsString> = Vec::new();
        let program = match adapter.runtime {
            Runtime::Python => {
                let python = if adapter.needs_env() {
                    venv_python(&adapter.env_dir(&self.envs_root))
                } else {
                    let m = self.machine();
                    PathBuf::from(m.python.map(|p| p.path).ok_or_else(|| {
                        JobEnd::Failed(m.python_note.unwrap_or_else(|| "No Python 3.9+ found".into()))
                    })?)
                };
                args.push(adapter.entry.clone().into_os_string());
                python
            }
            Runtime::Blender { .. } => {
                let m = self.machine();
                let blender = m.blender.ok_or_else(|| JobEnd::Failed(m.blender_note.unwrap_or_else(|| "No Blender found".into())))?;
                // No window, the user's own settings and add-ons left out, and an uncaught Python
                // error ends in a failure. Blender ignores everything after `--`; the script reads it.
                args.extend(["--background", "--factory-startup", "--python-exit-code", "1", "--python"].map(std::ffi::OsString::from));
                args.push(adapter.entry.clone().into_os_string());
                args.push("--".into());
                PathBuf::from(blender.path)
            }
            Runtime::Executable => adapter.entry.clone(),
        };
        let mut env = vec![
            ("MESHBRIDGE_JOB_ID".into(), job_id.into()),
            ("MESHBRIDGE_STAGE".into(), kind.as_str().into()),
        ];
        env.extend(self.adapter_env(adapter));
        args.extend(adapter.args.iter().map(Into::into));
        args.push("--job".into());
        args.push(job_json.as_os_str().to_owned());
        Ok(WorkerSpec {
            program,
            args,
            cwd: adapter.dir.clone(),
            env,
        })
    }

    /// Cancels every running job and install (used at shutdown) and waits briefly for them to stop.
    pub(crate) async fn cancel_all(&self) {
        let mut tokens: Vec<CancellationToken> = lock(&self.running).values().cloned().collect();
        tokens.extend(lock(&self.installs).values().map(|run| run.token.clone()));
        for t in &tokens {
            t.cancel();
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(self.settings().cancel_grace_secs as u64 + 3);
        while (!lock(&self.running).is_empty() || self.is_installing()) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    // ------------------------------------------------------------ housekeeping

    pub(crate) async fn run_maintenance(self: Arc<Self>) {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(600)) => {}
                _ = self.shutdown.cancelled() => break,
            }
            self.maintenance_pass().await;
        }
    }

    /// Deletes outputs past the retention period and stale uploads.
    pub async fn maintenance_pass(&self) {
        let now = now_ms();
        let cutoff = now - self.settings().retention_hours as i64 * 3600 * 1000;
        if let Ok(ids) = self.db.jobs_past_retention(cutoff) {
            for id in ids {
                let dir = self.paths.job_dir(&id);
                let _ = tokio::task::spawn_blocking(move || remove_dir_quietly(&dir)).await;
                let _ = self.db.mark_outputs_expired(&id);
                self.broadcast_state(&id);
            }
        }
        if let Ok(ids) = self.db.uploads_older_than(now - UPLOAD_MAX_AGE_MS) {
            for id in ids {
                for ext in ["bin", "part"] {
                    let _ = std::fs::remove_file(self.paths.uploads.join(format!("{id}.{ext}")));
                }
                let _ = self.db.delete_upload(&id);
            }
        }
    }

    // ------------------------------------------------------------ pairing and auth

    pub fn pairing_info(&self) -> PairingInfo {
        let (code, expires_at) = {
            let mut p = lock(&self.pairing);
            if now_ms() >= p.expires_at {
                p.code = random_code();
                p.expires_at = now_ms() + PAIRING_TTL_MS;
            }
            (p.code.clone(), p.expires_at)
        };
        let paired = self
            .db
            .tokens()
            .unwrap_or_default()
            .into_iter()
            .map(|t| PairedClient { client_id: t.client_id, client_name: t.client_name, created_at: t.created_at, last_used_at: t.last_used_at })
            .collect();
        PairingInfo { code, expires_at, paired }
    }

    pub fn regenerate_pairing_code(&self) -> PairingInfo {
        {
            let mut p = lock(&self.pairing);
            p.code = random_code();
            p.expires_at = now_ms() + PAIRING_TTL_MS;
            p.failures = 0;
        }
        let info = self.pairing_info();
        self.emit(GeneratorEvent::Pairing { pairing: info.clone() });
        info
    }

    /// Exchanges a pairing code for a token. Returns the HTTP status to use on failure.
    pub fn pair(&self, req: &PairRequest) -> Result<PairResponse, (u16, ErrorCode, String)> {
        check_compatible(&req.protocol_version).map_err(|e| (400, ErrorCode::ProtocolMismatch, e))?;
        if req.client_id.trim().is_empty() || req.client_id.len() > 128 {
            return Err((400, ErrorCode::BadRequest, "client_id is required".into()));
        }
        let now = now_ms();
        {
            let mut p = lock(&self.pairing);
            if now < p.locked_until {
                let secs = (p.locked_until - now + 999) / 1000;
                return Err((429, ErrorCode::RateLimited, format!("Too many wrong codes. Try again in {secs} s.")));
            }
            let valid = now < p.expires_at && constant_time_eq(req.code.trim(), &p.code);
            if !valid {
                p.failures += 1;
                if p.failures >= PAIRING_MAX_FAILURES {
                    p.failures = 0;
                    p.locked_until = now + PAIRING_LOCKOUT_MS;
                    p.code = random_code();
                    p.expires_at = now + PAIRING_TTL_MS;
                }
                drop(p);
                self.log("warn", None, "generator", format!("Rejected a pairing attempt from {}", req.client_name));
                return Err((401, ErrorCode::Unauthorized, "Wrong or expired pairing code".into()));
            }
            // Single use.
            p.code = random_code();
            p.expires_at = now + PAIRING_TTL_MS;
            p.failures = 0;
        }
        let token = random_token();
        let name = req.client_name.trim();
        self.db
            .insert_token(&sha256_hex(token.as_bytes()), &req.client_id, (!name.is_empty()).then_some(name), now)
            .map_err(|e| (500, ErrorCode::Internal, e.to_string()))?;
        self.log("info", None, "generator", format!("Paired with {}", if name.is_empty() { &req.client_id } else { name }));
        self.emit(GeneratorEvent::Pairing { pairing: self.pairing_info() });
        Ok(PairResponse { token, generator_id: self.generator_id.clone(), generator_name: self.name() })
    }

    /// The client id a token belongs to.
    pub fn authenticate(&self, token: &str) -> Option<String> {
        if token.is_empty() || token.len() > 256 {
            return None;
        }
        self.db.check_token(&sha256_hex(token.as_bytes()), now_ms()).ok().flatten()
    }

    pub fn revoke_all_tokens(&self) -> usize {
        let n = self.db.revoke_all_tokens().unwrap_or(0);
        self.emit(GeneratorEvent::TokensRevoked {});
        self.emit(GeneratorEvent::Pairing { pairing: self.pairing_info() });
        self.log("warn", None, "generator", format!("Revoked {n} token(s); dev apps must pair again"));
        n
    }

    // ------------------------------------------------------------ clients

    pub(crate) fn client_connected(&self, conn: u64, client: ConnectedClient) {
        self.log("info", None, "generator", format!("{} connected from {}", client.client_name.as_deref().unwrap_or(&client.client_id), client.address));
        lock(&self.clients).insert(conn, client);
        self.emit(GeneratorEvent::Clients { clients: self.clients() });
    }

    pub(crate) fn client_disconnected(&self, conn: u64) {
        if let Some(c) = lock(&self.clients).remove(&conn) {
            self.log("info", None, "generator", format!("{} disconnected", c.client_name.as_deref().unwrap_or(&c.client_id)));
        }
        self.emit(GeneratorEvent::Clients { clients: self.clients() });
    }

    pub fn clients(&self) -> Vec<ConnectedClient> {
        let mut v: Vec<_> = lock(&self.clients).values().cloned().collect();
        v.sort_by_key(|c| c.connected_at);
        v
    }

    pub fn server_status(&self) -> ServerStatus {
        lock(&self.server_status).clone()
    }

    pub(crate) fn set_server_status(&self, status: ServerStatus) {
        *lock(&self.server_status) = status.clone();
        self.emit(GeneratorEvent::Server { status });
    }
}

/// `input_<n>.<ext>`: ASCII-only names for inputs keep external tools happy.
fn input_file_name(index: usize, original: &str) -> String {
    format!("input_{index}.{}", safe_extension(original).unwrap_or_else(|| "bin".into()))
}

/// An output path reported by a worker, which must be a file inside the stage's output folder.
fn resolve_output(out_dir: &Path, reported: &str) -> Result<PathBuf, String> {
    let p = Path::new(reported);
    let full = if p.is_absolute() { p.to_path_buf() } else { out_dir.join(p) };
    let canon = full.canonicalize().map_err(|_| format!("Worker reported an output that doesn't exist: {reported}"))?;
    let root = out_dir.canonicalize().map_err(|e| e.to_string())?;
    if !canon.starts_with(&root) {
        return Err(format!("Ignored output outside the output folder: {reported}"));
    }
    if !canon.is_file() {
        return Err(format!("Worker reported an output that isn't a file: {reported}"));
    }
    // The next stage's adapter gets this path in its job.json.
    Ok(plain_path(canon))
}

fn remove_dir_quietly(dir: &Path) {
    if dir.exists() {
        if let Err(e) = std::fs::remove_dir_all(dir) {
            tracing::warn!("couldn't delete {}: {e}", dir.display());
        }
    }
}

/// Removes `inputs/` and the `s<N>/` stage folders, keeping `files/`.
fn clean_work_dirs(job_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(job_dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == "inputs" || (name.starts_with('s') && name[1..].chars().all(|c| c.is_ascii_digit())) {
            remove_dir_quietly(&e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_paths_are_plain_and_stay_inside_the_output_folder() {
        let root = std::env::temp_dir().join(format!("mb out ü {}", crate::util::new_id()));
        let out = root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("model.glb"), b"x").unwrap();
        std::fs::write(root.join("secret.txt"), b"x").unwrap();

        let absolute = out.join("model.glb").display().to_string();
        for reported in ["model.glb", absolute.as_str()] {
            let p = resolve_output(&out, reported).unwrap();
            assert!(p.is_file());
            assert!(!p.to_string_lossy().starts_with(r"\\?\"), "{}", p.display());
        }
        assert!(resolve_output(&out, "../secret.txt").is_err());
        assert!(resolve_output(&out, "missing.glb").is_err());
        std::fs::remove_dir_all(root).ok();
    }
}
