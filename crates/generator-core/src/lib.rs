//! Generator side of meshbridge: accepts jobs over the network, queues them in SQLite, runs
//! adapters as worker processes, streams progress and machine stats, and serves the results.
//!
//! The Tauri generator app and the headless binary are thin shells around [`Generator`].

pub mod adapters;
pub mod db;
pub mod engine;
pub mod events;
pub mod install;
pub mod machine;
pub mod server;
pub mod settings;
pub mod stats;
pub mod util;
pub mod worker;
mod ws;

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use meshbridge_protocol::{now_ms, protocol_version, AdapterSource};
use tokio::sync::Mutex as AsyncMutex;

pub use engine::Engine;
pub use events::*;
pub use settings::{DataPaths, GeneratorSettings};

/// How to start a generator.
#[derive(Debug, Clone)]
pub struct GeneratorOptions {
    /// Queue database and job files.
    pub data_dir: PathBuf,
    /// `settings.json` location.
    pub settings_path: PathBuf,
    /// Adapters shipped with the app.
    pub bundled_adapters: Option<PathBuf>,
    /// The user's own adapters (created if missing).
    pub user_adapters: PathBuf,
    /// The uv shipped with the app. If it's missing, uv on PATH is used.
    pub bundled_uv: Option<PathBuf>,
    /// Listen only on this address (tests use 127.0.0.1). `None` = all interfaces.
    pub bind_host: Option<IpAddr>,
    /// Use this port instead of the one in settings (tests use 0 for a free port).
    pub port_override: Option<u16>,
    /// Use these settings instead of loading them from `settings_path`.
    pub settings: Option<GeneratorSettings>,
    /// Sample CPU/RAM/GPU stats this often. `None` disables the monitor.
    pub stats_interval: Option<Duration>,
    pub app_version: String,
}

impl GeneratorOptions {
    /// Sensible defaults rooted at one folder (used by the headless binary and tests).
    pub fn in_dir(root: PathBuf) -> Self {
        Self {
            settings_path: root.join("settings.json"),
            user_adapters: root.join("adapters"),
            data_dir: root,
            bundled_adapters: None,
            bundled_uv: None,
            bind_host: None,
            port_override: None,
            settings: None,
            stats_interval: Some(Duration::from_secs(1)),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// A running generator.
pub struct Generator {
    engine: Arc<Engine>,
    server: AsyncMutex<Option<server::ServerHandle>>,
    opts: GeneratorOptions,
    _stats: Option<stats::StatsSampler>,
}

impl Generator {
    pub async fn start(mut opts: GeneratorOptions) -> anyhow::Result<Arc<Self>> {
        opts.bundled_adapters = opts.bundled_adapters.map(util::plain_path);
        let settings = match &opts.settings {
            Some(s) => s.clone(),
            None => GeneratorSettings::load(&opts.settings_path),
        };
        let paths = DataPaths::new(opts.data_dir.clone());
        paths.create_all()?;
        std::fs::create_dir_all(&opts.user_adapters)?;
        let envs_root = paths.envs();
        let db = db::Db::open(&paths.db)?;
        let generator_id = match db.meta("generator_id")? {
            Some(id) => id,
            None => {
                let id = util::new_id();
                db.set_meta("generator_id", &id)?;
                id
            }
        };
        let recovered = db.recover_after_restart(now_ms())?;

        let machine = machine::detect(settings.python_path.as_deref(), settings.blender_path.as_deref(), opts.bundled_uv.as_deref()).await;
        let mut adapter_dirs = Vec::new();
        if let Some(b) = &opts.bundled_adapters {
            adapter_dirs.push((b.clone(), AdapterSource::Bundled));
        }
        adapter_dirs.push((opts.user_adapters.clone(), AdapterSource::User));
        let registry = {
            let (dirs, m, e) = (adapter_dirs.clone(), machine.clone(), envs_root.clone());
            tokio::task::spawn_blocking(move || adapters::Registry::scan(&dirs, &m, &e)).await?
        };

        let engine = Arc::new(Engine::new(
            db,
            paths,
            generator_id,
            opts.app_version.clone(),
            settings.clone(),
            registry,
            adapter_dirs,
            envs_root,
            opts.bundled_uv.clone(),
            machine,
        ));
        for id in &recovered {
            engine.log("warn", Some(id), "generator", "Marked failed: it was running when the generator stopped");
        }
        for status in engine.adapter_statuses() {
            for e in &status.errors {
                engine.log("warn", None, "generator", format!("Adapter in {}: {e}", status.dir));
            }
        }

        tokio::spawn(engine.clone().run_scheduler());
        tokio::spawn(engine.clone().run_maintenance());
        let stats = opts.stats_interval.map(|interval| {
            let weak = Arc::downgrade(&engine);
            stats::StatsSampler::start(interval, move |s| {
                if let Some(e) = weak.upgrade() {
                    e.push_stats(s);
                }
            })
        });

        let generator = Arc::new(Self { engine, server: AsyncMutex::new(None), opts, _stats: stats });
        generator.restart_server().await;
        // Clean up anything past retention from previous runs.
        let e = generator.engine.clone();
        tokio::spawn(async move { e.maintenance_pass().await });
        Ok(generator)
    }

    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    /// (Re)binds the server to the configured port. Failures are reported in the server status
    /// (e.g. "port in use") instead of stopping the app.
    pub async fn restart_server(&self) {
        let mut guard = self.server.lock().await;
        if let Some(old) = guard.take() {
            old.stop().await;
        }
        let port = self.opts.port_override.unwrap_or(self.engine.settings().port);
        match server::start(self.engine.clone(), self.opts.bind_host, port).await {
            Ok(handle) => *guard = Some(handle),
            Err(e) => {
                let msg = if e.kind() == std::io::ErrorKind::AddrInUse {
                    format!("Port {port} is already in use. Pick another port in Settings.")
                } else {
                    format!("Couldn't listen on port {port}: {e}")
                };
                self.engine.log("error", None, "generator", msg.clone());
                self.engine.set_server_status(ServerStatus { listening: vec![], port, lan_addresses: vec![], error: Some(msg) });
            }
        }
    }

    /// The port actually bound, if the server is running.
    pub async fn port(&self) -> Option<u16> {
        self.server.lock().await.as_ref().and_then(|s| s.port())
    }

    /// Validates, saves and applies new settings.
    pub async fn update_settings(&self, new: GeneratorSettings) -> Result<GeneratorSettings, String> {
        new.validate()?;
        let old = self.engine.settings();
        new.save(&self.opts.settings_path).map_err(|e| format!("Couldn't save settings: {e}"))?;
        self.engine.set_settings(new.clone());
        if old.port != new.port && self.opts.port_override.is_none() {
            self.restart_server().await;
        }
        if old.python_path != new.python_path || old.blender_path != new.blender_path {
            self.engine.rescan_adapters().await;
        }
        Ok(new)
    }

    pub fn snapshot(&self) -> GeneratorSnapshot {
        let e = &self.engine;
        GeneratorSnapshot {
            generator_id: e.generator_id.clone(),
            version: e.version.clone(),
            protocol_version: protocol_version(),
            settings: e.settings(),
            machine: e.machine(),
            jobs: e.jobs(),
            adapters: e.adapter_statuses(),
            adapter_folders: AdapterFolders {
                bundled: self.opts.bundled_adapters.as_ref().map(|p| p.display().to_string()),
                user: self.opts.user_adapters.display().to_string(),
            },
            clients: e.clients(),
            server: e.server_status(),
            pairing: e.pairing_info(),
            stats_history: e.stats_history(),
            logs: e.logs(),
            data_dir: e.paths.root.display().to_string(),
        }
    }

    pub fn user_adapters_dir(&self) -> &std::path::Path {
        &self.opts.user_adapters
    }

    /// Stops accepting work, cancels running jobs and installs (killing their process trees) and
    /// stops the server.
    pub async fn shutdown(&self) {
        self.engine.cancel_all().await;
        self.engine.shutdown.cancel();
        if let Some(s) = self.server.lock().await.take() {
            s.stop().await;
        }
    }
}
