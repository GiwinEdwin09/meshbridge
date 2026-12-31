//! What this machine can do: OS, NVIDIA GPUs, Python, Blender.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct GpuInfo {
    pub name: String,
    #[ts(type = "number")]
    pub vram_total: u64,
}

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct PythonInfo {
    /// Absolute path of the interpreter (`sys.executable`).
    pub path: String,
    pub version: String,
}

/// A summary of this machine, shown in the generator UI and used to check adapter requirements.
#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct MachineInfo {
    /// `windows`, `macos` or `linux`.
    pub os: String,
    pub gpus: Vec<GpuInfo>,
    /// Why there are no GPU details, when there are none.
    pub gpu_note: Option<String>,
    pub python: Option<PythonInfo>,
    pub python_note: Option<String>,
    pub blender: Option<String>,
    /// The uv program that installs adapter environments.
    pub uv: Option<String>,
}

impl MachineInfo {
    pub fn has_cuda(&self) -> bool {
        !self.gpus.is_empty()
    }

    pub fn max_vram_gb(&self) -> f64 {
        self.gpus.iter().map(|g| g.vram_total as f64 / (1u64 << 30) as f64).fold(0.0, f64::max)
    }
}

pub fn os_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        _ => "linux",
    }
}

/// Probes the machine. Never fails: missing pieces are reported in the notes.
pub async fn detect(python_override: Option<&str>, blender_override: Option<&str>, bundled_uv: Option<&Path>) -> MachineInfo {
    let (gpus, gpu_note) = tokio::task::spawn_blocking(crate::stats::probe_gpus)
        .await
        .unwrap_or_else(|_| (vec![], Some("GPU detection crashed".into())));
    let (python, python_note) = match detect_python(python_override).await {
        Ok(p) => (Some(p), None),
        Err(e) => (None, Some(e)),
    };
    MachineInfo {
        os: os_name().to_string(),
        gpus,
        gpu_note,
        python,
        python_note,
        blender: detect_blender(blender_override).map(|p| p.display().to_string()),
        uv: detect_uv(bundled_uv).map(|p| p.display().to_string()),
    }
}

/// The uv shipped with the app, else one on PATH.
fn detect_uv(bundled: Option<&Path>) -> Option<PathBuf> {
    let exe = format!("uv{}", std::env::consts::EXE_SUFFIX);
    bundled.filter(|p| p.is_file()).map(Path::to_path_buf).or_else(|| find_on_path(&exe))
}

/// Where Tauri puts the bundled uv (`externalBin` in tauri.conf.json): next to the app's own program.
/// It isn't called plain `uv` so the Linux package can't clash with a system-wide uv.
pub fn sidecar_uv() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join(format!("meshbridge-uv{}", std::env::consts::EXE_SUFFIX)))
}

const PROBE: &str = "import sys; print('%d.%d.%d' % sys.version_info[:3]); print(sys.executable)";

/// Finds a Python 3.9+ to run stdlib-only adapters (mock, generic post-process).
pub async fn detect_python(override_path: Option<&str>) -> Result<PythonInfo, String> {
    let mut candidates: Vec<(String, Vec<String>)> = Vec::new();
    if let Some(p) = override_path.filter(|p| !p.trim().is_empty()) {
        candidates.push((p.trim().to_string(), vec![]));
    } else if cfg!(windows) {
        candidates.push(("py".into(), vec!["-3".into()]));
        candidates.push(("python".into(), vec![]));
        candidates.push(("python3".into(), vec![]));
    } else {
        candidates.push(("python3".into(), vec![]));
        candidates.push(("python".into(), vec![]));
        // Apps started from Finder get a minimal PATH without Homebrew.
        if cfg!(target_os = "macos") {
            candidates.push(("/opt/homebrew/bin/python3".into(), vec![]));
            candidates.push(("/usr/local/bin/python3".into(), vec![]));
        }
    }
    let mut problems = Vec::new();
    for (program, pre_args) in candidates {
        let mut cmd = tokio::process::Command::new(&program);
        cmd.args(&pre_args).arg("-c").arg(PROBE).env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
        cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);
        hide_console(&mut cmd);
        match tokio::time::timeout(Duration::from_secs(15), cmd.output()).await {
            Ok(Ok(out)) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout);
                let mut lines = text.lines().map(str::trim);
                let version = lines.next().unwrap_or_default().to_string();
                let exe = lines.next().unwrap_or_default().to_string();
                let parts: Vec<u32> = version.split('.').filter_map(|p| p.parse().ok()).collect();
                if parts.len() >= 2 && (parts[0], parts[1]) >= (3, 9) && !exe.is_empty() {
                    return Ok(PythonInfo { path: exe, version });
                }
                problems.push(format!("{program}: Python {version} is too old (need 3.9+)"));
            }
            Ok(Ok(out)) => problems.push(format!("{program}: exited with {}", out.status)),
            Ok(Err(e)) => problems.push(format!("{program}: {e}")),
            Err(_) => problems.push(format!("{program}: timed out")),
        }
    }
    Err(format!("No Python 3.9+ found ({}). Install Python or set its path in Settings.", problems.join("; ")))
}

/// Blender: settings override, then PATH, then the usual install folders.
pub fn detect_blender(override_path: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = override_path.filter(|p| !p.trim().is_empty()) {
        let p = PathBuf::from(p.trim());
        return p.is_file().then_some(p);
    }
    let exe = if cfg!(windows) { "blender.exe" } else { "blender" };
    if let Some(found) = find_on_path(exe) {
        return Some(found);
    }
    if cfg!(target_os = "macos") {
        let p = PathBuf::from("/Applications/Blender.app/Contents/MacOS/Blender");
        if p.is_file() {
            return Some(p);
        }
    }
    if cfg!(windows) {
        let roots = [std::env::var_os("ProgramFiles"), Some("C:\\Program Files".into())];
        for root in roots.into_iter().flatten() {
            let base = PathBuf::from(root).join("Blender Foundation");
            let Ok(entries) = std::fs::read_dir(&base) else { continue };
            // Newest version first: "Blender 4.2" sorts after "Blender 3.6".
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            dirs.sort();
            for dir in dirs.into_iter().rev() {
                let candidate = dir.join("blender.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub fn find_on_path(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(exe)).find(|p| p.is_file())
}

/// On Windows, keep child console programs from flashing a window. No-op elsewhere.
pub fn hide_console(cmd: &mut tokio::process::Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// The Python inside a virtual environment: `Scripts\python.exe` on Windows, `bin/python` elsewhere.
pub fn venv_python(venv: &Path) -> PathBuf {
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
}
