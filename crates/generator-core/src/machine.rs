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

#[derive(Serialize, Deserialize, TS, Debug, Clone, PartialEq)]
#[ts(export)]
pub struct BlenderInfo {
    pub path: String,
    /// e.g. `5.2.0`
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
    pub blender: Option<BlenderInfo>,
    /// Why there is no Blender, when there is none.
    pub blender_note: Option<String>,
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
    let (python, blender) = tokio::join!(detect_python(python_override), detect_blender(blender_override));
    let (python, python_note) = split(python);
    let (blender, blender_note) = split(blender);
    MachineInfo {
        os: os_name().to_string(),
        gpus,
        gpu_note,
        python,
        python_note,
        blender,
        blender_note,
        uv: detect_uv(bundled_uv).map(|p| p.display().to_string()),
    }
}

fn split<T>(found: Result<T, String>) -> (Option<T>, Option<String>) {
    match found {
        Ok(v) => (Some(v), None),
        Err(note) => (None, Some(note)),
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

/// Finds Blender and asks it for its version.
pub async fn detect_blender(override_path: Option<&str>) -> Result<BlenderInfo, String> {
    let path = match override_path.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) if Path::new(p).is_file() => PathBuf::from(p),
        Some(p) => return Err(format!("There is no Blender at {p}. Check its path in Settings.")),
        None => find_blender().ok_or("No Blender found. Install it from blender.org, or set its path in Settings.")?,
    };
    let mut cmd = tokio::process::Command::new(&path);
    cmd.arg("--version").stdin(std::process::Stdio::null()).kill_on_drop(true);
    hide_console(&mut cmd);
    // The first start after installing can be slow while a virus scanner looks at it.
    let out = match tokio::time::timeout(Duration::from_secs(30), cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(format!("Couldn't start {}: {e}", path.display())),
        Err(_) => return Err(format!("{} didn't answer in time. Press Rescan to try again.", path.display())),
    };
    let version = blender_version(&String::from_utf8_lossy(&out.stdout))
        .ok_or_else(|| format!("{} didn't say which version it is", path.display()))?;
    Ok(BlenderInfo { path: path.display().to_string(), version })
}

/// `Blender 5.2.0 LTS` → `5.2.0`
fn blender_version(output: &str) -> Option<String> {
    let line = output.lines().find_map(|l| l.trim().strip_prefix("Blender "))?;
    let version = line.split_whitespace().next()?;
    major_minor(version).map(|_| version.to_string())
}

/// `5.2` or `5.2.0` → `(5, 2)`
pub fn major_minor(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.split('.').map(|p| p.parse().ok());
    Some((parts.next()??, parts.next()??))
}

/// Blender on PATH, else in the usual install folders.
fn find_blender() -> Option<PathBuf> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_blender_versions() {
        assert_eq!(blender_version("Blender 5.2.0 LTS\r\n\tbuild date: 2026-07-14\r\n").as_deref(), Some("5.2.0"));
        assert_eq!(blender_version("a warning\nBlender 4.2.1\n").as_deref(), Some("4.2.1"));
        assert_eq!(blender_version("Blender quit"), None);
        assert_eq!(major_minor("4.2"), Some((4, 2)));
        assert_eq!(major_minor("10.0.1"), Some((10, 0)));
        assert_eq!(major_minor("5"), None);
        assert_eq!(major_minor("four.two"), None);
    }

    #[tokio::test]
    async fn a_wrong_blender_path_says_so() {
        let err = detect_blender(Some("/no/such/blender")).await.unwrap_err();
        assert!(err.contains("/no/such/blender"), "{err}");
    }
}
