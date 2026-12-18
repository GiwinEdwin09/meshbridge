//! meshbridge dev app: a Tauri window around `meshbridge-dev-core`.
//!
//! The core does the work (connection, uploads, downloads, history); this file exposes it to the
//! UI as commands and forwards every `DevEvent` as a `dev-event`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use meshbridge_dev_core::{DevCore, DevOptions, DevSettings, DevSnapshot, SavedConnection, SubmitRequest};
use meshbridge_protocol::JobInfo;
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{Emitter, Manager, RunEvent, State};
use tokio::sync::broadcast::error::RecvError;

/// Largest file the UI may read for a preview.
const MAX_PREVIEW_BYTES: u64 = 256 * 1024 * 1024;
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];

struct AppState {
    core: Arc<DevCore>,
}

type CmdResult<T> = Result<T, String>;

#[tauri::command]
fn snapshot(state: State<'_, AppState>) -> DevSnapshot {
    state.core.snapshot()
}

#[tauri::command]
async fn pair(state: State<'_, AppState>, address: String, code: String) -> CmdResult<SavedConnection> {
    state.core.pair(&address, &code).await
}

// `async`: off the main thread, so a macOS keychain prompt doesn't freeze the window.
#[tauri::command(async)]
fn connect(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.core.connect(&id)
}

#[tauri::command]
fn disconnect(state: State<'_, AppState>) {
    state.core.disconnect()
}

#[tauri::command]
fn retry_now(state: State<'_, AppState>) {
    state.core.retry_now()
}

#[tauri::command(async)]
fn forget_connection(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.core.forget_connection(&id)
}

#[tauri::command]
async fn submit(state: State<'_, AppState>, request: SubmitRequest) -> CmdResult<JobInfo> {
    state.core.submit(request).await
}

#[tauri::command]
fn cancel_job(state: State<'_, AppState>, job_id: String) -> CmdResult<()> {
    state.core.cancel_job(&job_id)
}

#[tauri::command]
fn remove_job(state: State<'_, AppState>, job_id: String) -> CmdResult<()> {
    state.core.remove_job(&job_id)
}

#[tauri::command]
fn reorder_queue(state: State<'_, AppState>, job_ids: Vec<String>) -> CmdResult<()> {
    state.core.reorder_queue(job_ids)
}

#[tauri::command]
fn fetch_results(state: State<'_, AppState>, job_id: String) -> CmdResult<()> {
    state.core.fetch_results(&job_id)
}

#[tauri::command]
fn subscribe_stats(state: State<'_, AppState>, enabled: bool) -> CmdResult<()> {
    state.core.subscribe_stats(enabled)
}

#[tauri::command]
fn refresh(state: State<'_, AppState>) -> CmdResult<()> {
    state.core.refresh()
}

#[tauri::command]
fn forget_result(state: State<'_, AppState>, job_id: String) -> CmdResult<()> {
    state.core.forget_result(&job_id)
}

#[tauri::command]
fn update_settings(state: State<'_, AppState>, client_name: String, output_dir: Option<String>) -> CmdResult<DevSettings> {
    state.core.update_settings(client_name, output_dir)
}

/// Saves a pasted image (raw bytes in the request body, extension in `x-extension`).
#[tauri::command]
fn store_pasted(state: State<'_, AppState>, request: Request<'_>) -> CmdResult<String> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("Expected the image bytes".into());
    };
    if bytes.len() as u64 > MAX_PREVIEW_BYTES {
        return Err("The pasted image is too large".into());
    }
    let ext = request.headers().get("x-extension").and_then(|v| v.to_str().ok()).unwrap_or("png");
    state.core.store_pasted(bytes, ext).map(|p| p.display().to_string())
}

async fn read_limited(path: &Path) -> CmdResult<Response> {
    let meta = tokio::fs::metadata(path).await.map_err(|e| format!("Can't read {}: {e}", path.display()))?;
    if meta.len() > MAX_PREVIEW_BYTES {
        return Err(format!("{} is too large to preview", path.display()));
    }
    let bytes = tokio::fs::read(path).await.map_err(|e| format!("Can't read {}: {e}", path.display()))?;
    Ok(Response::new(bytes))
}

/// Bytes of a saved result file (models, materials, textures, input copies) for the viewer.
#[tauri::command]
async fn read_result_file(state: State<'_, AppState>, path: String) -> CmdResult<Response> {
    let path = state.core.result_file(Path::new(&path)).ok_or("That file isn't part of a saved result")?;
    read_limited(&path).await
}

/// Bytes of an image the user picked, for the composer's preview. Images only.
#[tauri::command]
async fn read_image(path: String) -> CmdResult<Response> {
    let path = PathBuf::from(path);
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    if !IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        return Err("Only images can be previewed".into());
    }
    read_limited(&path).await
}

/// Shows a saved result (file or folder) in Finder / Explorer / the file manager.
#[tauri::command]
fn reveal(state: State<'_, AppState>, path: String) -> CmdResult<()> {
    let path = PathBuf::from(path);
    let output_dir = state.core.output_dir();
    let allowed = state.core.result_file(&path).is_some() || path == output_dir || state.core.history().iter().any(|r| Path::new(&r.folder) == path);
    if !allowed {
        return Err("Only saved results can be shown".into());
    }
    if path == output_dir {
        std::fs::create_dir_all(&path).map_err(|e| format!("Can't create {}: {e}", path.display()))?;
    }
    if !path.exists() {
        return Err(format!("{} no longer exists", path.display()));
    }
    reveal_in_file_manager(&path)
}

/// Opens the file manager with `path` selected (a folder is opened). Argument array, no shell.
fn reveal_in_file_manager(path: &Path) -> CmdResult<()> {
    let is_dir = path.is_dir();
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        if !is_dir {
            c.arg("-R");
        }
        c.arg(path);
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("explorer");
        if is_dir {
            c.arg(path);
        } else {
            // Explorer parses `/select,"path"` itself, so this one argument is passed verbatim.
            c.raw_arg(format!("/select,\"{}\"", path.display()));
        }
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(if is_dir { path } else { path.parent().unwrap_or(path) });
        c
    };
    let mut child = cmd.spawn().map_err(|e| format!("Can't open the file manager: {e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = app.path().app_data_dir()?;
    let default_output_dir = app
        .path()
        .document_dir()
        .map(|d| d.join("meshbridge"))
        .unwrap_or_else(|_| data_dir.join("results"));
    let mut options = DevOptions::in_dir(data_dir);
    options.default_output_dir = default_output_dir;
    options.app_version = app.package_info().version.to_string();
    let core = DevCore::new(options);

    let mut events = core.subscribe();
    let handle = app.handle().clone();
    let started = core.clone();
    // Reconnecting reads the token, which may wait on a keychain prompt: keep it off the UI
    // thread and away from the event forwarder below.
    tauri::async_runtime::spawn_blocking(move || started.start());
    tauri::async_runtime::spawn(async move {
        loop {
            match events.recv().await {
                Ok(ev) => {
                    let _ = handle.emit("dev-event", &ev);
                }
                Err(RecvError::Lagged(_)) => {
                    let _ = handle.emit("dev-resync", ());
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
    app.manage(AppState { core });
    Ok(())
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(setup)
        .invoke_handler(tauri::generate_handler![
            snapshot,
            pair,
            connect,
            disconnect,
            retry_now,
            forget_connection,
            submit,
            cancel_job,
            remove_job,
            reorder_queue,
            fetch_results,
            subscribe_stats,
            refresh,
            forget_result,
            update_settings,
            store_pasted,
            read_result_file,
            read_image,
            reveal,
        ])
        .build(tauri::generate_context!())
        .expect("failed to start meshbridge");

    app.run(|_handle, _event: RunEvent| {});
}
