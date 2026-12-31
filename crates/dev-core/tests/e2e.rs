//! End to end: a headless generator core with the repo's adapters, driven by a real dev core over
//! the network on 127.0.0.1. Needs Python 3.9+ on PATH (the mock adapter is stdlib-only Python).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use meshbridge_dev_core::*;
use meshbridge_generator_core::{Generator, GeneratorOptions, GeneratorSettings};
use meshbridge_protocol::*;
use serde_json::{json, Map, Value};
use tokio::sync::broadcast;

const WAIT: Duration = Duration::from_secs(60);

fn repo_adapters() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../adapters")
}

/// A temp folder whose path has spaces and non-ASCII characters, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        // Unique per process and call: tests run in parallel, and a clock-based name collided when
        // two tests started within the same microsecond (macOS clock resolution).
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("meshbridge tést {tag} {}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .with_test_writer()
        .try_init();
}

async fn start_generator(dir: &Path, port: u16) -> Arc<Generator> {
    let mut opts = GeneratorOptions::in_dir(dir.to_path_buf());
    opts.bundled_adapters = Some(repo_adapters());
    opts.bind_host = Some("127.0.0.1".parse().unwrap());
    opts.port_override = Some(port);
    opts.stats_interval = None;
    opts.settings = Some(GeneratorSettings {
        name: "Test generator".into(),
        keep_awake: false,
        cancel_grace_secs: 2,
        ..GeneratorSettings::default()
    });
    let generator = Generator::start(opts).await.expect("generator starts");
    let mock = generator.engine().adapters().into_iter().find(|a| a.id == "mock").expect("mock adapter found");
    assert!(mock.available, "mock adapter unavailable: {:?} (is Python 3.9+ on PATH?)", mock.unavailable_reason);
    generator
}

struct Env {
    generator: Arc<Generator>,
    dev: Arc<DevCore>,
    events: broadcast::Receiver<DevEvent>,
    port: u16,
    tokens: Arc<MemoryTokenStore>,
    gen_dir: TempDir,
    dev_dir: TempDir,
}

impl Env {
    async fn start() -> Self {
        Self::start_on(0).await
    }

    async fn start_on(port: u16) -> Self {
        init_tracing();
        let gen_dir = TempDir::new("gen");
        let dev_dir = TempDir::new("dev");
        let generator = start_generator(&gen_dir.0, port).await;
        let port = generator.port().await.expect("server running");
        let tokens = Arc::new(MemoryTokenStore::default());
        let dev = new_dev_core(&dev_dir.0, tokens.clone());
        let events = dev.subscribe();
        Self { generator, dev, events, port, tokens, gen_dir, dev_dir }
    }

    async fn pair(&mut self) {
        let code = self.generator.engine().pairing_info().code;
        let conn = self.dev.pair(&format!("127.0.0.1:{}", self.port), &code).await.expect("pairing works");
        assert_eq!(conn.name, "Test generator");
        self.wait_connected().await;
    }

    async fn wait_connected(&mut self) {
        self.wait_for(|e| matches!(e, DevEvent::Status { status: ConnectionStatus::Connected { .. }, .. })).await;
    }

    async fn wait_for(&mut self, mut pred: impl FnMut(&DevEvent) -> bool) -> DevEvent {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let ev = tokio::time::timeout_at(deadline, self.events.recv())
                .await
                .expect("timed out waiting for an event")
                .expect("event channel open");
            if let DevEvent::Notice { message, .. } = &ev {
                eprintln!("notice: {message}");
            }
            if pred(&ev) {
                return ev;
            }
        }
    }

    fn write_png(&self, name: &str) -> PathBuf {
        // A valid 1x1 PNG; the mock adapter only hashes the input.
        const PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00,
            0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF,
            0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let path = self.dev_dir.0.join(name);
        std::fs::write(&path, PNG).unwrap();
        path
    }

    async fn shutdown(self) {
        self.dev.disconnect();
        self.generator.shutdown().await;
    }
}

fn new_dev_core(dir: &Path, tokens: Arc<dyn TokenStore>) -> Arc<DevCore> {
    DevCore::new(DevOptions {
        default_output_dir: dir.join("results ü"),
        data_dir: dir.to_path_buf(),
        tokens,
        app_version: "test".into(),
    })
}

async fn next_matching(events: &mut broadcast::Receiver<DevEvent>, mut pred: impl FnMut(&DevEvent) -> bool) -> DevEvent {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let ev = tokio::time::timeout_at(deadline, events.recv()).await.expect("timed out waiting for an event").unwrap();
        if pred(&ev) {
            return ev;
        }
    }
}

/// Calls `start()` on its own OS thread, as the app does, so a hang fails the test instead of
/// blocking the runtime.
fn start_on_thread(dev: &Arc<DevCore>) -> std::sync::mpsc::Receiver<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (core, handle) = (dev.clone(), tokio::runtime::Handle::current());
    std::thread::spawn(move || {
        let _runtime = handle.enter();
        core.start();
        let _ = tx.send(());
    });
    rx
}

/// Like the macOS keychain while it asks "meshbridge wants to use your confidential information":
/// reads wait until the user answers, then succeed (Allow) or fail (Deny).
struct PromptingKeychain {
    inner: Arc<MemoryTokenStore>,
    answer: std::sync::Mutex<Option<bool>>,
    answered: std::sync::Condvar,
}

impl PromptingKeychain {
    fn new(inner: Arc<MemoryTokenStore>) -> Arc<Self> {
        Arc::new(Self { inner, answer: Default::default(), answered: Default::default() })
    }
    fn answer(&self, allow: bool) {
        *self.answer.lock().unwrap() = Some(allow);
        self.answered.notify_all();
    }
}

impl TokenStore for PromptingKeychain {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        let mut answer = self.answer.lock().unwrap();
        while answer.is_none() {
            answer = self.answered.wait(answer).unwrap();
        }
        match *answer {
            Some(true) => self.inner.get(id),
            _ => Err("Couldn't read the token from the keychain: the user denied access".into()),
        }
    }
    fn set(&self, id: &str, token: &str) -> Result<(), String> {
        self.inner.set(id, token)
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.inner.delete(id)
    }
}

fn params(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn image_job(path: &Path, stages: Vec<StageSpec>) -> SubmitRequest {
    SubmitRequest {
        label: None,
        inputs: vec![LocalInput { kind: InputKind::Image, path: Some(path.display().to_string()), text: None }],
        stages,
    }
}

fn mock_stage(p: Value) -> StageSpec {
    StageSpec { kind: StageKind::Generate, adapter_id: "mock".into(), params: params(p) }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn job_round_trip_verifies_sha256() {
    let mut env = Env::start().await;
    env.pair().await;

    let image = env.write_png("chair ü photo.png");
    let job = env
        .dev
        .submit(image_job(&image, vec![mock_stage(json!({ "steps": 4, "step_ms": 10, "shape": "pyramid" }))]))
        .await
        .expect("job accepted");
    assert_eq!(job.state, JobState::Queued);
    assert_eq!(job.client_id, env.dev.client_id());
    assert_eq!(job.label.as_deref(), Some("chair ü photo.png"));

    let mut saw_progress = false;
    let record = loop {
        match env.wait_for(|e| matches!(e, DevEvent::Progress { .. } | DevEvent::Result { .. })).await {
            DevEvent::Progress { job_id, .. } if job_id == job.id => saw_progress = true,
            DevEvent::Result { record } if record.job_id == job.id => break record,
            _ => {}
        }
    };
    assert!(saw_progress, "no progress events");

    // The generator's view of the finished job.
    let done = env.generator.engine().job(&job.id).expect("job exists");
    assert_eq!(done.state, JobState::Done);
    assert_eq!(done.outputs.len(), 1);
    let out = &done.outputs[0];
    assert_eq!(out.name, "model.glb");

    // The file on the dev side: same SHA-256 as the generator computed, and a real GLB.
    assert_eq!(record.files.len(), 1);
    let bytes = std::fs::read(&record.files[0].path).expect("result file saved");
    assert_eq!(sha256_hex(&bytes), out.sha256);
    assert_eq!(bytes.len() as u64, out.size);
    assert_eq!(&bytes[0..4], b"glTF");
    assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);
    assert!(Path::new(&record.folder).starts_with(env.dev_dir.0.join("results ü")));
    assert!(record.folder.ends_with(&format!("chair-ü-photo-{}", &job.id[..8])), "{}", record.folder);
    assert_eq!(record.inputs.len(), 1, "input copy kept with the result");
    assert_eq!(std::fs::read(&record.inputs[0]).unwrap(), std::fs::read(&image).unwrap());
    assert!(env.dev.history().iter().any(|r| r.job_id == job.id));
    assert!(!std::fs::read_dir(&record.folder).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".part")));

    // Uploading the same file again resumes nothing and still works (HEAD says complete).
    let again = env.dev.submit(image_job(&image, vec![mock_stage(json!({ "steps": 1, "step_ms": 0 }))])).await.unwrap();
    env.wait_for(|e| matches!(e, DevEvent::Result { record } if record.job_id == again.id)).await;

    env.shutdown().await;
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
    let mut sys = System::new().unwrap();
    let pid = Pid::from_u32(pid);
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing());
    sys.process(pid).is_some_and(|p| !matches!(p.status(), ProcessStatus::Zombie | ProcessStatus::Dead))
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut sys = System::new().unwrap();
    let pid = Pid::from_u32(pid);
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing());
    sys.process(pid).is_some()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_kills_the_whole_process_tree() {
    let mut env = Env::start().await;
    env.pair().await;

    let image = env.write_png("slow.png");
    let job = env
        .dev
        .submit(image_job(&image, vec![mock_stage(json!({ "steps": 200, "step_ms": 200 }))]))
        .await
        .unwrap();

    // Wait until the worker is in its main loop; it has started a helper child by then.
    env.wait_for(|e| matches!(e, DevEvent::Progress { job_id, progress } if *job_id == job.id && progress.stage == "shape"))
        .await;
    let pid_file = env.gen_dir.0.join("jobs").join(&job.id).join("s0").join("work").join("helper.pid");
    let helper_pid: u32 = std::fs::read_to_string(&pid_file).expect("helper.pid").trim().parse().unwrap();
    assert!(process_alive(helper_pid), "helper should be running");

    env.dev.cancel_job(&job.id).unwrap();
    let ev = env.wait_for(|e| matches!(e, DevEvent::Job { job: j } if j.id == job.id && j.state.is_terminal())).await;
    let DevEvent::Job { job: cancelled } = ev else { unreachable!() };
    assert_eq!(cancelled.state, JobState::Cancelled);

    // The grandchild must be gone too (process group / Job Object kill).
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while process_alive(helper_pid) {
        assert!(std::time::Instant::now() < deadline, "helper process {helper_pid} survived the cancel");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Cancelled jobs can be removed; the queue keeps working.
    env.dev.remove_job(&job.id).unwrap();
    env.wait_for(|e| matches!(e, DevEvent::JobRemoved { job_id } if *job_id == job.id)).await;
    let next = env.dev.submit(image_job(&image, vec![mock_stage(json!({ "steps": 1, "step_ms": 0 }))])).await.unwrap();
    env.wait_for(|e| matches!(e, DevEvent::Result { record } if record.job_id == next.id)).await;

    env.shutdown().await;
}

/// Tauri hands the app its adapters folder as `\\?\C:\...` on Windows, the form `canonicalize` returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bundled_adapters_folder_is_a_plain_path() {
    let dir = TempDir::new("plain");
    let mut opts = GeneratorOptions::in_dir(dir.0.clone());
    opts.bundled_adapters = Some(repo_adapters().canonicalize().unwrap());
    opts.bind_host = Some("127.0.0.1".parse().unwrap());
    opts.port_override = Some(0);
    opts.stats_interval = None;
    let generator = Generator::start(opts).await.expect("generator starts");

    let snap = generator.snapshot();
    let shown = snap.adapter_folders.bundled.expect("bundled folder");
    assert!(!shown.starts_with(r"\\?\"), "{shown}");
    assert!(Path::new(&shown).join("mock").join("adapter.toml").is_file(), "{shown}");
    assert!(snap.adapters.iter().any(|a| a.info.as_ref().is_some_and(|i| i.id == "mock")), "mock adapter not found in {shown}");
    generator.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn postprocess_stage_exports_obj() {
    let mut env = Env::start().await;
    env.pair().await;

    let image = env.write_png("statue.png");
    let stages = vec![
        mock_stage(json!({ "steps": 2, "step_ms": 0, "shape": "octahedron", "texture": true })),
        StageSpec {
            kind: StageKind::Postprocess,
            adapter_id: "postprocess-generic".into(),
            params: params(json!({ "format": "obj", "scale": 2.0 })),
        },
    ];
    let job = env.dev.submit(image_job(&image, stages)).await.unwrap();
    let mut saw_postprocessing = false;
    let record = loop {
        match env.wait_for(|e| matches!(e, DevEvent::Job { .. } | DevEvent::Result { .. })).await {
            DevEvent::Job { job: j } if j.id == job.id && j.state == JobState::Postprocessing => saw_postprocessing = true,
            DevEvent::Job { job: j } if j.id == job.id && j.state == JobState::Failed => panic!("job failed: {:?}", j.error),
            DevEvent::Result { record } if record.job_id == job.id => break record,
            _ => {}
        }
    };
    assert!(saw_postprocessing);
    let done = env.generator.engine().job(&job.id).unwrap();
    let mut names: Vec<_> = record.files.iter().map(|f| f.name.clone()).collect();
    names.sort();
    assert!(names.contains(&"model.obj".to_string()), "{names:?}");
    for f in &record.files {
        let bytes = std::fs::read(&f.path).unwrap();
        let expected = done.outputs.iter().find(|o| o.name == f.name).unwrap();
        assert_eq!(sha256_hex(&bytes), expected.sha256, "{}", f.name);
    }
    let obj = std::fs::read_to_string(record.files.iter().find(|f| f.name == "model.obj").unwrap().path.clone()).unwrap();
    assert!(obj.lines().any(|l| l.starts_with("v ")));
    assert!(obj.lines().any(|l| l.starts_with("f ")));

    env.shutdown().await;
}

/// Only where Blender is installed, so not in CI; generator-core's `blender` test covers how it is started.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn roblox_stage_runs_in_blender() {
    let mut env = Env::start().await;
    let Some(blender) = env.generator.engine().machine().blender else {
        eprintln!("skipped: no Blender here");
        return env.shutdown().await;
    };
    let roblox = env.generator.engine().adapters().into_iter().find(|a| a.id == "postprocess-roblox").unwrap();
    assert!(roblox.available, "{blender:?}: {:?}", roblox.unavailable_reason);
    env.pair().await;

    let image = env.write_png("würfel.png");
    let stages = vec![
        mock_stage(json!({ "steps": 1, "step_ms": 0, "shape": "cube" })),
        StageSpec {
            kind: StageKind::Postprocess,
            adapter_id: "postprocess-roblox".into(),
            params: params(json!({ "size_studs": 7 })),
        },
    ];
    let job = env.dev.submit(image_job(&image, stages)).await.unwrap();
    let record = loop {
        match env.wait_for(|e| matches!(e, DevEvent::Job { .. } | DevEvent::Result { .. })).await {
            DevEvent::Job { job: j } if j.id == job.id && j.state == JobState::Failed => panic!("job failed: {:?}", j.error),
            DevEvent::Result { record } if record.job_id == job.id => break record,
            _ => {}
        }
    };
    assert_eq!(record.files.len(), 1);
    let glb = std::fs::read(&record.files[0].path).unwrap();
    let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let gltf: Value = serde_json::from_slice(&glb[20..20 + length]).unwrap();
    let positions = gltf["meshes"][0]["primitives"][0]["attributes"]["POSITION"].as_u64().unwrap() as usize;
    let bounds = &gltf["accessors"][positions];
    let height = bounds["max"][1].as_f64().unwrap() - bounds["min"][1].as_f64().unwrap();
    assert!((height - 7.0).abs() < 1e-3, "{height} studs");

    env.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnects_and_resyncs_after_generator_restart() {
    // A fixed free port so the restarted generator comes back at the same address.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut env = Env::start_on(port).await;
    env.pair().await;
    let image = env.write_png("before.png");
    let first = env.dev.submit(image_job(&image, vec![mock_stage(json!({ "steps": 1, "step_ms": 0 }))])).await.unwrap();
    env.wait_for(|e| matches!(e, DevEvent::Result { record } if record.job_id == first.id)).await;

    // Generator goes away: the dev side notices and starts retrying.
    env.generator.shutdown().await;
    env.wait_for(|e| matches!(e, DevEvent::Status { status: ConnectionStatus::Retrying { .. }, .. })).await;
    assert!(env.dev.submit(image_job(&image, vec![mock_stage(json!({}))])).await.is_err());

    // Same data folder and port: the token (stored hashed) and the queue survive the restart.
    let generator = start_generator(&env.gen_dir.0, port).await;
    env.generator = generator;
    env.dev.retry_now();
    let synced = env.wait_for(|e| matches!(e, DevEvent::Synced { jobs, .. } if !jobs.is_empty())).await;
    let DevEvent::Synced { jobs, adapters } = synced else { unreachable!() };
    assert!(jobs.iter().any(|j| j.id == first.id && j.state == JobState::Done));
    assert!(adapters.iter().any(|a| a.id == "mock"));
    assert!(matches!(env.dev.snapshot().status, ConnectionStatus::Connected { .. }));

    let second = env.dev.submit(image_job(&image, vec![mock_stage(json!({ "steps": 1, "step_ms": 0 }))])).await.unwrap();
    env.wait_for(|e| matches!(e, DevEvent::Result { record } if record.job_id == second.id)).await;
    env.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revoked_tokens_and_bad_codes_are_rejected() {
    let mut env = Env::start().await;

    // Wrong pairing code.
    let err = env.dev.pair(&format!("127.0.0.1:{}", env.port), "000000").await;
    let code = env.generator.engine().pairing_info().code;
    if code != "000000" {
        assert!(err.is_err());
    }

    env.pair().await;
    // Revoking on the generator ends the session, and the dev side stops retrying.
    env.generator.engine().revoke_all_tokens();
    let ev = env.wait_for(|e| matches!(e, DevEvent::Status { status: ConnectionStatus::Failed { .. }, .. })).await;
    let DevEvent::Status { status: ConnectionStatus::Failed { code, .. }, .. } = ev else { unreachable!() };
    assert_eq!(code, Some(ErrorCode::Unauthorized));

    // HTTP endpoints need the token too.
    let resp = reqwest::Client::new()
        .head(format!("http://127.0.0.1:{}/uploads/abc", env.port))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::UNAUTHORIZED);
    env.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mismatched_protocol_major_is_rejected() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let env = Env::start().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/ws", env.port)).await.unwrap();
    let hello = ClientMessage::new(
        "someone",
        ClientBody::Hello {
            protocol_version: format!("{}.0", PROTOCOL_MAJOR + 1),
            app_version: "9.9.9".into(),
            token: "nope".into(),
            client_name: None,
        },
    );
    ws.send(Message::text(serde_json::to_string(&hello).unwrap())).await.unwrap();
    let reply = loop {
        match ws.next().await.expect("a reply").unwrap() {
            Message::Text(t) => break serde_json::from_str::<ServerMessage>(t.as_str()).unwrap(),
            _ => continue,
        }
    };
    match reply {
        ServerMessage::Error { code, message, .. } => {
            assert_eq!(code, ErrorCode::ProtocolMismatch);
            assert!(message.contains("mismatch"), "{message}");
        }
        other => panic!("expected protocol_mismatch, got {other:?}"),
    }
    env.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reopened_dev_app_reconnects_to_the_saved_generator() {
    let mut env = Env::start().await;
    env.pair().await;

    // Like quitting and reopening the app: same data folder, same keychain.
    let reopened = new_dev_core(&env.dev_dir.0, env.tokens.clone());
    let mut events = reopened.subscribe();
    // start() once deadlocked on the settings lock whenever a connection was saved, which froze
    // the window on the app's second launch.
    let started = start_on_thread(&reopened);
    tokio::task::spawn_blocking(move || started.recv_timeout(Duration::from_secs(10)))
        .await
        .unwrap()
        .expect("start() returned (no deadlock)");
    assert!(reopened.snapshot().settings.active.is_some(), "the saved connection stays active");
    next_matching(&mut events, |e| matches!(e, DevEvent::Status { status: ConnectionStatus::Connected { .. }, .. })).await;
    let image = env.write_png("after reopen.png");
    let job = reopened.submit(image_job(&image, vec![mock_stage(json!({ "steps": 1, "step_ms": 0 }))])).await.unwrap();
    assert_eq!(job.client_id, env.dev.client_id(), "same app identity after reopening");

    reopened.disconnect();
    env.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn keychain_prompt_shows_connecting_until_answered() {
    let mut env = Env::start().await;
    env.pair().await;

    for allow in [false, true] {
        let keychain = PromptingKeychain::new(env.tokens.clone());
        let dev = new_dev_core(&env.dev_dir.0, keychain.clone());
        let mut events = dev.subscribe();
        let _started = start_on_thread(&dev);

        // While macOS is asking, the app says it's connecting (not "Not connected") and still
        // answers snapshot() (it renders the window).
        next_matching(&mut events, |e| matches!(e, DevEvent::Status { status: ConnectionStatus::Connecting { .. }, .. })).await;
        assert!(matches!(dev.snapshot().status, ConnectionStatus::Connecting { .. }));

        keychain.answer(allow);
        if allow {
            next_matching(&mut events, |e| matches!(e, DevEvent::Status { status: ConnectionStatus::Connected { .. }, .. })).await;
            dev.disconnect();
        } else {
            let ev = next_matching(&mut events, |e| matches!(e, DevEvent::Status { status: ConnectionStatus::Failed { .. }, .. })).await;
            let DevEvent::Status { status: ConnectionStatus::Failed { error, .. }, .. } = ev else { unreachable!() };
            assert!(error.contains("keychain"), "{error}");
        }
    }
    env.shutdown().await;
}
