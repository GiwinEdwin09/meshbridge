//! meshbridge generator app: a Tauri window around `meshbridge-generator-core`.
//!
//! The core does the work (server, queue, workers, stats); this file wires it to the UI:
//! commands for the buttons, and every `GeneratorEvent` forwarded as a `generator-event`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use meshbridge_generator_core::{Generator, GeneratorOptions, GeneratorSettings, GeneratorSnapshot, PairingInfo};
use tauri::path::BaseDirectory;
use tauri::{Emitter, Manager, RunEvent, State};
use tokio::sync::broadcast::error::RecvError;

struct AppState {
    generator: Arc<Generator>,
}

type CmdResult<T> = Result<T, String>;

fn api_err((_, msg): (meshbridge_protocol::ErrorCode, String)) -> String {
    msg
}

#[tauri::command]
fn snapshot(state: State<'_, AppState>) -> GeneratorSnapshot {
    state.generator.snapshot()
}

#[tauri::command]
async fn update_settings(state: State<'_, AppState>, settings: GeneratorSettings) -> CmdResult<GeneratorSettings> {
    state.generator.update_settings(settings).await
}

#[tauri::command]
async fn restart_server(state: State<'_, AppState>) -> CmdResult<()> {
    state.generator.restart_server().await;
    Ok(())
}

#[tauri::command]
fn new_pairing_code(state: State<'_, AppState>) -> PairingInfo {
    state.generator.engine().regenerate_pairing_code()
}

#[tauri::command]
fn revoke_all(state: State<'_, AppState>) -> usize {
    state.generator.engine().revoke_all_tokens()
}

#[tauri::command]
fn cancel_job(state: State<'_, AppState>, job_id: String) -> CmdResult<()> {
    state.generator.engine().cancel(&job_id).map_err(api_err)
}

#[tauri::command]
async fn remove_job(state: State<'_, AppState>, job_id: String) -> CmdResult<()> {
    state.generator.engine().remove(&job_id).await.map_err(api_err)
}

#[tauri::command]
fn reorder_queue(state: State<'_, AppState>, job_ids: Vec<String>) -> CmdResult<()> {
    state.generator.engine().reorder(&job_ids).map_err(api_err)
}

#[tauri::command]
async fn rescan_adapters(state: State<'_, AppState>) -> CmdResult<()> {
    state.generator.engine().rescan_adapters().await;
    Ok(())
}

#[tauri::command]
async fn install_adapter(state: State<'_, AppState>, adapter_id: String, accept_license: bool) -> CmdResult<()> {
    state.generator.engine().install_adapter(&adapter_id, accept_license).await
}

#[tauri::command]
fn cancel_install(state: State<'_, AppState>, adapter_id: String) -> CmdResult<()> {
    state.generator.engine().cancel_install(&adapter_id)
}

#[tauri::command]
async fn uninstall_adapter(state: State<'_, AppState>, adapter_id: String) -> CmdResult<()> {
    state.generator.engine().uninstall_adapter(&adapter_id).await
}

/// Opens an adapter's licence in the browser. The address comes from its manifest, which only
/// allows https.
#[tauri::command]
fn open_license(state: State<'_, AppState>, adapter_id: String) -> CmdResult<()> {
    let statuses = state.generator.engine().adapter_statuses();
    let status = statuses.into_iter().find(|s| s.setup.is_some() && s.info.as_ref().is_some_and(|i| i.id == adapter_id));
    let url = status.and_then(|s| s.setup).and_then(|s| s.license_url).ok_or("This adapter has no licence link")?;
    open_externally(OsStr::new(&url))
}

/// Opens one of the generator's own folders in the file manager.
#[tauri::command]
fn open_folder(state: State<'_, AppState>, which: String, job_id: Option<String>) -> CmdResult<()> {
    let snap = state.generator.snapshot();
    let path = match which.as_str() {
        "data" => PathBuf::from(snap.data_dir),
        "user_adapters" => state.generator.user_adapters_dir().to_path_buf(),
        "bundled_adapters" => PathBuf::from(snap.adapter_folders.bundled.ok_or("No bundled adapters folder")?),
        "job" => {
            let id = job_id.ok_or("Missing job id")?;
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
                return Err("Invalid job id".into());
            }
            state.generator.engine().job_dir(&id)
        }
        _ => return Err(format!("Unknown folder {which}")),
    };
    if !path.exists() {
        return Err(format!("{} doesn't exist", path.display()));
    }
    open_externally(path.as_os_str())
}

/// Opens a folder in Finder / Explorer / the desktop's file manager, or a web address in the
/// browser. Argument array, no shell.
fn open_externally(target: &OsStr) -> CmdResult<()> {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(all(unix, not(target_os = "macos")))]
    let program = "xdg-open";
    let mut child = std::process::Command::new(program)
        .arg(target)
        .spawn()
        .map_err(|e| format!("Can't open {}: {e}", target.display()))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Adapters shipped inside the app bundle; in a dev build, the repo's adapters folder.
fn bundled_adapters(app: &tauri::App) -> Option<PathBuf> {
    if let Ok(p) = app.path().resolve("adapters", BaseDirectory::Resource) {
        if p.join("mock").join("adapter.toml").is_file() {
            return Some(p);
        }
    }
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("..").join("adapters");
    (cfg!(debug_assertions) && repo.is_dir()).then_some(repo)
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let config_dir = app.path().app_config_dir()?;
    let default_data = app.path().app_data_dir()?;
    let settings_path = config_dir.join("settings.json");
    let settings = GeneratorSettings::load(&settings_path);
    let custom_data = settings.data_dir.as_deref().map(str::trim).filter(|d| !d.is_empty()).map(PathBuf::from);

    let options = |data_dir: PathBuf| GeneratorOptions {
        data_dir,
        settings_path: settings_path.clone(),
        bundled_adapters: bundled_adapters(app),
        user_adapters: default_data.join("adapters"),
        bundled_uv: meshbridge_generator_core::machine::sidecar_uv(),
        bind_host: None,
        port_override: None,
        settings: None,
        stats_interval: Some(Duration::from_secs(1)),
        app_version: app.package_info().version.to_string(),
    };
    let generator = match tauri::async_runtime::block_on(Generator::start(options(custom_data.clone().unwrap_or(default_data.clone())))) {
        Ok(g) => g,
        Err(e) if custom_data.is_some() => {
            tracing::error!("can't use the data folder from settings ({e}); falling back to the default");
            tauri::async_runtime::block_on(Generator::start(options(default_data.clone())))?
        }
        Err(e) => return Err(e.into()),
    };

    // Forward everything to the UI. If the UI falls behind, it reloads the snapshot.
    let mut events = generator.engine().subscribe();
    let handle = app.handle().clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match events.recv().await {
                Ok(ev) => {
                    let _ = handle.emit("generator-event", &ev);
                }
                Err(RecvError::Lagged(_)) => {
                    let _ = handle.emit("generator-resync", ());
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
    app.manage(AppState { generator });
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
            update_settings,
            restart_server,
            new_pairing_code,
            revoke_all,
            cancel_job,
            remove_job,
            reorder_queue,
            rescan_adapters,
            install_adapter,
            cancel_install,
            uninstall_adapter,
            open_license,
            open_folder,
        ])
        .build(tauri::generate_context!())
        .expect("failed to start the meshbridge generator");

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            // Cancel running jobs (killing their process trees) and stop the server.
            if let Some(state) = handle.try_state::<AppState>() {
                let generator = state.generator.clone();
                tauri::async_runtime::block_on(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(15), generator.shutdown()).await;
                });
            }
        }
    });
}
