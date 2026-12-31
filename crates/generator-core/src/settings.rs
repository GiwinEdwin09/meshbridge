//! Generator settings (non-secret), stored as JSON in the app's config folder.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// User-editable settings. Never holds secrets: tokens live hashed in the database.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[serde(default)]
#[ts(export)]
pub struct GeneratorSettings {
    /// Name shown to dev apps. Defaults to the machine's host name.
    pub name: String,
    /// TCP port for the WebSocket + HTTP server.
    pub port: u16,
    /// How many jobs may run at once. 1 is right for a single GPU.
    pub max_concurrent: u32,
    /// Hours to keep finished jobs' output files on the generator.
    pub retention_hours: u32,
    /// Seconds a cancelled worker gets to exit before its process tree is killed.
    pub cancel_grace_secs: u32,
    /// Keep the machine awake while jobs run.
    pub keep_awake: bool,
    /// Override for the Python used to run stdlib-only adapters. Auto-detected when empty.
    pub python_path: Option<String>,
    /// Override for Blender (used by adapters that run inside it, e.g. postprocess-roblox). Auto-detected when empty.
    pub blender_path: Option<String>,
    /// Override for the data folder (queue database, job files). Takes effect after a restart.
    pub data_dir: Option<String>,
}

impl Default for GeneratorSettings {
    fn default() -> Self {
        Self {
            name: default_name(),
            port: meshbridge_protocol::DEFAULT_PORT,
            max_concurrent: 1,
            retention_hours: 24,
            cancel_grace_secs: 5,
            keep_awake: true,
            python_path: None,
            blender_path: None,
            data_dir: None,
        }
    }
}

fn default_name() -> String {
    sysinfo::System::host_name()
        .ok()
        .filter(|h| !h.trim().is_empty())
        .unwrap_or_else(|| "meshbridge generator".to_string())
}

impl GeneratorSettings {
    /// Loads settings; a missing or unreadable file gives the defaults.
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("settings file {} is invalid ({e}); using defaults", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// Writes settings atomically (temp file + rename).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(&tmp, path)
    }

    /// Checks values; the error text is shown in the settings form.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("Name can't be empty".into());
        }
        if self.port == 0 {
            return Err("Port must be between 1 and 65535".into());
        }
        if !(1..=16).contains(&self.max_concurrent) {
            return Err("Concurrent jobs must be between 1 and 16".into());
        }
        if self.retention_hours == 0 || self.retention_hours > 24 * 365 {
            return Err("Retention must be between 1 hour and 1 year".into());
        }
        if self.cancel_grace_secs > 300 {
            return Err("Cancel grace period must be at most 300 seconds".into());
        }
        Ok(())
    }
}

/// Folder layout inside the data directory. Names are short on purpose (Windows path limits).
#[derive(Debug, Clone)]
pub struct DataPaths {
    pub root: PathBuf,
    pub db: PathBuf,
    pub jobs: PathBuf,
    pub uploads: PathBuf,
}

impl DataPaths {
    pub fn new(root: PathBuf) -> Self {
        Self { db: root.join("queue.sqlite3"), jobs: root.join("jobs"), uploads: root.join("uploads"), root }
    }

    pub fn create_all(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.jobs)?;
        std::fs::create_dir_all(&self.uploads)
    }

    /// Adapter environments (`<short name>/`, see `adapters::short_name`).
    pub fn envs(&self) -> PathBuf {
        self.root.join("envs")
    }

    /// uv's package cache and the Pythons it downloads.
    pub fn uv(&self) -> PathBuf {
        self.root.join("uv")
    }

    pub fn job_dir(&self, job_id: &str) -> PathBuf {
        self.jobs.join(job_id)
    }

    /// Final output files of a job; served at `/jobs/{id}/files/{name}`.
    pub fn job_files(&self, job_id: &str) -> PathBuf {
        self.job_dir(job_id).join("files")
    }
}
