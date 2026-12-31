//! Installs adapter environments with uv: one virtual environment per adapter.
//!
//! - Every step is a child process run by `worker::run_worker`, so cancelling an install (or
//!   quitting) kills everything it started, just like a job.
//! - `<env>/meshbridge.json` is written after the very last step and removed first when anything
//!   changes. Only an environment with a matching marker counts as installed.
//! - uv's cache and the Pythons it downloads stay in the generator's data folder, so nothing on
//!   the machine changes outside it.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use meshbridge_protocol::now_ms;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use crate::adapters::{machine_reason, Adapter, RawSetup};
use crate::engine::{lock, Engine, JobEnd};
use crate::events::GeneratorEvent;
use crate::machine::{find_on_path, venv_python, MachineInfo};
use crate::util::sha256_hex;
use crate::worker::{run_worker, WorkerEvent, WorkerSpec};

const MARKER_FILE: &str = "meshbridge.json";
const DEFAULT_PYTHON: &str = "3.11";
/// uv and git have nothing to save, so an install gets less time to stop than a job.
const CANCEL_GRACE: Duration = Duration::from_secs(2);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);
const ERROR_LINES: usize = 12;

// ------------------------------------------------------------------ state on disk

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvState {
    Missing,
    /// A folder without a valid marker: the app stopped in the middle of an install.
    Unfinished,
    /// Installed, but `[setup]` (or a file it uses) has changed since.
    Outdated,
    Ready,
}

#[derive(Serialize, Deserialize)]
struct Marker {
    fingerprint: String,
    installed_at: i64,
}

pub fn env_state(adapter: &Adapter, envs_root: &Path) -> EnvState {
    let env = adapter.env_dir(envs_root);
    if !env.exists() {
        return EnvState::Missing;
    }
    let marker = std::fs::read(env.join(MARKER_FILE)).ok().and_then(|b| serde_json::from_slice::<Marker>(&b).ok());
    match marker {
        Some(_) if !venv_python(&env).is_file() => EnvState::Unfinished,
        Some(m) if m.fingerprint == fingerprint(adapter, envs_root) => EnvState::Ready,
        Some(_) => EnvState::Outdated,
        None => EnvState::Unfinished,
    }
}

/// Changes whenever installing again would give a different environment. Includes the location,
/// because virtual environments can't be moved.
fn fingerprint(adapter: &Adapter, envs_root: &Path) -> String {
    let s = &adapter.setup;
    let mut parts = vec![format!("{:?}", (&s.python, &s.repo, &s.commit, &s.install, &s.post_install))];
    parts.push(adapter.env_dir(envs_root).display().to_string());
    let mut files: Vec<String> = s.post_install.iter().cloned().collect();
    for line in &s.install {
        let args = split_args(line).unwrap_or_default();
        files.extend(args.windows(2).filter(|w| matches!(w[0].as_str(), "-r" | "--requirement" | "-c" | "--constraint")).map(|w| w[1].clone()));
    }
    for file in files {
        // Line endings may differ between a git checkout and a packaged app.
        let text = std::fs::read_to_string(adapter.dir.join(&file)).unwrap_or_default().replace("\r\n", "\n");
        parts.push(sha256_hex(text.as_bytes()));
    }
    sha256_hex(parts.join("\n").as_bytes())
}

/// Splits a `[setup] install` line into arguments. Quotes group words; there is no other syntax,
/// so backslashes in Windows paths are safe.
pub fn split_args(line: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current: Option<String> = None;
    let mut quote: Option<char> = None;
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.get_or_insert_default().push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                current.get_or_insert_default();
            }
            None if c.is_whitespace() => args.extend(current.take()),
            None => current.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err("unclosed quote".into());
    }
    args.extend(current);
    if args.is_empty() {
        return Err("is empty".into());
    }
    Ok(args)
}

// ------------------------------------------------------------------ what the UI sees

#[derive(Serialize, Deserialize, TS, Debug, Clone, Copy, PartialEq, Eq)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    Missing,
    Unfinished,
    Outdated,
    Ready,
    Installing,
    Removing,
}

/// The step an install is on.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct SetupStep {
    /// Counts from 1.
    pub index: u32,
    pub total: u32,
    pub title: String,
    /// 0 to 1, if the step reports progress.
    pub fraction: Option<f64>,
    pub message: Option<String>,
}

/// An adapter's own environment: whether it's installed and what installing it takes.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct AdapterSetup {
    pub state: SetupState,
    /// Why it can't be installed on this machine, if it can't.
    pub blocked: Option<String>,
    /// There is something on disk that Uninstall would delete.
    pub removable: bool,
    pub download_gb: Option<f64>,
    pub disk_gb: Option<f64>,
    /// A licence to accept before installing.
    pub license: Option<String>,
    pub license_url: Option<String>,
    pub license_note: Option<String>,
    /// While installing.
    pub step: Option<SetupStep>,
    /// Why the last install or uninstall failed.
    pub error: Option<String>,
}

impl AdapterSetup {
    pub fn new(adapter: &Adapter, machine: &MachineInfo, envs_root: &Path) -> Self {
        let RawSetup { download_gb, disk_gb, license, license_url, license_note, .. } = adapter.setup.clone();
        let no_uv = || machine.uv.is_none().then(|| "uv is missing. Install the generator again, or put uv on PATH.".to_string());
        Self {
            state: match env_state(adapter, envs_root) {
                EnvState::Missing => SetupState::Missing,
                EnvState::Unfinished => SetupState::Unfinished,
                EnvState::Outdated => SetupState::Outdated,
                EnvState::Ready => SetupState::Ready,
            },
            blocked: machine_reason(adapter, machine).or_else(no_uv),
            removable: adapter.env_dir(envs_root).exists() || adapter.model_dir(envs_root).exists(),
            download_gb,
            disk_gb,
            license,
            license_url,
            license_note,
            step: None,
            error: None,
        }
    }
}

/// An install or uninstall in progress, or the last failed one.
pub(crate) struct InstallRun {
    pub(crate) token: CancellationToken,
    removing: bool,
    active: bool,
    step: Option<SetupStep>,
    error: Option<String>,
}

impl InstallRun {
    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    pub(crate) fn blocked_reason(&self) -> &'static str {
        if self.removing { "It is being uninstalled" } else { "It is being installed" }
    }
}

// ------------------------------------------------------------------ steps

struct Step {
    title: String,
    spec: WorkerSpec,
}

fn checkout_steps(git: &Path, url: &str, commit: &str, repo: &Path) -> Vec<Vec<OsString>> {
    let args = |list: &[&str]| {
        let mut all: Vec<OsString> = vec![git.into(), "-C".into(), repo.into(), "-c".into(), "core.longpaths=true".into()];
        all.extend(list.iter().map(Into::into));
        all
    };
    vec![
        vec![git.into(), "init".into(), "--quiet".into(), repo.into()],
        args(&["fetch", "--depth", "1", url, commit]),
        args(&["checkout", "--quiet", "FETCH_HEAD"]),
    ]
}

impl Engine {
    /// Variables every program of an adapter gets: its workers and its install steps.
    pub(crate) fn adapter_env(&self, adapter: &Adapter) -> Vec<(String, String)> {
        let mut env = vec![("MESHBRIDGE_ADAPTER_DIR".to_string(), adapter.dir.display().to_string())];
        if adapter.needs_env() {
            let models = adapter.model_dir(&self.envs_root);
            env.extend([
                ("MESHBRIDGE_MODEL_DIR".into(), models.display().to_string()),
                ("MESHBRIDGE_REPO_DIR".into(), adapter.repo_dir(&self.envs_root).display().to_string()),
                // Weights that libraries fetch by themselves belong to the adapter too, so that
                // uninstalling really frees the space.
                ("HF_HUB_CACHE".into(), models.join("hf").display().to_string()),
                ("TORCH_HOME".into(), models.join("torch").display().to_string()),
                // Someone's global Python settings must not leak into the environment.
                ("PYTHONPATH".into(), String::new()),
                ("PYTHONHOME".into(), String::new()),
            ]);
        }
        env
    }

    fn setup_steps(&self, adapter: &Adapter, uv: &Path) -> Result<Vec<Step>, String> {
        let setup = &adapter.setup;
        let env_dir = adapter.env_dir(&self.envs_root);
        let repo_dir = adapter.repo_dir(&self.envs_root);
        let python = venv_python(&env_dir);
        let mut env = self.adapter_env(adapter);
        let uv_dir = self.paths.uv();
        env.extend(
            [
                ("UV_CACHE_DIR", uv_dir.join("cache").display().to_string()),
                ("UV_PYTHON_INSTALL_DIR", uv_dir.join("python").display().to_string()),
                ("UV_PYTHON_PREFERENCE", "only-managed".into()),
                ("UV_PYTHON_INSTALL_REGISTRY", "0".into()),
                ("UV_PYTHON_INSTALL_BIN", "0".into()),
                ("UV_NO_CONFIG", "1".into()),
                // Otherwise the first job does it, which takes a minute for a package like PyTorch.
                ("UV_COMPILE_BYTECODE", "1".into()),
                ("UV_HTTP_TIMEOUT", "120".into()),
                ("GIT_TERMINAL_PROMPT", "0".into()),
            ]
            .map(|(k, v)| (k.to_string(), v)),
        );
        let step = |title: String, program: PathBuf, args: Vec<OsString>| Step {
            title,
            spec: WorkerSpec { program, args, cwd: adapter.dir.clone(), env: env.clone() },
        };

        let version = setup.python.as_deref().unwrap_or(DEFAULT_PYTHON);
        let mut steps = vec![step(
            format!("Setting up Python {version}"),
            uv.into(),
            vec!["venv".into(), "--no-project".into(), "--python".into(), version.into(), env_dir.into()],
        )];
        if let (Some(url), Some(commit)) = (&setup.repo, &setup.commit) {
            let git = find_on_path(&format!("git{}", std::env::consts::EXE_SUFFIX))
                .ok_or("This adapter needs Git to download its source code. Install Git, then try again.")?;
            for mut command in checkout_steps(&git, url, commit, &repo_dir) {
                command.remove(0);
                steps.push(step("Downloading source code".into(), git.clone(), command));
            }
        }
        for line in &setup.install {
            let mut args: Vec<OsString> = ["pip", "install", "--python"].map(Into::into).to_vec();
            args.push(python.clone().into());
            let repo = repo_dir.display().to_string();
            args.extend(split_args(line)?.iter().map(|a| a.replace("{repo}", &repo).into()));
            steps.push(step(format!("Installing packages: {line}"), uv.into(), args));
        }
        if let Some(script) = &setup.post_install {
            steps.push(step(format!("Running {script}"), python, vec![adapter.dir.join(script).into()]));
        }
        Ok(steps)
    }

    // -------------------------------------------------------------- commands

    /// Installs an adapter's environment from scratch, replacing the one it has. Returns once it
    /// has started; progress arrives as `GeneratorEvent::Setup` and log lines.
    ///
    /// `async` although it doesn't wait: it needs the Tokio runtime, and Tauri runs plain commands
    /// on the window's thread, where starting a task panics. The same goes for uninstalling.
    pub async fn install_adapter(self: &Arc<Self>, id: &str, accept_license: bool) -> Result<(), String> {
        let adapter = self.installable(id)?;
        let machine = self.machine();
        if let Some(reason) = AdapterSetup::new(&adapter, &machine, &self.envs_root).blocked {
            return Err(reason);
        }
        if let (Some(license), false) = (&adapter.setup.license, accept_license) {
            return Err(format!("Accept the {license} first"));
        }
        let steps = self.setup_steps(&adapter, Path::new(&machine.uv.unwrap_or_default()))?;
        let token = self.begin(&adapter, false)?;
        if let Some(license) = &adapter.setup.license {
            self.log_install(id, "info", format!("Licence accepted: {license}"));
        }
        let engine = self.clone();
        tokio::spawn(async move {
            let started = Instant::now();
            let mut result = engine.run_install(&adapter, steps, &token).await;
            match &result {
                Ok(()) => engine.log_install(&adapter.info.id, "info", format!("Installed in {:.0} s", started.elapsed().as_secs_f32())),
                Err(_) => {
                    // Everything it started has been killed. What it downloaded stays in uv's
                    // cache and the model folder, so trying again is quick.
                    if let Err(e) = remove_env(&adapter, &engine.envs_root).await {
                        engine.log_install(&adapter.info.id, "warn", format!("Couldn't clean up the unfinished environment: {e}"));
                    }
                }
            }
            if matches!(result, Err(JobEnd::Cancelled)) {
                engine.log_install(&adapter.info.id, "info", "Install cancelled".into());
                result = Ok(());
            }
            engine.finish(&adapter, result).await;
        });
        Ok(())
    }

    pub fn cancel_install(&self, id: &str) -> Result<(), String> {
        let installs = lock(&self.installs);
        let run = installs.get(id).filter(|r| r.active && !r.removing).ok_or("It isn't being installed")?;
        run.token.cancel();
        drop(installs);
        self.log_install(id, "info", "Cancelling: stopping everything the install started".into());
        Ok(())
    }

    /// Deletes an adapter's environment and model files. The adapter itself stays.
    pub async fn uninstall_adapter(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let adapter = self.installable(id)?;
        self.begin(&adapter, true)?;
        let engine = self.clone();
        tokio::spawn(async move {
            let result = engine.run_uninstall(&adapter).await;
            if result.is_ok() {
                engine.log_install(&adapter.info.id, "info", "Uninstalled".into());
            }
            let result = result.map_err(|e| JobEnd::Failed(format!("Couldn't delete everything: {e}. Close programs that use these files, then try again.")));
            engine.finish(&adapter, result).await;
        });
        Ok(())
    }

    /// Overlays a running or failed install on what's on disk.
    pub(crate) fn add_install_state(&self, id: &str, setup: &mut AdapterSetup) {
        if let Some(run) = lock(&self.installs).get(id) {
            if run.active {
                setup.state = if run.removing { SetupState::Removing } else { SetupState::Installing };
            }
            setup.step = run.step.clone();
            setup.error = run.error.clone();
        }
    }

    pub(crate) fn is_installing(&self) -> bool {
        lock(&self.installs).values().any(InstallRun::is_active)
    }

    // -------------------------------------------------------------- internals

    fn installable(&self, id: &str) -> Result<Adapter, String> {
        self.adapter(id).filter(Adapter::needs_env).ok_or_else(|| format!("Adapter \"{id}\" has nothing to install"))
    }

    fn log_install(&self, id: &str, level: &str, message: String) {
        self.log(level, None, &format!("install:{id}"), message);
    }

    /// Reserves the adapter. One at a time: installs are heavy and share uv's cache.
    fn begin(&self, adapter: &Adapter, removing: bool) -> Result<CancellationToken, String> {
        let id = &adapter.info.id;
        if self.shutdown.is_cancelled() {
            return Err("The generator is shutting down".into());
        }
        let uses_it = |j: &meshbridge_protocol::JobInfo| !j.state.is_terminal() && j.request.stages.iter().any(|s| s.adapter_id == *id);
        if self.jobs().iter().any(uses_it) {
            return Err(format!("A job uses {}. Wait until it's done, or cancel it first.", adapter.info.name));
        }
        let token = CancellationToken::new();
        {
            let mut installs = lock(&self.installs);
            if installs.values().any(InstallRun::is_active) {
                return Err("Another install or uninstall is still running. Wait until it's done.".into());
            }
            installs.insert(id.clone(), InstallRun { token: token.clone(), removing, active: true, step: None, error: None });
        }
        self.update_keep_awake();
        self.publish_adapters(None);
        Ok(token)
    }

    async fn finish(&self, adapter: &Adapter, result: Result<(), JobEnd>) {
        {
            let mut installs = lock(&self.installs);
            match (result, installs.get_mut(&adapter.info.id)) {
                (Err(JobEnd::Failed(e)), Some(run)) => {
                    run.active = false;
                    run.step = None;
                    // The rest of the message, if any, is output that's already in the log.
                    let summary = e.lines().next().unwrap_or_default().to_string();
                    run.error = Some(e);
                    drop(installs);
                    self.log_install(&adapter.info.id, "error", summary);
                }
                _ => {
                    installs.remove(&adapter.info.id);
                }
            }
        }
        self.update_keep_awake();
        self.scan_adapters().await;
    }

    async fn run_install(&self, adapter: &Adapter, steps: Vec<Step>, token: &CancellationToken) -> Result<(), JobEnd> {
        let failed = |what: &str, e: std::io::Error| JobEnd::Failed(format!("{what}: {e}"));
        let fingerprint = fingerprint(adapter, &self.envs_root);
        remove_env(adapter, &self.envs_root).await.map_err(|e| failed("Couldn't delete the old environment", e))?;
        for dir in [self.envs_root.clone(), adapter.model_dir(&self.envs_root)] {
            std::fs::create_dir_all(&dir).map_err(|e| failed("Couldn't create a folder", e))?;
        }
        let total = steps.len() as u32;
        for (i, step) in steps.into_iter().enumerate() {
            if token.is_cancelled() {
                return Err(JobEnd::Cancelled);
            }
            self.log_install(&adapter.info.id, "info", step.title.clone());
            let progress = SetupStep { index: i as u32 + 1, total, title: step.title, fraction: None, message: None };
            self.run_step(adapter, progress, step.spec, token).await?;
        }
        let marker = serde_json::to_vec_pretty(&Marker { fingerprint, installed_at: now_ms() }).unwrap_or_default();
        let env = adapter.env_dir(&self.envs_root);
        let partial = env.join("meshbridge.json.part");
        std::fs::write(&partial, marker)
            .and_then(|()| std::fs::rename(&partial, env.join(MARKER_FILE)))
            .map_err(|e| failed("Couldn't finish the environment", e))
    }

    async fn run_step(&self, adapter: &Adapter, mut step: SetupStep, spec: WorkerSpec, token: &CancellationToken) -> Result<(), JobEnd> {
        let id = &adapter.info.id;
        self.set_step(id, &step);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let worker = tokio::spawn(run_worker(spec, tx, token.clone(), CANCEL_GRACE));
        let mut sent = Instant::now();
        let mut total = 0;
        let mut reported = None;
        let mut tail: Vec<String> = Vec::new();
        while let Some(event) = rx.recv().await {
            match event {
                WorkerEvent::Stage { name, total: t } => {
                    self.log_install(id, "info", name.clone());
                    total = t;
                    step.message = Some(name);
                    step.fraction = None;
                    self.set_step(id, &step);
                }
                WorkerEvent::Progress { step: done, total: t, message } => {
                    total = t.unwrap_or(total);
                    step.fraction = (total > 0).then(|| (done as f64 / total as f64).min(1.0));
                    step.message = message.or(step.message.take());
                    if sent.elapsed() >= PROGRESS_INTERVAL {
                        sent = Instant::now();
                        self.set_step(id, &step);
                    }
                }
                WorkerEvent::Log { level, msg } => self.log_install(id, &level, msg),
                WorkerEvent::Error { msg } => reported = Some(msg),
                WorkerEvent::Stderr(line) | WorkerEvent::Invalid(line) => {
                    self.log_install(id, "info", line.clone());
                    if tail.len() == ERROR_LINES {
                        tail.remove(0);
                    }
                    tail.push(line);
                }
                WorkerEvent::Output { .. } => {}
            }
        }
        let title = &step.title;
        match worker.await {
            Ok(Ok(outcome)) if outcome.cancelled => Err(JobEnd::Cancelled),
            Ok(Ok(outcome)) if outcome.success => Ok(()),
            Ok(Ok(outcome)) => {
                let code = outcome.code.map_or("it was stopped".into(), |c| format!("exit code {c}"));
                Err(JobEnd::Failed(match reported {
                    Some(msg) => msg,
                    None => format!("{title} failed ({code})\n{}", tail.join("\n")).trim_end().to_string(),
                }))
            }
            Ok(Err(e)) => Err(JobEnd::Failed(format!("{title}: couldn't start: {e}"))),
            Err(e) => Err(JobEnd::Failed(format!("{title}: {e}"))),
        }
    }

    fn set_step(&self, id: &str, step: &SetupStep) {
        if let Some(run) = lock(&self.installs).get_mut(id) {
            run.step = Some(step.clone());
        }
        let setup = self.adapter_statuses().into_iter().find(|s| s.info.as_ref().is_some_and(|i| i.id == id) && s.setup.is_some());
        if let Some(setup) = setup.and_then(|s| s.setup) {
            self.emit(GeneratorEvent::Setup { adapter_id: id.to_string(), setup });
        }
    }

    async fn run_uninstall(&self, adapter: &Adapter) -> std::io::Result<()> {
        remove_env(adapter, &self.envs_root).await?;
        remove_dir(adapter.model_dir(&self.envs_root)).await?;
        // Other environments keep their files: uv hard-links or copies them out of its cache.
        remove_dir(self.paths.uv().join("cache")).await?;
        let unused = std::fs::read_dir(&self.envs_root).map_or(true, |mut d| d.next().is_none());
        if unused {
            remove_dir(self.paths.uv()).await?;
        }
        Ok(())
    }
}

/// Deletes an environment, marker first: whatever happens next, it no longer counts as installed.
async fn remove_env(adapter: &Adapter, envs_root: &Path) -> std::io::Result<()> {
    let env = adapter.env_dir(envs_root);
    match std::fs::remove_file(env.join(MARKER_FILE)) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    remove_dir(env).await
}

/// Deletes a folder. On Windows a virus scanner can hold new files open for a moment, so this
/// tries for about five seconds.
async fn remove_dir(dir: PathBuf) -> std::io::Result<()> {
    let task = tokio::task::spawn_blocking(move || {
        for _ in 0..20 {
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => return Ok(()),
                Err(_) if !dir.exists() => return Ok(()),
                Err(_) => std::thread::sleep(Duration::from_millis(250)),
            }
        }
        std::fs::remove_dir_all(&dir)
    });
    task.await.unwrap_or_else(|e| Err(std::io::Error::other(e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_lines_split_into_arguments() {
        let split = |s| split_args(s).unwrap();
        assert_eq!(split("torch==2.9.1  --index-url https://x/y"), ["torch==2.9.1", "--index-url", "https://x/y"]);
        assert_eq!(split(r#"-r "my reqs.txt" 'a b'c"#), ["-r", "my reqs.txt", "a bc"]);
        assert_eq!(split(r"C:\dir\pkg.whl"), [r"C:\dir\pkg.whl"]);
        assert!(split_args("torch \"oops").is_err());
        assert!(split_args("  ").is_err());
    }

    /// `[setup] repo` only takes https URLs, so this runs its git commands on a local repository.
    #[test]
    fn checks_out_exactly_the_pinned_commit() {
        let git = find_on_path(&format!("git{}", std::env::consts::EXE_SUFFIX)).expect("git");
        let root = std::env::temp_dir().join(format!("mb git ü {}", crate::util::new_id()));
        let (from, to) = (root.join("from"), root.join("to"));
        std::fs::create_dir_all(&from).unwrap();
        let run = |args: &[OsString]| {
            let out = std::process::Command::new(&args[0]).args(&args[1..]).output().unwrap();
            assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let in_from = |list: &[&str]| {
            let mut args: Vec<OsString> = vec![git.clone().into(), "-C".into(), from.clone().into()];
            args.extend(["-c", "user.name=t", "-c", "user.email=t@example.com"].map(Into::into));
            args.extend(list.iter().map(Into::into));
            run(&args)
        };
        in_from(&["init", "--quiet"]);
        in_from(&["config", "uploadpack.allowAnySHA1InWant", "true"]);
        std::fs::write(from.join("model.py"), "one").unwrap();
        in_from(&["add", "."]);
        in_from(&["commit", "--quiet", "-m", "one"]);
        let pinned = in_from(&["rev-parse", "HEAD"]);
        std::fs::write(from.join("model.py"), "two").unwrap();
        in_from(&["commit", "--quiet", "-am", "two"]);

        for command in checkout_steps(&git, &from.display().to_string(), &pinned, &to) {
            run(&command);
        }
        assert_eq!(std::fs::read_to_string(to.join("model.py")).unwrap(), "one");
        std::fs::remove_dir_all(root).ok();
    }
}
