//! Dev side of meshbridge: pairs with a generator, keeps one WebSocket open (reconnecting with
//! backoff and re-syncing from scratch each time), uploads inputs, submits jobs, downloads and
//! verifies results, and keeps a local history.
//!
//! The Tauri dev app is a thin shell around [`DevCore`]; the integration tests drive it directly.

mod connection;
pub mod events;
pub mod net;
pub mod store;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use meshbridge_protocol::*;
use tokio::sync::{broadcast, mpsc, oneshot, Notify};
use tokio_util::sync::CancellationToken;

pub use events::*;
pub use net::{parse_address, Endpoint};
pub use store::*;

/// Keychain service name for pairing tokens.
pub const KEYCHAIN_SERVICE: &str = "meshbridge";

const SUBMIT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TRANSFERS_SHOWN: usize = 40;
const TRANSFER_ATTEMPTS: u32 = 6;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct DevOptions {
    /// settings.json, history.json, pasted images.
    pub data_dir: PathBuf,
    /// Where results go unless the user picked another folder.
    pub default_output_dir: PathBuf,
    pub tokens: Arc<dyn TokenStore>,
    pub app_version: String,
}

impl DevOptions {
    /// Defaults rooted at one folder, with tokens in the OS keychain.
    pub fn in_dir(root: PathBuf) -> Self {
        Self {
            default_output_dir: root.join("results"),
            data_dir: root,
            tokens: Arc::new(KeychainStore::new(KEYCHAIN_SERVICE)),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

struct Live {
    status: ConnectionStatus,
    connection: Option<SavedConnection>,
    jobs: Vec<JobInfo>,
    adapters: Vec<AdapterInfo>,
    transfers: Vec<Transfer>,
    stats: Option<Stats>,
}

/// The current connection attempt. Replaced on every connect, so stale tasks can tell.
struct Session {
    id: u64,
    cancel: CancellationToken,
    endpoint: Endpoint,
    /// Present while the WebSocket is open and the welcome arrived.
    out: Option<mpsc::UnboundedSender<ClientBody>>,
}

pub struct DevCore {
    opts: DevOptions,
    settings_path: PathBuf,
    settings: Mutex<DevSettings>,
    history: Mutex<History>,
    submissions: Mutex<Submissions>,
    live: Mutex<Live>,
    session: Mutex<Option<Session>>,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<JobInfo, String>>>>,
    fetching: Mutex<HashSet<String>>,
    events: broadcast::Sender<DevEvent>,
    http: reqwest::Client,
    retry_now: Notify,
    sessions: AtomicU64,
    stats_wanted: AtomicBool,
}

fn default_client_name() -> String {
    sysinfo::System::host_name()
        .ok()
        .map(|h| h.trim().trim_end_matches(".local").to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "Dev app".to_string())
}

impl DevCore {
    /// Loads settings and history. Doesn't connect: call [`DevCore::start`].
    pub fn new(opts: DevOptions) -> Arc<Self> {
        let settings_path = opts.data_dir.join("settings.json");
        let mut settings: DevSettings = load_json(&settings_path);
        let mut dirty = false;
        if settings.client_id.trim().is_empty() {
            settings.client_id = uuid::Uuid::new_v4().simple().to_string();
            dirty = true;
        }
        if settings.client_name.trim().is_empty() {
            settings.client_name = default_client_name();
            dirty = true;
        }
        if dirty {
            if let Err(e) = save_json(&settings_path, &settings) {
                tracing::warn!("can't save settings: {e}");
            }
        }
        let history = History::load(opts.data_dir.join("history.json"));
        let submissions = Submissions::load(opts.data_dir.join("submissions.json"));
        let (events, _) = broadcast::channel(1024);
        Arc::new(Self {
            settings_path,
            settings: Mutex::new(settings),
            history: Mutex::new(history),
            submissions: Mutex::new(submissions),
            live: Mutex::new(Live {
                status: ConnectionStatus::Idle {},
                connection: None,
                jobs: vec![],
                adapters: vec![],
                transfers: vec![],
                stats: None,
            }),
            session: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            fetching: Mutex::new(HashSet::new()),
            events,
            http: net::http_client(),
            retry_now: Notify::new(),
            sessions: AtomicU64::new(1),
            stats_wanted: AtomicBool::new(false),
            opts,
        })
    }

    /// Reconnects to the generator used last time, if any. Call from inside a tokio runtime.
    pub fn start(self: &Arc<Self>) {
        // Bind first: in an `if let` the settings guard would live through the body, and
        // `connect` locks the settings again (std mutexes aren't re-entrant: deadlock).
        let active = lock(&self.settings).active.clone();
        if let Some(id) = active {
            if let Err(e) = self.connect(&id) {
                self.set_status_now(ConnectionStatus::Failed { code: None, error: e });
            }
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DevEvent> {
        self.events.subscribe()
    }

    fn emit(&self, event: DevEvent) {
        let _ = self.events.send(event);
    }

    pub fn client_id(&self) -> String {
        lock(&self.settings).client_id.clone()
    }

    pub fn settings(&self) -> DevSettings {
        lock(&self.settings).clone()
    }

    pub fn output_dir(&self) -> PathBuf {
        match lock(&self.settings).output_dir.as_deref().filter(|d| !d.trim().is_empty()) {
            Some(d) => PathBuf::from(d),
            None => self.opts.default_output_dir.clone(),
        }
    }

    pub fn snapshot(&self) -> DevSnapshot {
        let live = lock(&self.live);
        DevSnapshot {
            app_version: self.opts.app_version.clone(),
            protocol_version: protocol_version(),
            settings: self.settings(),
            output_dir: self.output_dir().display().to_string(),
            connection: live.connection.clone(),
            status: live.status.clone(),
            jobs: live.jobs.clone(),
            adapters: live.adapters.clone(),
            transfers: live.transfers.clone(),
            history: lock(&self.history).records().to_vec(),
            stats: live.stats.clone(),
        }
    }

    // ------------------------------------------------------------ settings

    fn save_settings(&self, settings: &DevSettings) -> Result<(), String> {
        save_json(&self.settings_path, settings).map_err(|e| format!("Couldn't save settings: {e}"))
    }

    fn emit_settings(&self) {
        self.emit(DevEvent::Settings { settings: self.settings(), output_dir: self.output_dir().display().to_string() });
    }

    /// Changes the name shown on the generator and the results folder (`None` = default).
    pub fn update_settings(&self, client_name: String, output_dir: Option<String>) -> Result<DevSettings, String> {
        let name = client_name.trim();
        if name.is_empty() {
            return Err("Name can't be empty".into());
        }
        let output_dir = output_dir.map(|d| d.trim().to_string()).filter(|d| !d.is_empty());
        if let Some(d) = &output_dir {
            std::fs::create_dir_all(d).map_err(|e| format!("Can't use {d} as the results folder: {e}"))?;
        }
        let new = {
            let mut s = lock(&self.settings);
            s.client_name = name.to_string();
            s.output_dir = output_dir;
            s.clone()
        };
        self.save_settings(&new)?;
        self.emit_settings();
        Ok(new)
    }

    // ------------------------------------------------------------ pairing and connections

    /// Pairs with the generator at `address` using the code it shows, stores the token in the
    /// keychain and connects.
    pub async fn pair(self: &Arc<Self>, address: &str, code: &str) -> Result<SavedConnection, String> {
        let (host, port) = net::parse_address(address)?;
        let addr = net::display_addr(&host, port);
        let base = net::base_url(&host, port);
        let health = self
            .http
            .get(format!("{base}{HEALTH_PATH}"))
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .map_err(|e| net::describe_http_error(&e, &addr))?;
        let health: HealthResponse = match health.error_for_status() {
            Ok(r) => r.json().await.map_err(|_| format!("Something else answers at {addr}: it isn't a meshbridge generator"))?,
            Err(_) => return Err(format!("Something else answers at {addr}: it isn't a meshbridge generator")),
        };
        check_compatible(&health.protocol_version)?;

        let code: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        if code.is_empty() {
            return Err("Enter the pairing code shown in the generator app".into());
        }
        let (client_id, client_name) = {
            let s = lock(&self.settings);
            (s.client_id.clone(), s.client_name.clone())
        };
        let resp = self
            .http
            .post(format!("{base}{PAIR_PATH}"))
            .json(&PairRequest { code, client_id, client_name, protocol_version: protocol_version() })
            .send()
            .await
            .map_err(|e| net::describe_http_error(&e, &addr))?;
        if !resp.status().is_success() {
            let status = resp.status();
            return Err(match resp.json::<ApiError>().await {
                Ok(e) => e.message,
                Err(_) => format!("Pairing failed (HTTP {status})"),
            });
        }
        let paired: PairResponse = resp.json().await.map_err(|e| format!("Pairing failed: {e}"))?;
        self.opts.tokens.set(&paired.generator_id, &paired.token)?;
        let conn = SavedConnection {
            id: paired.generator_id.clone(),
            name: paired.generator_name.clone(),
            host,
            port,
            paired_at: now_ms(),
        };
        let settings = {
            let mut s = lock(&self.settings);
            s.connections.retain(|c| c.id != conn.id);
            s.connections.insert(0, conn.clone());
            s.active = Some(conn.id.clone());
            s.clone()
        };
        self.save_settings(&settings)?;
        self.emit_settings();
        self.connect(&conn.id)?;
        Ok(conn)
    }

    /// Connects to a paired generator (closing any other connection).
    pub fn connect(self: &Arc<Self>, connection_id: &str) -> Result<(), String> {
        let conn = lock(&self.settings)
            .connections
            .iter()
            .find(|c| c.id == connection_id)
            .cloned()
            .ok_or("Unknown generator: pair with it first")?;
        // Close the old connection and show "Connecting" before reading the token: on macOS the
        // read can wait on a keychain prompt for as long as the user takes to answer it.
        let previous = lock(&self.session).take();
        if let Some(old) = previous {
            old.cancel.cancel();
        }
        self.fail_pending("The connection was replaced");
        {
            let mut live = lock(&self.live);
            live.connection = Some(conn.clone());
            live.status = ConnectionStatus::Connecting { attempt: 1 };
            live.jobs.clear();
            live.adapters.clear();
            live.stats = None;
        }
        self.emit_status();
        self.emit(DevEvent::Synced { jobs: vec![], adapters: vec![] });
        let token = self.opts.tokens.get(&conn.id).and_then(|token| {
            token.ok_or_else(|| format!("No pairing token for {} in the keychain. Pair again.", conn.name))
        });
        let token = match token {
            Ok(token) => token,
            Err(error) => {
                self.set_status_now(ConnectionStatus::Failed { code: None, error: error.clone() });
                return Err(error);
            }
        };
        let id = self.sessions.fetch_add(1, Ordering::Relaxed);
        let cancel = CancellationToken::new();
        let endpoint = Endpoint { base: net::base_url(&conn.host, conn.port), addr: net::display_addr(&conn.host, conn.port), token };
        // Another connect may have finished while this one waited for the keychain.
        let replaced = lock(&self.session).replace(Session { id, cancel: cancel.clone(), endpoint, out: None });
        if let Some(old) = replaced {
            old.cancel.cancel();
        }
        let settings = {
            let mut s = lock(&self.settings);
            s.active = Some(conn.id.clone());
            s.clone()
        };
        let _ = self.save_settings(&settings);
        tokio::spawn(connection::run(self.clone(), conn, id, cancel));
        Ok(())
    }

    /// Closes the connection and stops reconnecting. The generator stays paired.
    pub fn disconnect(&self) {
        if let Some(old) = lock(&self.session).take() {
            old.cancel.cancel();
        }
        self.fail_pending("Disconnected");
        {
            let mut live = lock(&self.live);
            live.status = ConnectionStatus::Idle {};
        }
        let settings = {
            let mut s = lock(&self.settings);
            s.active = None;
            s.clone()
        };
        let _ = self.save_settings(&settings);
        self.emit_status();
    }

    /// Skips the backoff wait and tries to connect now.
    pub fn retry_now(&self) {
        self.retry_now.notify_waiters();
    }

    /// Unpairs: deletes the token from the keychain and forgets the generator.
    pub fn forget_connection(&self, connection_id: &str) -> Result<(), String> {
        let active = lock(&self.live).connection.as_ref().is_some_and(|c| c.id == connection_id);
        if active {
            self.disconnect();
            let mut live = lock(&self.live);
            live.connection = None;
            live.jobs.clear();
            live.adapters.clear();
        }
        self.opts.tokens.delete(connection_id)?;
        let settings = {
            let mut s = lock(&self.settings);
            s.connections.retain(|c| c.id != connection_id);
            if s.active.as_deref() == Some(connection_id) {
                s.active = None;
            }
            s.clone()
        };
        self.save_settings(&settings)?;
        self.emit_settings();
        self.emit_status();
        Ok(())
    }

    fn emit_status(&self) {
        let (status, connection) = {
            let live = lock(&self.live);
            (live.status.clone(), live.connection.clone())
        };
        self.emit(DevEvent::Status { status, connection });
    }

    fn set_status_now(&self, status: ConnectionStatus) {
        lock(&self.live).status = status;
        self.emit_status();
    }

    /// Sets the status only if `session` is still the current one.
    fn set_status(&self, session: u64, status: ConnectionStatus) {
        if !self.is_current(session) {
            return;
        }
        self.set_status_now(status);
    }

    fn is_current(&self, session: u64) -> bool {
        lock(&self.session).as_ref().is_some_and(|s| s.id == session)
    }

    fn endpoint(&self) -> Option<Endpoint> {
        lock(&self.session).as_ref().map(|s| s.endpoint.clone())
    }

    fn fail_pending(&self, why: &str) {
        for (_, tx) in lock(&self.pending).drain() {
            let _ = tx.send(Err(why.to_string()));
        }
    }

    // ------------------------------------------------------------ commands

    /// Sends a command over the WebSocket.
    pub fn send(&self, body: ClientBody) -> Result<(), String> {
        let guard = lock(&self.session);
        let out = guard.as_ref().and_then(|s| s.out.as_ref()).ok_or("Not connected to a generator")?;
        out.send(body).map_err(|_| "Not connected to a generator".to_string())
    }

    pub fn cancel_job(&self, job_id: &str) -> Result<(), String> {
        self.send(ClientBody::CancelJob { job_id: job_id.into() })
    }

    pub fn remove_job(&self, job_id: &str) -> Result<(), String> {
        self.send(ClientBody::RemoveJob { job_id: job_id.into() })
    }

    pub fn reorder_queue(&self, job_ids: Vec<String>) -> Result<(), String> {
        self.send(ClientBody::ReorderQueue { job_ids })
    }

    pub fn refresh(&self) -> Result<(), String> {
        self.send(ClientBody::ListJobs {})?;
        self.send(ClientBody::ListAdapters {})
    }

    /// Start or stop receiving the generator's resource stats (remembered across reconnects).
    pub fn subscribe_stats(&self, enabled: bool) -> Result<(), String> {
        self.stats_wanted.store(enabled, Ordering::Relaxed);
        self.send(ClientBody::SubscribeStats { enabled })
    }

    /// Saves pasted image bytes to a file so they can be submitted like any other input.
    pub fn store_pasted(&self, bytes: &[u8], extension: &str) -> Result<PathBuf, String> {
        let ext: String = extension.chars().filter(|c| c.is_ascii_alphanumeric()).take(5).collect();
        let ext = if ext.is_empty() { "png".to_string() } else { ext.to_ascii_lowercase() };
        let dir = self.opts.data_dir.join("pasted");
        std::fs::create_dir_all(&dir).map_err(|e| format!("Can't save the pasted image: {e}"))?;
        let path = dir.join(format!("pasted-{}.{ext}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
        std::fs::write(&path, bytes).map_err(|e| format!("Can't save the pasted image: {e}"))?;
        Ok(path)
    }

    /// Uploads the inputs and queues the job. Returns the job as the generator accepted it.
    pub async fn submit(self: &Arc<Self>, request: SubmitRequest) -> Result<JobInfo, String> {
        if lock(&self.session).as_ref().and_then(|s| s.out.as_ref()).is_none() {
            return Err("Not connected to a generator".into());
        }
        if request.inputs.is_empty() {
            return Err("Add an input first".into());
        }
        let mut inputs = Vec::new();
        let mut local = Vec::new();
        for input in &request.inputs {
            if input.kind == InputKind::Text {
                let text = input.text.clone().unwrap_or_default();
                if text.trim().is_empty() {
                    return Err("The prompt is empty".into());
                }
                inputs.push(JobInput { kind: InputKind::Text, name: "prompt".into(), upload_id: None, text: Some(text) });
                continue;
            }
            let path = PathBuf::from(input.path.as_deref().ok_or("An input file is missing")?);
            let file = net::UploadFile::inspect(&path).await?;
            let upload_id = self.upload(&file).await?;
            inputs.push(JobInput { kind: input.kind, name: file.name.clone(), upload_id: Some(upload_id), text: None });
            local.push(path);
        }

        let request_id = uuid::Uuid::new_v4().simple().to_string();
        let (tx, rx) = oneshot::channel();
        lock(&self.pending).insert(request_id.clone(), tx);
        let job = JobRequest { label: request.label.filter(|l| !l.trim().is_empty()), inputs, stages: request.stages };
        if let Err(e) = self.send(ClientBody::SubmitJob { request_id: request_id.clone(), job }) {
            lock(&self.pending).remove(&request_id);
            return Err(e);
        }
        let job = match tokio::time::timeout(SUBMIT_TIMEOUT, rx).await {
            Ok(Ok(result)) => result?,
            Ok(Err(_)) => return Err("The connection closed before the generator answered".into()),
            Err(_) => {
                lock(&self.pending).remove(&request_id);
                return Err("The generator didn't answer in time".into());
            }
        };
        if !local.is_empty() {
            lock(&self.submissions).add(Submission { job_id: job.id.clone(), inputs: local });
        }
        Ok(job)
    }

    // ------------------------------------------------------------ transfers

    fn put_transfer(&self, t: Transfer) {
        {
            let mut live = lock(&self.live);
            match live.transfers.iter_mut().find(|x| x.id == t.id) {
                Some(x) => *x = t.clone(),
                None => live.transfers.insert(0, t.clone()),
            }
            if live.transfers.len() > MAX_TRANSFERS_SHOWN {
                // Drop the oldest finished ones.
                while live.transfers.len() > MAX_TRANSFERS_SHOWN {
                    match live.transfers.iter().rposition(|x| x.state != TransferState::Active) {
                        Some(i) => {
                            live.transfers.remove(i);
                        }
                        None => break,
                    }
                }
            }
        }
        self.emit(DevEvent::Transfer { transfer: t });
    }

    async fn upload(self: &Arc<Self>, file: &net::UploadFile) -> Result<String, String> {
        let upload_id = uuid::Uuid::new_v4().simple().to_string();
        let tracker = Tracker::new(
            self.clone(),
            Transfer {
                id: format!("up-{upload_id}"),
                direction: TransferDirection::Upload,
                job_id: None,
                name: file.name.clone(),
                done: 0,
                total: file.size,
                state: TransferState::Active,
                error: None,
            },
        );
        let mut last = String::new();
        for attempt in 0..TRANSFER_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(500 << attempt.min(5))).await;
            }
            let Some(ep) = self.endpoint() else {
                last = "Not connected to a generator".into();
                break;
            };
            match net::upload_once(&self.http, &ep, &upload_id, file, &|n| tracker.progress(n)).await {
                Ok(()) => {
                    tracker.finish(None);
                    return Ok(upload_id);
                }
                Err(net::TransferError::Fatal(m)) => {
                    last = m;
                    break;
                }
                Err(net::TransferError::Retry(m)) => last = m,
            }
        }
        let msg = format!("Uploading {} failed: {last}", file.name);
        tracker.finish(Some(msg.clone()));
        Err(msg)
    }

    /// Downloads a finished job's files, if they haven't been saved yet (this app's jobs are
    /// fetched automatically; use this for others).
    pub fn fetch_results(self: &Arc<Self>, job_id: &str) -> Result<(), String> {
        let job = lock(&self.live).jobs.iter().find(|j| j.id == job_id).cloned().ok_or("Unknown job")?;
        if job.state != JobState::Done {
            return Err("The job hasn't finished".into());
        }
        if job.outputs_expired {
            return Err("The generator already deleted this job's files (retention period)".into());
        }
        self.start_fetch(job);
        Ok(())
    }

    /// Fetches this app's finished jobs that aren't in the history yet.
    fn maybe_fetch(self: &Arc<Self>, job: &JobInfo) {
        if job.state != JobState::Done || job.outputs.is_empty() || job.outputs_expired {
            return;
        }
        if job.client_id != lock(&self.settings).client_id || lock(&self.history).knows(&job.id) {
            return;
        }
        self.start_fetch(job.clone());
    }

    fn start_fetch(self: &Arc<Self>, job: JobInfo) {
        if !lock(&self.fetching).insert(job.id.clone()) {
            return;
        }
        let core = self.clone();
        tokio::spawn(async move {
            let id = job.id.clone();
            if let Err(e) = core.fetch(job).await {
                core.emit(DevEvent::Notice { level: "error".into(), message: e, job_id: Some(id.clone()) });
            }
            lock(&core.fetching).remove(&id);
        });
    }

    async fn fetch(self: &Arc<Self>, job: JobInfo) -> Result<(), String> {
        let folder = self.output_dir().join(net::result_folder_name(job.label.as_deref(), &job.id));
        tokio::fs::create_dir_all(&folder).await.map_err(|e| format!("Can't create {}: {e}", folder.display()))?;
        let mut files = Vec::new();
        let mut used = HashSet::new();
        for out in &job.outputs {
            let mut name = net::safe_file_name(&out.name);
            if !used.insert(name.clone()) {
                name = format!("{}-{name}", used.len());
                used.insert(name.clone());
            }
            let dest = folder.join(&name);
            let tracker = Tracker::new(
                self.clone(),
                Transfer {
                    id: format!("down-{}-{name}", job.id),
                    direction: TransferDirection::Download,
                    job_id: Some(job.id.clone()),
                    name: name.clone(),
                    done: 0,
                    total: out.size,
                    state: TransferState::Active,
                    error: None,
                },
            );
            let mut result = Err("Not connected to a generator".to_string());
            for attempt in 0..TRANSFER_ATTEMPTS {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(500 << attempt.min(5))).await;
                }
                let Some(ep) = self.endpoint() else { break };
                match net::download_once(&self.http, &ep, out, &dest, &|n| tracker.progress(n)).await {
                    Ok(()) => {
                        result = Ok(());
                        break;
                    }
                    Err(net::TransferError::Fatal(m)) => {
                        result = Err(m);
                        break;
                    }
                    Err(net::TransferError::Retry(m)) => result = Err(m),
                }
            }
            if let Err(e) = result {
                let msg = format!("Downloading {name} failed: {e}");
                tracker.finish(Some(msg.clone()));
                return Err(msg);
            }
            tracker.finish(None);
            files.push(ResultFile { name, path: dest.display().to_string(), size: out.size, sha256: out.sha256.clone() });
        }

        // Keep a copy of the inputs next to the results (for history and re-run).
        let mut inputs = Vec::new();
        let local = lock(&self.submissions).inputs(&job.id);
        for (i, src) in local.iter().enumerate() {
            let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("bin");
            let dest = folder.join(if local.len() == 1 { format!("input.{ext}") } else { format!("input-{}.{ext}", i + 1) });
            if tokio::fs::copy(src, &dest).await.is_ok() {
                inputs.push(dest.display().to_string());
            }
        }

        let (generator_id, generator_name) = lock(&self.live)
            .connection
            .as_ref()
            .map(|c| (c.id.clone(), c.name.clone()))
            .unwrap_or_default();
        let record = ResultRecord {
            job_id: job.id.clone(),
            label: job.label.clone(),
            generator_id,
            generator_name,
            request: job.request.clone(),
            folder: folder.display().to_string(),
            files,
            inputs,
            created_at: job.created_at,
            finished_at: job.finished_at,
            saved_at: now_ms(),
        };
        lock(&self.history).add(record.clone()).map_err(|e| format!("Couldn't save the history: {e}"))?;
        lock(&self.submissions).remove(&job.id);
        let _ = self.send(ClientBody::ResultsFetched { job_id: job.id.clone() });
        self.emit(DevEvent::Result { record });
        Ok(())
    }

    // ------------------------------------------------------------ history

    pub fn history(&self) -> Vec<ResultRecord> {
        lock(&self.history).records().to_vec()
    }

    /// Removes a result from the history. Its files stay on disk.
    pub fn forget_result(&self, job_id: &str) -> Result<(), String> {
        lock(&self.history).remove(job_id).map_err(|e| format!("Couldn't save the history: {e}"))?;
        self.emit(DevEvent::HistoryRemoved { job_id: job_id.into() });
        Ok(())
    }

    /// A file of a saved result, if `path` really is one (the UI may only read those).
    pub fn result_file(&self, path: &Path) -> Option<PathBuf> {
        let history = lock(&self.history);
        history
            .records()
            .iter()
            .flat_map(|r| r.files.iter().map(|f| PathBuf::from(&f.path)).chain(r.inputs.iter().map(PathBuf::from)))
            .find(|p| p == path)
    }

    // ------------------------------------------------------------ incoming messages

    /// Called by the connection task once the welcome arrived.
    fn session_open(
        self: &Arc<Self>,
        session: u64,
        out: mpsc::UnboundedSender<ClientBody>,
        status: ConnectionStatus,
        jobs: Vec<JobInfo>,
        adapters: Vec<AdapterInfo>,
    ) -> bool {
        {
            let mut guard = lock(&self.session);
            match guard.as_mut() {
                Some(s) if s.id == session => s.out = Some(out.clone()),
                _ => return false,
            }
        }
        if self.stats_wanted.load(Ordering::Relaxed) {
            let _ = out.send(ClientBody::SubscribeStats { enabled: true });
        }
        {
            let mut live = lock(&self.live);
            live.status = status;
            live.jobs = jobs.clone();
            live.adapters = adapters.clone();
        }
        self.emit_status();
        self.emit(DevEvent::Synced { jobs: jobs.clone(), adapters });
        for job in &jobs {
            self.maybe_fetch(job);
        }
        true
    }

    fn session_closed(&self, session: u64) {
        let mut guard = lock(&self.session);
        if let Some(s) = guard.as_mut().filter(|s| s.id == session) {
            s.out = None;
            drop(guard);
            self.fail_pending("The connection to the generator was lost");
        }
    }

    fn upsert_job(&self, job: JobInfo) {
        let mut live = lock(&self.live);
        match live.jobs.iter_mut().find(|j| j.id == job.id) {
            Some(j) => *j = job,
            None => live.jobs.push(job),
        }
    }

    /// Applies one server message. Returns an error that should end the session for good.
    fn apply(self: &Arc<Self>, session: u64, msg: ServerMessage) -> Option<(Option<ErrorCode>, String)> {
        if !self.is_current(session) {
            return None;
        }
        match msg {
            ServerMessage::Welcome { .. } => {}
            ServerMessage::JobAccepted { request_id, job } => {
                self.upsert_job(job.clone());
                self.emit(DevEvent::Job { job: job.clone() });
                if let Some(tx) = lock(&self.pending).remove(&request_id) {
                    let _ = tx.send(Ok(job));
                }
            }
            ServerMessage::JobState { job, .. } => {
                self.upsert_job(job.clone());
                self.emit(DevEvent::Job { job: job.clone() });
                self.maybe_fetch(&job);
            }
            ServerMessage::JobProgress { job_id, progress } => {
                if let Some(j) = lock(&self.live).jobs.iter_mut().find(|j| j.id == job_id) {
                    j.progress = Some(progress.clone());
                }
                self.emit(DevEvent::Progress { job_id, progress });
            }
            ServerMessage::JobOutput { job_id, files } => {
                let job = {
                    let mut live = lock(&self.live);
                    live.jobs.iter_mut().find(|j| j.id == job_id).map(|j| {
                        j.outputs = files;
                        j.clone()
                    })
                };
                if let Some(job) = job {
                    self.emit(DevEvent::Job { job });
                }
            }
            ServerMessage::JobRemoved { job_id } => {
                lock(&self.live).jobs.retain(|j| j.id != job_id);
                lock(&self.submissions).remove(&job_id);
                self.emit(DevEvent::JobRemoved { job_id });
            }
            ServerMessage::QueueOrder { job_ids } => {
                {
                    let mut live = lock(&self.live);
                    for j in live.jobs.iter_mut() {
                        j.position = job_ids.iter().position(|id| *id == j.id).map(|p| p as u32);
                    }
                }
                self.emit(DevEvent::Order { job_ids });
            }
            ServerMessage::QueueSnapshot { jobs } => {
                let adapters = {
                    let mut live = lock(&self.live);
                    live.jobs = jobs.clone();
                    live.adapters.clone()
                };
                self.emit(DevEvent::Synced { jobs: jobs.clone(), adapters });
                for job in &jobs {
                    self.maybe_fetch(job);
                }
            }
            ServerMessage::Stats(stats) => {
                lock(&self.live).stats = Some(stats.clone());
                self.emit(DevEvent::Stats { stats });
            }
            ServerMessage::AdaptersChanged { adapters } => {
                lock(&self.live).adapters = adapters.clone();
                self.emit(DevEvent::Adapters { adapters });
            }
            ServerMessage::Error { code, message, request_id, job_id } => {
                if let Some(tx) = request_id.as_ref().and_then(|r| lock(&self.pending).remove(r)) {
                    let _ = tx.send(Err(message));
                    return None;
                }
                if matches!(code, ErrorCode::Unauthorized | ErrorCode::ProtocolMismatch) {
                    return Some((Some(code), message));
                }
                self.emit(DevEvent::Notice { level: "error".into(), message, job_id });
            }
        }
        None
    }
}

/// Reports a transfer's progress to the UI, at most ~5 times a second.
struct Tracker {
    core: Arc<DevCore>,
    transfer: Mutex<(Transfer, Instant)>,
}

impl Tracker {
    fn new(core: Arc<DevCore>, transfer: Transfer) -> Self {
        core.put_transfer(transfer.clone());
        Self { core, transfer: Mutex::new((transfer, Instant::now())) }
    }

    fn progress(&self, done: u64) {
        let snapshot = {
            let mut t = lock(&self.transfer);
            t.0.done = done.min(t.0.total);
            if t.1.elapsed() < Duration::from_millis(200) {
                return;
            }
            t.1 = Instant::now();
            t.0.clone()
        };
        self.core.put_transfer(snapshot);
    }

    fn finish(&self, error: Option<String>) {
        let snapshot = {
            let mut t = lock(&self.transfer);
            match error {
                Some(e) => {
                    t.0.state = TransferState::Failed;
                    t.0.error = Some(e);
                }
                None => {
                    t.0.state = TransferState::Done;
                    t.0.done = t.0.total;
                }
            }
            t.0.clone()
        };
        self.core.put_transfer(snapshot);
    }
}
