//! Local persistence for the dev app: settings, results history, and tokens (OS keychain).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use meshbridge_protocol::JobRequest;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A generator this app has paired with. The token is NOT here: it lives in the keychain.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct SavedConnection {
    /// The generator's id (stable across restarts and IP changes).
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    #[ts(type = "number")]
    pub paired_at: i64,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[serde(default)]
#[ts(export)]
pub struct DevSettings {
    /// This app's id, sent with every message. Generated once.
    pub client_id: String,
    /// Shown on the generator.
    pub client_name: String,
    /// Where finished models are saved. Empty = the default folder.
    pub output_dir: Option<String>,
    pub connections: Vec<SavedConnection>,
    /// Connection to open on start-up.
    pub active: Option<String>,
}

impl Default for DevSettings {
    fn default() -> Self {
        Self { client_id: String::new(), client_name: String::new(), output_dir: None, connections: vec![], active: None }
    }
}

pub fn load_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            tracing::warn!("{} is invalid ({e}); starting fresh", path.display());
            T::default()
        }),
        Err(_) => T::default(),
    }
}

/// Writes JSON atomically (temp file + rename) so a crash never leaves half a file.
pub fn save_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, path)
}

/// One file saved on this machine.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct ResultFile {
    pub name: String,
    pub path: String,
    #[ts(type = "number")]
    pub size: u64,
    pub sha256: String,
}

/// A finished job whose files were downloaded and verified.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct ResultRecord {
    pub job_id: String,
    pub label: Option<String>,
    pub generator_id: String,
    pub generator_name: String,
    /// The request as the generator ran it (adapters and resolved parameter values), for "re-run".
    pub request: JobRequest,
    /// Folder holding the files.
    pub folder: String,
    pub files: Vec<ResultFile>,
    /// Copies of the input files (only for jobs this app submitted).
    pub inputs: Vec<String>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number | null")]
    pub finished_at: Option<i64>,
    #[ts(type = "number")]
    pub saved_at: i64,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct HistoryFile {
    records: Vec<ResultRecord>,
    /// Jobs the user removed from the history: never downloaded again automatically.
    forgotten: Vec<String>,
}

const MAX_FORGOTTEN: usize = 1000;

/// Local history of results, newest first. Kept when jobs are removed on the generator.
pub struct History {
    path: PathBuf,
    file: HistoryFile,
}

impl History {
    pub fn load(path: PathBuf) -> Self {
        let file = load_json(&path);
        Self { path, file }
    }

    pub fn records(&self) -> &[ResultRecord] {
        &self.file.records
    }

    pub fn get(&self, job_id: &str) -> Option<&ResultRecord> {
        self.file.records.iter().find(|r| r.job_id == job_id)
    }

    /// True if the job was saved, or saved and then forgotten.
    pub fn knows(&self, job_id: &str) -> bool {
        self.get(job_id).is_some() || self.file.forgotten.iter().any(|j| j == job_id)
    }

    pub fn add(&mut self, record: ResultRecord) -> std::io::Result<()> {
        self.file.records.retain(|r| r.job_id != record.job_id);
        self.file.forgotten.retain(|j| *j != record.job_id);
        self.file.records.insert(0, record);
        save_json(&self.path, &self.file)
    }

    /// Forgets a result (it won't be downloaded again automatically). Files on disk stay.
    pub fn remove(&mut self, job_id: &str) -> std::io::Result<bool> {
        let before = self.file.records.len();
        self.file.records.retain(|r| r.job_id != job_id);
        if !self.file.forgotten.iter().any(|j| j == job_id) {
            self.file.forgotten.push(job_id.to_string());
            let extra = self.file.forgotten.len().saturating_sub(MAX_FORGOTTEN);
            self.file.forgotten.drain(..extra);
        }
        save_json(&self.path, &self.file)?;
        Ok(self.file.records.len() != before)
    }
}

/// Local input files of jobs this app submitted, so their results can keep a copy.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Submission {
    pub job_id: String,
    pub inputs: Vec<PathBuf>,
}

pub struct Submissions {
    path: PathBuf,
    list: Vec<Submission>,
}

const MAX_SUBMISSIONS: usize = 200;

impl Submissions {
    pub fn load(path: PathBuf) -> Self {
        let list = load_json(&path);
        Self { path, list }
    }

    pub fn add(&mut self, s: Submission) {
        self.list.retain(|x| x.job_id != s.job_id);
        self.list.push(s);
        let extra = self.list.len().saturating_sub(MAX_SUBMISSIONS);
        self.list.drain(..extra);
        let _ = save_json(&self.path, &self.list);
    }

    pub fn inputs(&self, job_id: &str) -> Vec<PathBuf> {
        self.list.iter().find(|s| s.job_id == job_id).map(|s| s.inputs.clone()).unwrap_or_default()
    }

    pub fn remove(&mut self, job_id: &str) {
        let before = self.list.len();
        self.list.retain(|s| s.job_id != job_id);
        if self.list.len() != before {
            let _ = save_json(&self.path, &self.list);
        }
    }
}

/// Where pairing tokens are kept. The real app uses the OS keychain; tests use memory.
pub trait TokenStore: Send + Sync {
    fn get(&self, generator_id: &str) -> Result<Option<String>, String>;
    fn set(&self, generator_id: &str, token: &str) -> Result<(), String>;
    fn delete(&self, generator_id: &str) -> Result<(), String>;
}

/// macOS Keychain, Windows Credential Manager, or the Secret Service on Linux.
pub struct KeychainStore {
    service: String,
}

impl KeychainStore {
    pub fn new(service: impl Into<String>) -> Self {
        Self { service: service.into() }
    }

    fn entry(&self, generator_id: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(&self.service, &format!("generator:{generator_id}"))
            .map_err(|e| format!("The system keychain isn't available: {e}"))
    }
}

impl TokenStore for KeychainStore {
    fn get(&self, generator_id: &str) -> Result<Option<String>, String> {
        match self.entry(generator_id)?.get_password() {
            Ok(t) => Ok(Some(t)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("Couldn't read the token from the keychain: {e}")),
        }
    }

    fn set(&self, generator_id: &str, token: &str) -> Result<(), String> {
        self.entry(generator_id)?.set_password(token).map_err(|e| format!("Couldn't save the token in the keychain: {e}"))
    }

    fn delete(&self, generator_id: &str) -> Result<(), String> {
        match self.entry(generator_id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("Couldn't delete the token from the keychain: {e}")),
        }
    }
}

#[derive(Default)]
pub struct MemoryTokenStore(Mutex<HashMap<String, String>>);

impl TokenStore for MemoryTokenStore {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(id).cloned())
    }
    fn set(&self, id: &str, token: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(id.into(), token.into());
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(id);
        Ok(())
    }
}
