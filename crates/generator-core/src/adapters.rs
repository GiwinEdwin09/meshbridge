//! Adapter manifests (`adapter.toml`), validation, parameter checking and the registry.
//!
//! The generator knows nothing about specific models: every model is a folder with a manifest.

use std::collections::HashMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use meshbridge_protocol::{
    AdapterInfo, AdapterRequirements, AdapterSource, GpuRequirement, InputKind, ParamSpec, ParamType, StageKind,
};
use serde::de::{Deserializer, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::install::{env_state, split_args, AdapterSetup, EnvState};
use crate::machine::{major_minor, MachineInfo};

pub const MANIFEST_FILE: &str = "adapter.toml";

// ------------------------------------------------------------------ raw manifest

#[derive(Deserialize, Debug)]
struct RawManifest {
    id: Option<String>,
    name: Option<String>,
    version: Option<String>,
    kind: Option<String>,
    description: Option<String>,
    #[serde(default)]
    inputs: Vec<String>,
    #[serde(default)]
    outputs: Vec<String>,
    #[serde(default)]
    requirements: RawRequirements,
    #[serde(default)]
    setup: RawSetup,
    run: Option<RawRun>,
    #[serde(default)]
    params: OrderedParams,
}

#[derive(Deserialize, Debug, Default)]
struct RawRequirements {
    gpu: Option<String>,
    min_vram_gb: Option<f64>,
    #[serde(default)]
    os: Vec<String>,
}

#[derive(Deserialize, Debug, Default, Clone)]
pub struct RawSetup {
    /// Python version for the environment, e.g. `3.11`. uv downloads it.
    pub python: Option<String>,
    /// Git repository checked out at `commit`, for models that aren't pip-installable.
    pub repo: Option<String>,
    pub commit: Option<String>,
    /// Each line is a set of arguments for `uv pip install`.
    #[serde(default)]
    pub install: Vec<String>,
    /// A script in the adapter folder, run by the environment's Python last (e.g. to fetch weights).
    pub post_install: Option<String>,
    pub download_gb: Option<f64>,
    pub disk_gb: Option<f64>,
    /// Name of a licence the user has to accept before installing.
    pub license: Option<String>,
    pub license_url: Option<String>,
    pub license_note: Option<String>,
}

impl RawSetup {
    fn has_steps(&self) -> bool {
        !self.install.is_empty() || self.repo.is_some() || self.post_install.is_some()
    }
}

#[derive(Deserialize, Debug)]
struct RawRun {
    entry: String,
    #[serde(default)]
    args: Vec<String>,
    /// Runs the entry inside Blender, this version or newer, e.g. `4.2`.
    blender: Option<String>,
}

/// `[params]` in document order (TOML tables are unordered maps by default).
#[derive(Debug, Default)]
struct OrderedParams(Vec<(String, toml::Value)>);

impl<'de> Deserialize<'de> for OrderedParams {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = OrderedParams;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a table of parameters")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some((k, v)) = map.next_entry::<String, toml::Value>()? {
                    out.push((k, v));
                }
                Ok(OrderedParams(out))
            }
        }
        d.deserialize_map(V)
    }
}

// ------------------------------------------------------------------ validated adapter

/// How the worker process is started.
#[derive(Debug, Clone, PartialEq)]
pub enum Runtime {
    /// A `.py` entry run by the adapter's venv Python, or the host Python for stdlib-only adapters.
    Python,
    /// A `.py` entry run inside Blender, by Blender's own Python.
    Blender { min: (u32, u32) },
    /// Any other entry is executed directly.
    Executable,
}

/// A valid adapter on disk.
#[derive(Debug, Clone)]
pub struct Adapter {
    pub info: AdapterInfo,
    pub dir: PathBuf,
    pub entry: PathBuf,
    pub args: Vec<String>,
    pub runtime: Runtime,
    pub setup: RawSetup,
}

impl Adapter {
    /// Python adapters with setup steps run in their own uv-managed environment.
    pub fn needs_env(&self) -> bool {
        self.runtime == Runtime::Python && self.setup.has_steps()
    }

    /// Where this adapter's virtual environment lives (short names for Windows path limits).
    pub fn env_dir(&self, envs_root: &Path) -> PathBuf {
        envs_root.join(short_name(&self.info.id))
    }

    /// Model files it downloads while installing: next to the environments, so that they survive
    /// a reinstall.
    pub fn model_dir(&self, envs_root: &Path) -> PathBuf {
        envs_root.with_file_name("models").join(short_name(&self.info.id))
    }

    /// Where `[setup] repo` is checked out.
    pub fn repo_dir(&self, envs_root: &Path) -> PathBuf {
        self.env_dir(envs_root).join("repo")
    }
}

/// Short, stable folder name for an adapter id.
pub fn short_name(id: &str) -> String {
    let clean: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect();
    let hash = crate::util::sha256_hex(id.as_bytes());
    format!("{clean}-{}", &hash[..6])
}

/// One folder the registry looked at, valid or not. Shown on the generator's Adapters page.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct AdapterStatus {
    /// Folder of the adapter.
    pub dir: String,
    pub source: AdapterSource,
    /// Present when the manifest is valid.
    pub info: Option<AdapterInfo>,
    /// Manifest problems; the adapter is ignored while there are any.
    pub errors: Vec<String>,
    /// Non-fatal notes (e.g. shadowed by a user adapter with the same id).
    pub notes: Vec<String>,
    /// For adapters with their own environment: whether it is installed, and what installing takes.
    pub setup: Option<AdapterSetup>,
}

fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase() | b[0].is_ascii_digit()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'_')
}

fn toml_to_json(v: &toml::Value) -> Value {
    match v {
        toml::Value::String(s) => Value::String(s.clone()),
        toml::Value::Integer(i) => Value::from(*i),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f).map(Value::Number).unwrap_or(Value::Null),
        toml::Value::Boolean(b) => Value::Bool(*b),
        toml::Value::Datetime(d) => Value::String(d.to_string()),
        toml::Value::Array(a) => Value::Array(a.iter().map(toml_to_json).collect()),
        toml::Value::Table(t) => Value::Object(t.iter().map(|(k, v)| (k.clone(), toml_to_json(v))).collect()),
    }
}

fn check_setup(setup: &RawSetup, dir: &Path, errors: &mut Vec<String>) {
    if let Some(v) = &setup.python {
        if v.is_empty() || !v.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
            errors.push(format!("setup.python \"{v}\" must be a version like \"3.11\""));
        }
    }
    for line in &setup.install {
        if let Err(e) = split_args(line) {
            errors.push(format!("setup.install \"{line}\": {e}"));
        }
    }
    for (key, url) in [("repo", &setup.repo), ("license_url", &setup.license_url)] {
        if url.as_ref().is_some_and(|u| !u.starts_with("https://")) {
            errors.push(format!("setup.{key} must start with https://"));
        }
    }
    let full_sha = |c: &String| c.len() == 40 && c.bytes().all(|b| b.is_ascii_hexdigit());
    if setup.repo.is_some() && !setup.commit.as_ref().is_some_and(full_sha) {
        errors.push("setup.repo needs setup.commit, the full 40-character commit to use".into());
    }
    if let Some(script) = &setup.post_install {
        if !inside(Path::new(script)) || !script.ends_with(".py") || !dir.join(script).is_file() {
            errors.push(format!("setup.post_install \"{script}\" must be a .py file inside the adapter folder"));
        }
    }
}

/// True for a relative path that stays inside its folder.
fn inside(rel: &Path) -> bool {
    rel.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

fn parse_param(key: &str, raw: &toml::Value, errors: &mut Vec<String>) -> Option<ParamSpec> {
    let Some(t) = raw.as_table() else {
        errors.push(format!("params.{key}: must be a table like {{ type = \"int\", default = 1 }}"));
        return None;
    };
    let ty = match t.get("type").and_then(|v| v.as_str()) {
        Some("int") => ParamType::Int,
        Some("float") => ParamType::Float,
        Some("bool") => ParamType::Bool,
        Some("enum") => ParamType::Enum,
        Some("string") => ParamType::String,
        Some(other) => {
            errors.push(format!("params.{key}: unknown type \"{other}\" (use int, float, bool, enum or string)"));
            return None;
        }
        None => {
            errors.push(format!("params.{key}: missing type"));
            return None;
        }
    };
    let num = |name: &str| t.get(name).and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)));
    let spec = ParamSpec {
        key: key.to_string(),
        label: t.get("label").and_then(|v| v.as_str()).map(str::to_string).unwrap_or_else(|| key.replace('_', " ")),
        ty,
        default: t.get("default").map(toml_to_json).unwrap_or(Value::Null),
        min: num("min"),
        max: num("max"),
        step: num("step"),
        options: t.get("options").and_then(|v| v.as_array()).map(|a| a.iter().map(toml_to_json).collect()).unwrap_or_default(),
        help: t.get("help").and_then(|v| v.as_str()).map(str::to_string),
    };
    let before = errors.len();
    if spec.default.is_null() {
        errors.push(format!("params.{key}: missing default"));
    } else if let Err(e) = check_value(&spec, &spec.default) {
        errors.push(format!("params.{key}: default {e}"));
    }
    if let (Some(lo), Some(hi)) = (spec.min, spec.max) {
        if lo > hi {
            errors.push(format!("params.{key}: min is greater than max"));
        }
    }
    if ty == ParamType::Enum && spec.options.is_empty() {
        errors.push(format!("params.{key}: enum needs a non-empty options list"));
    }
    (errors.len() == before).then_some(spec)
}

/// Checks one value against its spec. Returns the value normalised (ints as integers).
pub fn check_value(spec: &ParamSpec, v: &Value) -> Result<Value, String> {
    let range = |x: f64| -> Result<(), String> {
        if spec.min.is_some_and(|lo| x < lo) || spec.max.is_some_and(|hi| x > hi) {
            return Err(format!(
                "{x} is out of range ({} to {})",
                spec.min.map(|v| v.to_string()).unwrap_or_else(|| "-∞".into()),
                spec.max.map(|v| v.to_string()).unwrap_or_else(|| "∞".into())
            ));
        }
        Ok(())
    };
    match spec.ty {
        ParamType::Int => {
            let i = v
                .as_i64()
                .or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9e15).map(|f| f as i64))
                .ok_or_else(|| format!("must be a whole number, got {v}"))?;
            range(i as f64)?;
            Ok(Value::from(i))
        }
        ParamType::Float => {
            let f = v.as_f64().ok_or_else(|| format!("must be a number, got {v}"))?;
            if !f.is_finite() {
                return Err("must be a finite number".into());
            }
            range(f)?;
            Ok(Value::from(f))
        }
        ParamType::Bool => v.as_bool().map(Value::Bool).ok_or_else(|| format!("must be true or false, got {v}")),
        ParamType::String => v.as_str().map(|s| Value::String(s.to_string())).ok_or_else(|| format!("must be text, got {v}")),
        ParamType::Enum => {
            let matches = |o: &Value| o == v || (o.is_number() && v.is_number() && o.as_f64() == v.as_f64());
            spec.options
                .iter()
                .find(|o| matches(o))
                .cloned()
                .ok_or_else(|| format!("must be one of {}, got {v}", Value::Array(spec.options.clone())))
        }
    }
}

/// Validates submitted parameter values and fills in defaults. Unknown keys are an error.
pub fn resolve_params(specs: &[ParamSpec], given: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    for key in given.keys() {
        if !specs.iter().any(|s| &s.key == key) {
            return Err(format!("unknown parameter \"{key}\""));
        }
    }
    let mut out = Map::new();
    for spec in specs {
        let value = match given.get(&spec.key) {
            Some(v) if !v.is_null() => check_value(spec, v).map_err(|e| format!("parameter \"{}\" {e}", spec.key))?,
            _ => spec.default.clone(),
        };
        out.insert(spec.key.clone(), value);
    }
    Ok(out)
}

/// Parses and validates one adapter folder.
pub fn load_adapter(dir: &Path, source: AdapterSource) -> Result<Adapter, Vec<String>> {
    let manifest_path = dir.join(MANIFEST_FILE);
    let text = std::fs::read_to_string(&manifest_path).map_err(|e| vec![format!("can't read {MANIFEST_FILE}: {e}")])?;
    let raw: RawManifest = toml::from_str(&text).map_err(|e| vec![format!("{MANIFEST_FILE} is not valid TOML: {e}")])?;
    let mut errors = Vec::new();

    let id = raw.id.clone().unwrap_or_default();
    if id.is_empty() {
        errors.push("missing id".to_string());
    } else if !valid_id(&id) {
        errors.push(format!("id \"{id}\" must be lower-case letters, digits, '-' or '_' (max 64)"));
    }
    let name = raw.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| id.clone());
    let version = raw.version.clone().unwrap_or_else(|| "0.0.0".into());
    let kind = match raw.kind.as_deref() {
        Some(k) => StageKind::parse(k).or_else(|| {
            errors.push(format!("kind \"{k}\" must be generate, refine, texture or postprocess"));
            None
        }),
        None => {
            errors.push("missing kind".into());
            None
        }
    };
    let mut inputs = Vec::new();
    for i in &raw.inputs {
        match InputKind::parse(i) {
            Some(k) => inputs.push(k),
            None => errors.push(format!("input \"{i}\" must be image, multiview, text or mesh")),
        }
    }
    if inputs.is_empty() {
        errors.push("inputs must list at least one of image, multiview, text, mesh".into());
    }
    if raw.outputs.is_empty() {
        errors.push("outputs must list at least one file format, e.g. [\"glb\"]".into());
    }
    let gpu = match raw.requirements.gpu.as_deref().unwrap_or("any") {
        "cuda" => GpuRequirement::Cuda,
        "any" => GpuRequirement::Any,
        "none" => GpuRequirement::None,
        other => {
            errors.push(format!("requirements.gpu \"{other}\" must be cuda, any or none"));
            GpuRequirement::Any
        }
    };
    for os in &raw.requirements.os {
        if !["windows", "linux", "macos"].contains(&os.as_str()) {
            errors.push(format!("requirements.os \"{os}\" must be windows, linux or macos"));
        }
    }
    let (entry, args, runtime) = match &raw.run {
        None => {
            errors.push("missing [run] entry".into());
            (PathBuf::new(), vec![], Runtime::Executable)
        }
        Some(run) => {
            let rel = Path::new(&run.entry);
            if !inside(rel) {
                errors.push("run.entry must be a path inside the adapter folder".into());
            }
            let entry = dir.join(rel);
            if !entry.is_file() {
                errors.push(format!("run.entry \"{}\" does not exist", run.entry));
            }
            let is_python = run.entry.to_ascii_lowercase().ends_with(".py");
            let runtime = match &run.blender {
                Some(v) => {
                    let min = major_minor(v).unwrap_or_else(|| {
                        errors.push(format!("run.blender \"{v}\" must be a version like \"4.2\""));
                        (0, 0)
                    });
                    if !is_python {
                        errors.push("run.blender needs a .py entry".into());
                    }
                    if raw.setup.has_steps() {
                        errors.push("run.blender can't be used with [setup]: the entry runs with Blender's own Python".into());
                    }
                    Runtime::Blender { min }
                }
                None if is_python => Runtime::Python,
                None => Runtime::Executable,
            };
            (entry, run.args.clone(), runtime)
        }
    };
    check_setup(&raw.setup, dir, &mut errors);
    let mut params = Vec::new();
    for (key, value) in &raw.params.0 {
        if let Some(p) = parse_param(key, value, &mut errors) {
            params.push(p);
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(Adapter {
        info: AdapterInfo {
            id,
            name,
            version,
            kind: kind.expect("checked"),
            description: raw.description.clone(),
            inputs,
            outputs: raw.outputs.clone(),
            requirements: AdapterRequirements { gpu, min_vram_gb: raw.requirements.min_vram_gb, os: raw.requirements.os.clone() },
            params,
            available: true,
            unavailable_reason: None,
            source,
        },
        dir: dir.to_path_buf(),
        entry,
        args,
        runtime,
        setup: raw.setup.clone(),
    })
}

/// Why `adapter` can't run here, if it can't.
pub fn unavailable_reason(adapter: &Adapter, machine: &MachineInfo, envs_root: &Path) -> Option<String> {
    if let Some(reason) = machine_reason(adapter, machine) {
        return Some(reason);
    }
    if !adapter.needs_env() {
        return None;
    }
    match env_state(adapter, envs_root) {
        EnvState::Ready => None,
        EnvState::Missing => Some("Not installed yet. Press Install on the generator's Adapters page.".into()),
        EnvState::Unfinished => Some("Its last install didn't finish. Press Install on the generator's Adapters page.".into()),
        EnvState::Outdated => Some("It changed since it was installed. Press Reinstall on the generator's Adapters page.".into()),
    }
}

/// What this machine lacks to run `adapter`, installed or not.
pub fn machine_reason(adapter: &Adapter, machine: &MachineInfo) -> Option<String> {
    let req = &adapter.info.requirements;
    if !req.os.is_empty() && !req.os.iter().any(|o| o == &machine.os) {
        return Some(format!("Needs {} (this machine runs {})", req.os.join(" or "), machine.os));
    }
    if req.gpu == GpuRequirement::Cuda && !machine.has_cuda() {
        return Some(format!(
            "Needs an NVIDIA GPU with CUDA{}",
            machine.gpu_note.as_ref().map(|n| format!(" ({n})")).unwrap_or_default()
        ));
    }
    if let Some(min) = req.min_vram_gb {
        if req.gpu != GpuRequirement::None && machine.has_cuda() && machine.max_vram_gb() + 0.25 < min {
            return Some(format!("Needs {min} GB of VRAM; the largest GPU here has {:.1} GB", machine.max_vram_gb()));
        }
    }
    if adapter.runtime == Runtime::Python && !adapter.needs_env() && machine.python.is_none() {
        return Some(machine.python_note.clone().unwrap_or_else(|| "No Python 3.9+ found".into()));
    }
    if let Runtime::Blender { min } = adapter.runtime {
        let Some(blender) = &machine.blender else {
            let note = machine.blender_note.as_deref().unwrap_or("No Blender found.");
            return Some(format!("Needs Blender {}.{} or newer. {note}", min.0, min.1));
        };
        if major_minor(&blender.version).is_none_or(|v| v < min) {
            return Some(format!("Needs Blender {}.{} or newer; this machine has {}", min.0, min.1, blender.version));
        }
    }
    None
}

/// All adapters found in the adapter folders.
#[derive(Debug, Default, Clone)]
pub struct Registry {
    adapters: Vec<Adapter>,
    statuses: Vec<AdapterStatus>,
}

impl Registry {
    /// Scans folders in order; a later folder's adapter replaces an earlier one with the same id
    /// (so a user adapter can override a bundled one).
    pub fn scan(dirs: &[(PathBuf, AdapterSource)], machine: &MachineInfo, envs_root: &Path) -> Self {
        let mut by_id: HashMap<String, usize> = HashMap::new();
        let mut adapters: Vec<Adapter> = Vec::new();
        let mut statuses: Vec<AdapterStatus> = Vec::new();
        for (root, source) in dirs {
            let Ok(entries) = std::fs::read_dir(root) else { continue };
            let mut folders: Vec<PathBuf> =
                entries.flatten().map(|e| e.path()).filter(|p| p.join(MANIFEST_FILE).is_file()).collect();
            folders.sort();
            for dir in folders {
                match load_adapter(&dir, *source) {
                    Ok(mut adapter) => {
                        let reason = unavailable_reason(&adapter, machine, envs_root);
                        adapter.info.available = reason.is_none();
                        adapter.info.unavailable_reason = reason;
                        let status = AdapterStatus {
                            dir: dir.display().to_string(),
                            source: *source,
                            info: Some(adapter.info.clone()),
                            errors: vec![],
                            notes: vec![],
                            setup: adapter.needs_env().then(|| AdapterSetup::new(&adapter, machine, envs_root)),
                        };
                        if let Some(&old) = by_id.get(&adapter.info.id) {
                            if let Some(s) = statuses.iter_mut().find(|s| s.dir == adapters[old].dir.display().to_string()) {
                                s.notes.push(format!("Replaced by the adapter with the same id in {}", dir.display()));
                                s.setup = None; // the environment belongs to the adapter in use
                            }
                            adapters[old] = adapter;
                        } else {
                            by_id.insert(adapter.info.id.clone(), adapters.len());
                            adapters.push(adapter);
                        }
                        statuses.push(status);
                    }
                    Err(errors) => statuses.push(AdapterStatus {
                        dir: dir.display().to_string(),
                        source: *source,
                        info: None,
                        errors,
                        notes: vec![],
                        setup: None,
                    }),
                }
            }
        }
        adapters.sort_by(|a, b| (a.info.kind, &a.info.name).cmp(&(b.info.kind, &b.info.name)));
        Self { adapters, statuses }
    }

    pub fn get(&self, id: &str) -> Option<&Adapter> {
        self.adapters.iter().find(|a| a.info.id == id)
    }

    /// What dev apps see: valid adapters, including ones that can't run here (greyed out).
    pub fn infos(&self) -> Vec<AdapterInfo> {
        self.adapters.iter().map(|a| a.info.clone()).collect()
    }

    pub fn statuses(&self) -> Vec<AdapterStatus> {
        self.statuses.clone()
    }

    /// Greys out an adapter for a reason that isn't on disk, e.g. an install in progress.
    pub fn block(&mut self, id: &str, reason: &str) {
        let infos = self.adapters.iter_mut().map(|a| &mut a.info).chain(self.statuses.iter_mut().filter_map(|s| s.info.as_mut()));
        for info in infos.filter(|i| i.id == id) {
            info.available = false;
            info.unavailable_reason = Some(reason.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn machine(python: bool, gpus: bool) -> MachineInfo {
        MachineInfo {
            os: crate::machine::os_name().into(),
            gpus: if gpus { vec![crate::machine::GpuInfo { name: "RTX".into(), vram_total: 8 << 30 }] } else { vec![] },
            gpu_note: (!gpus).then(|| "no NVIDIA driver".into()),
            python: python.then(|| crate::machine::PythonInfo { path: "python3".into(), version: "3.11.0".into() }),
            python_note: (!python).then(|| "No Python 3.9+ found".into()),
            blender: None,
            blender_note: Some("No Blender found.".into()),
            uv: None,
        }
    }

    fn write_adapter(root: &Path, name: &str, manifest: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MANIFEST_FILE), manifest).unwrap();
        std::fs::write(dir.join("run_adapter.py"), "print('hi')").unwrap();
        dir
    }

    fn temp_root() -> PathBuf {
        let d = std::env::temp_dir().join(format!("mb-adapters-{}", crate::util::new_id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const GOOD: &str = r#"
id = "demo"
name = "Demo"
version = "1.0.0"
kind = "generate"
inputs = ["image"]
outputs = ["glb"]
[requirements]
gpu = "cuda"
min_vram_gb = 6
os = ["windows", "linux", "macos"]
[setup]
python = "3.10"
install = ["-r requirements.txt"]
[run]
entry = "run_adapter.py"
[params]
steps      = { type = "int",  default = 30, min = 5, max = 50, label = "Steps" }
texture    = { type = "bool", default = false, label = "Generate texture" }
octree_res = { type = "enum", options = [256, 384], default = 256 }
alpha      = { type = "float", default = 0.5, min = 0, max = 1 }
"#;

    #[test]
    fn parses_the_spec_example_in_order() {
        let root = temp_root();
        let dir = write_adapter(&root, "demo", GOOD);
        let a = load_adapter(&dir, AdapterSource::User).unwrap();
        let keys: Vec<_> = a.info.params.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["steps", "texture", "octree_res", "alpha"]);
        assert_eq!(a.info.params[2].label, "octree res");
        assert_eq!(a.info.params[2].options, vec![json!(256), json!(384)]);
        assert_eq!(a.runtime, Runtime::Python);
        assert!(a.needs_env());

        // No GPU: greyed out with a reason, not hidden.
        let reason = unavailable_reason(&a, &machine(true, false), &root).unwrap();
        assert!(reason.contains("NVIDIA"), "{reason}");
        // GPU but env missing.
        let reason = unavailable_reason(&a, &machine(true, true), &root).unwrap();
        assert!(reason.contains("Not installed yet"), "{reason}");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn setup_mistakes_are_reported() {
        let root = temp_root();
        let bad = GOOD.replace(
            "install = [\"-r requirements.txt\"]",
            r#"
install = ['torch "unclosed']
repo = "git@example.com:x/y.git"
commit = "main"
post_install = "../fetch.py"
license_url = "http://example.com"
"#,
        );
        let dir = write_adapter(&root, "demo", &bad.replace("python = \"3.10\"", "python = \"latest\""));
        let all = load_adapter(&dir, AdapterSource::User).unwrap_err().join("\n");
        for needle in ["setup.python", "unclosed", "setup.repo must start", "setup.license_url", "40-character commit", "setup.post_install"] {
            assert!(all.contains(needle), "missing {needle:?} in:\n{all}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    const IN_BLENDER: &str = r#"
id = "shrink"
kind = "postprocess"
inputs = ["mesh"]
outputs = ["glb"]
[run]
entry = "run_adapter.py"
blender = "4.2"
"#;

    #[test]
    fn blender_adapters_need_a_recent_blender() {
        let root = temp_root();
        let dir = write_adapter(&root, "shrink", IN_BLENDER);
        let a = load_adapter(&dir, AdapterSource::User).unwrap();
        assert_eq!(a.runtime, Runtime::Blender { min: (4, 2) });
        // Blender brings its own Python, so this machine doesn't need one.
        let mut m = machine(false, false);
        let reason = unavailable_reason(&a, &m, &root).unwrap();
        assert!(reason.contains("Blender 4.2 or newer") && reason.contains("No Blender found"), "{reason}");

        for (version, ok) in [("3.6.9", false), ("4.1.0", false), ("4.2.0", true), ("5.0.1", true), ("10.0.0", true)] {
            m.blender = Some(crate::machine::BlenderInfo { path: "blender".into(), version: version.into() });
            let reason = unavailable_reason(&a, &m, &root);
            assert_eq!(reason.is_none(), ok, "{version}: {reason:?}");
            assert!(reason.is_none_or(|r| r.contains(version)), "{version}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn blender_mistakes_are_reported() {
        let root = temp_root();
        let bad = IN_BLENDER.replace("\"4.2\"", "\"newest\"") + "[setup]\ninstall = [\"numpy\"]\n";
        let dir = write_adapter(&root, "shrink", &bad.replace("run_adapter.py", "run_adapter.sh"));
        let all = load_adapter(&dir, AdapterSource::User).unwrap_err().join("\n");
        for needle in ["run.blender \"newest\"", "needs a .py entry", "can't be used with [setup]"] {
            assert!(all.contains(needle), "missing {needle:?} in:\n{all}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn reports_clear_errors() {
        let root = temp_root();
        let dir = write_adapter(
            &root,
            "bad",
            r#"
id = "Bad Id"
kind = "sculpt"
inputs = ["photo"]
[run]
entry = "../escape.py"
[params]
a = { type = "int", default = 100, min = 0, max = 10 }
b = { type = "enum", options = [], default = 1 }
c = { type = "colour", default = 1 }
"#,
        );
        let errors = load_adapter(&dir, AdapterSource::User).unwrap_err();
        let all = errors.join("\n");
        for needle in ["id \"Bad Id\"", "kind \"sculpt\"", "input \"photo\"", "outputs", "inside the adapter folder", "params.a: default", "params.b", "params.c: unknown type"] {
            assert!(all.contains(needle), "missing {needle:?} in:\n{all}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn param_resolution() {
        let root = temp_root();
        let dir = write_adapter(&root, "demo", GOOD);
        let a = load_adapter(&dir, AdapterSource::User).unwrap();
        let p = &a.info.params;
        let filled = resolve_params(p, &serde_json::from_value(json!({"steps": 10.0})).unwrap()).unwrap();
        assert_eq!(filled["steps"], json!(10));
        assert_eq!(filled["texture"], json!(false));
        assert_eq!(filled["octree_res"], json!(256));
        assert!(resolve_params(p, &serde_json::from_value(json!({"steps": 51})).unwrap()).unwrap_err().contains("out of range"));
        assert!(resolve_params(p, &serde_json::from_value(json!({"octree_res": 300})).unwrap()).unwrap_err().contains("one of"));
        assert!(resolve_params(p, &serde_json::from_value(json!({"nope": 1})).unwrap()).unwrap_err().contains("unknown"));
        assert!(resolve_params(p, &serde_json::from_value(json!({"texture": "yes"})).unwrap()).is_err());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn registry_scans_bundled_adapters() {
        let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let root = temp_root();
        let reg = Registry::scan(&[(bundled, AdapterSource::Bundled)], &machine(true, false), &root);
        let mock = reg.get("mock").expect("mock adapter is valid");
        assert!(mock.info.available, "{:?}", mock.info.unavailable_reason);
        assert_eq!(mock.info.kind, StageKind::Generate);
        let pp = reg.get("postprocess-generic").expect("postprocess-generic is valid");
        assert_eq!(pp.info.kind, StageKind::Postprocess);
        let roblox = reg.get("postprocess-roblox").expect("postprocess-roblox is valid");
        assert_eq!(roblox.runtime, Runtime::Blender { min: (4, 2) });
        assert!(!roblox.info.available, "greyed out without Blender");
        assert!(reg.statuses().iter().all(|s| s.errors.is_empty()), "{:?}", reg.statuses());

        // Without Python, stdlib adapters are greyed out with the reason.
        let reg = Registry::scan(
            &[(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters"), AdapterSource::Bundled)],
            &machine(false, false),
            &root,
        );
        assert!(!reg.get("mock").unwrap().info.available);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn short_names_are_short_and_stable() {
        let a = short_name("hunyuan3d-2mini");
        assert_eq!(a, short_name("hunyuan3d-2mini"));
        assert!(a.len() <= 19, "{a}");
        assert_ne!(short_name("a-b"), short_name("ab"));
    }
}
