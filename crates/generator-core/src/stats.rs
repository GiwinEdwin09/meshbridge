//! Resource monitor: CPU/RAM via sysinfo, NVIDIA GPUs via NVML loaded at runtime.
//!
//! NVML (`nvml.dll` on Windows, `libnvidia-ml.so.1` on Linux) is optional. When it's missing
//! (macOS, AMD, no driver) GPU stats are reported as unavailable; this never crashes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use meshbridge_protocol::{now_ms, CpuStats, GpuStats, RamStats, Stats};
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::Nvml;

use crate::machine::GpuInfo;

pub const GPU_UNAVAILABLE: &str = "GPU stats unavailable";

fn init_nvml() -> Result<Nvml, String> {
    if cfg!(target_os = "macos") {
        return Err(format!("{GPU_UNAVAILABLE}: macOS has no NVIDIA driver"));
    }
    match std::panic::catch_unwind(Nvml::init) {
        Ok(Ok(nvml)) => Ok(nvml),
        Ok(Err(e)) => Err(format!("{GPU_UNAVAILABLE}: NVIDIA driver/NVML not found ({e})")),
        Err(_) => Err(format!("{GPU_UNAVAILABLE}: NVML failed to load")),
    }
}

/// GPUs with their total VRAM, for adapter requirement checks.
pub fn probe_gpus() -> (Vec<GpuInfo>, Option<String>) {
    let nvml = match init_nvml() {
        Ok(n) => n,
        Err(note) => return (vec![], Some(note)),
    };
    let count = nvml.device_count().unwrap_or(0);
    let mut gpus = Vec::new();
    for i in 0..count {
        if let Ok(dev) = nvml.device_by_index(i) {
            gpus.push(GpuInfo {
                name: dev.name().unwrap_or_else(|_| format!("GPU {i}")),
                vram_total: dev.memory_info().map(|m| m.total).unwrap_or(0),
            });
        }
    }
    let note = gpus.is_empty().then(|| format!("{GPU_UNAVAILABLE}: no NVIDIA GPU found"));
    (gpus, note)
}

/// Samples the machine about once a second on its own thread.
pub struct StatsSampler {
    stop: Arc<AtomicBool>,
}

impl StatsSampler {
    pub fn start(interval: Duration, on_sample: impl Fn(Stats) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::Builder::new()
            .name("meshbridge-stats".into())
            .spawn(move || {
                let nvml = init_nvml();
                let mut sys = match sysinfo::System::new() {
                    Ok(s) => Some(s),
                    Err(e) => {
                        tracing::warn!("sysinfo unavailable: {e}");
                        None
                    }
                };
                if let Some(s) = sys.as_mut() {
                    s.refresh_cpu_usage();
                }
                while !flag.load(Ordering::Relaxed) {
                    std::thread::sleep(interval);
                    if flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let sample = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sample(sys.as_mut(), &nvml)));
                    match sample {
                        Ok(s) => on_sample(s),
                        Err(_) => tracing::warn!("stats sampling panicked; skipping this sample"),
                    }
                }
            })
            .expect("spawn stats thread");
        Self { stop }
    }
}

impl Drop for StatsSampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn sample(sys: Option<&mut sysinfo::System>, nvml: &Result<Nvml, String>) -> Stats {
    let (cpu, ram) = match sys {
        Some(sys) => {
            sys.refresh_cpu_usage();
            sys.refresh_memory();
            (
                CpuStats { usage_pct: sys.global_cpu_usage(), cores: sys.cpus().len() as u32 },
                RamStats { used: sys.used_memory(), total: sys.total_memory() },
            )
        }
        None => (CpuStats { usage_pct: 0.0, cores: 0 }, RamStats { used: 0, total: 0 }),
    };
    let (gpu, gpu_note) = match nvml {
        Ok(nvml) => {
            let mut gpus = Vec::new();
            for i in 0..nvml.device_count().unwrap_or(0) {
                let Ok(dev) = nvml.device_by_index(i) else { continue };
                let mem = dev.memory_info().ok();
                gpus.push(GpuStats {
                    index: i,
                    name: dev.name().unwrap_or_else(|_| format!("GPU {i}")),
                    util_pct: dev.utilization_rates().ok().map(|u| u.gpu as f32),
                    vram_used: mem.as_ref().map(|m| m.used).unwrap_or(0),
                    vram_total: mem.as_ref().map(|m| m.total).unwrap_or(0),
                    temp_c: dev.temperature(TemperatureSensor::Gpu).ok().map(|t| t as f32),
                    power_w: dev.power_usage().ok().map(|mw| mw as f32 / 1000.0),
                });
            }
            let note = gpus.is_empty().then(|| format!("{GPU_UNAVAILABLE}: no NVIDIA GPU found"));
            (gpus, note)
        }
        Err(note) => (vec![], Some(note.clone())),
    };
    Stats { timestamp: now_ms(), gpu, gpu_note, cpu, ram }
}
