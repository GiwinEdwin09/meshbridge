//! Installs a tiny adapter with the real uv: no GPU, one small package. Needs a network connection
//! and uv, either from `pnpm fetch:uv` (part of `pnpm build:ui`) or on PATH.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use meshbridge_generator_core::install::{AdapterSetup, SetupState};
use meshbridge_generator_core::{Generator, GeneratorOptions, GeneratorSettings};
use meshbridge_protocol::*;

const WAIT: Duration = Duration::from_secs(180);

const MANIFEST: &str = r#"
id = "tiny"
name = "Tiny"
version = "1.0.0"
kind = "generate"
inputs = ["text"]
outputs = ["txt"]
[setup]
python = "3.11"
install = ["-r requirements.txt"]
post_install = "setup.py"
license = "Tiny licence"
[run]
entry = "run_adapter.py"
"#;

const SETUP: &str = r#"
import json, os, pathlib, subprocess, sys, time
import six
here = pathlib.Path(__file__).parent
models = pathlib.Path(os.environ["MESHBRIDGE_MODEL_DIR"])
print(json.dumps({"type": "stage", "name": "Fetching weights", "total": 2}))
(models / "weights.txt").write_text("weights for six " + six.__version__, encoding="utf-8")
print(json.dumps({"type": "progress", "step": 1}))
if (here / "broken").exists():
    print(json.dumps({"type": "error", "msg": "the download is broken"}))
    sys.exit(1)
if (here / "slow").exists():
    helper = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
    (models / "pids.tmp").write_text(f"{os.getpid()} {helper.pid}")
    (models / "pids.tmp").rename(models / "pids")
    time.sleep(600)
"#;

const RUN: &str = r#"
import json, os, pathlib, sys, time
import six
job = json.load(open(sys.argv[sys.argv.index("--job") + 1], encoding="utf-8"))
if job["inputs"][0]["text"] == "slow":
    time.sleep(600)
weights = (pathlib.Path(os.environ["MESHBRIDGE_MODEL_DIR"]) / "weights.txt").read_text(encoding="utf-8")
(pathlib.Path(job["output_dir"]) / "out.txt").write_text(f"{weights}|{sys.prefix != sys.base_prefix}", encoding="utf-8")
print(json.dumps({"type": "output", "path": "out.txt"}))
"#;

struct Env {
    root: PathBuf,
    adapter: PathBuf,
    generator: Arc<Generator>,
}

impl Env {
    async fn start(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("mb tést {tag} {}", std::process::id()));
        let adapter = root.join("adapters").join("tiny");
        std::fs::create_dir_all(&adapter).unwrap();
        for (name, text) in [("adapter.toml", MANIFEST), ("requirements.txt", "six==1.17.0\n"), ("setup.py", SETUP), ("run_adapter.py", RUN)] {
            std::fs::write(adapter.join(name), text).unwrap();
        }
        let mut opts = GeneratorOptions::in_dir(root.clone());
        opts.bundled_uv = fetched_uv();
        opts.bind_host = Some("127.0.0.1".parse().unwrap());
        opts.port_override = Some(0);
        opts.stats_interval = None;
        opts.settings = Some(GeneratorSettings { keep_awake: false, cancel_grace_secs: 1, ..GeneratorSettings::default() });
        let generator = Generator::start(opts).await.unwrap();
        assert!(generator.engine().machine().uv.is_some(), "uv not found: run `pnpm fetch:uv`");
        Self { root, adapter, generator }
    }

    fn setup(&self) -> AdapterSetup {
        self.generator.engine().adapter_statuses().into_iter().find_map(|s| s.setup).expect("tiny has a setup")
    }

    fn unavailable(&self) -> Option<String> {
        let tiny = self.generator.engine().adapters().into_iter().find(|a| a.id == "tiny").unwrap();
        assert_eq!(tiny.available, tiny.unavailable_reason.is_none());
        tiny.unavailable_reason
    }

    async fn install(&self) {
        self.generator.engine().install_adapter("tiny", true).await.unwrap();
        assert_eq!(self.setup().state, SetupState::Installing);
        assert_eq!(self.unavailable().as_deref(), Some("It is being installed"));
    }

    /// Waits for the running install or uninstall to end.
    async fn settled(&self) -> AdapterSetup {
        wait("the install to end", || {
            let setup = self.setup();
            // The state on disk is read again right after the run ends.
            let greyed = self.unavailable().is_some_and(|r| r.starts_with("It is being"));
            (!greyed && !matches!(setup.state, SetupState::Installing | SetupState::Removing)).then_some(setup)
        })
        .await
    }

    fn only_dir(&self, name: &str) -> Option<PathBuf> {
        std::fs::read_dir(self.root.join(name)).ok()?.flatten().map(|e| e.path()).next()
    }

    fn submit(&self, text: &str) -> JobInfo {
        let input = JobInput { kind: InputKind::Text, name: "prompt".into(), upload_id: None, text: Some(text.into()) };
        let stage = StageSpec { kind: StageKind::Generate, adapter_id: "tiny".into(), params: Default::default() };
        let request = JobRequest { label: None, inputs: vec![input], stages: vec![stage] };
        self.generator.engine().submit("client", None, request).unwrap()
    }

    async fn job_ends(&self, id: &str) -> JobInfo {
        wait("the job to end", || self.generator.engine().job(id).filter(|j| j.state.is_terminal())).await
    }

    async fn rescan(&self) -> SetupState {
        self.generator.engine().rescan_adapters().await;
        self.setup().state
    }

    async fn stop(self) {
        self.generator.shutdown().await;
        std::fs::remove_dir_all(&self.root).ok();
    }
}

fn fetched_uv() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/generator/src-tauri/binaries");
    let is_uv = |p: &PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        name.starts_with("meshbridge-uv-") && !name.ends_with(".version")
    };
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(is_uv)
}

async fn wait<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(v) = check() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn alive(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
    let mut sys = System::new().unwrap();
    let pid = Pid::from_u32(pid);
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing());
    sys.process(pid).is_some_and(|p| !matches!(p.status(), ProcessStatus::Zombie | ProcessStatus::Dead))
}

#[tokio::test(flavor = "multi_thread")]
async fn installs_runs_and_uninstalls() {
    let env = Env::start("ok").await;
    let engine = env.generator.engine().clone();
    assert_eq!(env.setup().state, SetupState::Missing);
    assert!(env.unavailable().unwrap().contains("Not installed yet"));
    assert!(engine.install_adapter("tiny", false).await.unwrap_err().contains("Tiny licence"));

    env.install().await;
    assert!(engine.install_adapter("tiny", true).await.unwrap_err().contains("still running"));
    let setup = env.settled().await;
    assert_eq!((setup.state, setup.error), (SetupState::Ready, None));
    assert_eq!(env.unavailable(), None);
    let log: Vec<_> = engine.logs().into_iter().filter(|l| l.source == "install:tiny").map(|l| l.message).collect();
    assert!(log.iter().any(|l| l.contains("six==1.17.0")), "uv's output is in the log: {log:#?}");

    // Jobs run in the environment and find the model files.
    let job = env.job_ends(&env.submit("hello").id).await;
    assert_eq!(job.state, JobState::Done, "{:?}", job.error);
    let out = std::fs::read_to_string(engine.job_dir(&job.id).join("files").join(&job.outputs[0].name)).unwrap();
    assert_eq!(out, "weights for six 1.17.0|True");

    // An adapter in use can't be replaced or removed.
    let job = env.submit("slow");
    assert!(engine.install_adapter("tiny", true).await.unwrap_err().contains("A job uses Tiny"));
    assert!(engine.uninstall_adapter("tiny").await.unwrap_err().contains("A job uses Tiny"));
    wait("the job to start", || engine.cancel(&job.id).ok()).await;
    env.job_ends(&job.id).await;

    // Other line endings don't matter; other packages do.
    std::fs::write(env.adapter.join("requirements.txt"), "six==1.17.0\r\n").unwrap();
    assert_eq!(env.rescan().await, SetupState::Ready);
    std::fs::write(env.adapter.join("requirements.txt"), "six==1.16.0\n").unwrap();
    assert_eq!(env.rescan().await, SetupState::Outdated);
    assert!(env.unavailable().unwrap().contains("Reinstall"));

    engine.uninstall_adapter("tiny").await.unwrap();
    let setup = env.settled().await;
    assert_eq!((setup.state, setup.removable, setup.error), (SetupState::Missing, false, None));
    assert_eq!((env.only_dir("envs"), env.only_dir("models")), (None, None));
    assert!(!env.root.join("uv").exists());
    env.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_install_is_never_ready_and_can_be_retried() {
    let env = Env::start("fail").await;
    std::fs::write(env.adapter.join("broken"), "").unwrap();
    env.install().await;
    let setup = env.settled().await;
    assert_eq!((setup.state, setup.error.as_deref()), (SetupState::Missing, Some("the download is broken")));
    assert!(env.unavailable().is_some());
    assert_eq!(env.only_dir("envs"), None);
    assert!(setup.removable, "downloaded model files are kept for the next try");

    std::fs::remove_file(env.adapter.join("broken")).unwrap();
    env.install().await;
    let setup = env.settled().await;
    assert_eq!((setup.state, setup.error), (SetupState::Ready, None));

    // What a crash in the middle of an install leaves behind: a working Python, but no marker.
    let installed = env.only_dir("envs").unwrap();
    std::fs::remove_file(installed.join("meshbridge.json")).unwrap();
    assert_eq!(env.rescan().await, SetupState::Unfinished);
    assert!(env.unavailable().unwrap().contains("didn't finish"));

    // uv's own explanation reaches the user.
    std::fs::write(env.adapter.join("requirements.txt"), "six==99.99\n").unwrap();
    env.rescan().await;
    env.install().await;
    let error = env.settled().await.error.unwrap();
    assert!(error.contains("six==99.99"), "{error}");
    env.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_an_install_kills_everything_it_started() {
    let env = Env::start("cancel").await;
    std::fs::write(env.adapter.join("slow"), "").unwrap();
    env.install().await;
    let pids = wait("the helper process", || std::fs::read_to_string(env.only_dir("models")?.join("pids")).ok()).await;
    let pids: Vec<u32> = pids.split(' ').map(|p| p.parse().unwrap()).collect();
    assert!(pids.iter().all(|&p| alive(p)));

    env.generator.engine().cancel_install("tiny").unwrap();
    let setup = env.settled().await;
    assert_eq!((setup.state, setup.error), (SetupState::Missing, None));
    assert!(!pids.iter().any(|&p| alive(p)), "a process survived the cancel");
    assert_eq!(env.only_dir("envs"), None);

    // Quitting stops an install the same way.
    std::fs::remove_file(env.only_dir("models").unwrap().join("pids")).unwrap();
    env.install().await;
    let pids = wait("the helper process", || std::fs::read_to_string(env.only_dir("models")?.join("pids")).ok()).await;
    env.generator.shutdown().await;
    assert!(!pids.split(' ').any(|p| alive(p.parse().unwrap())), "a process survived quitting");
    env.stop().await;
}
