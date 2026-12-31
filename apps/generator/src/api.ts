import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { GeneratorEvent, GeneratorSettings, GeneratorSnapshot, PairingInfo } from "@meshbridge/shared";

export type Folder = "data" | "user_adapters" | "bundled_adapters" | "job";

/** The Rust commands in src-tauri/src/main.rs. */
export const api = {
  snapshot: () => invoke<GeneratorSnapshot>("snapshot"),
  updateSettings: (settings: GeneratorSettings) => invoke<GeneratorSettings>("update_settings", { settings }),
  restartServer: () => invoke<void>("restart_server"),
  newPairingCode: () => invoke<PairingInfo>("new_pairing_code"),
  revokeAll: () => invoke<number>("revoke_all"),
  cancelJob: (jobId: string) => invoke<void>("cancel_job", { jobId }),
  removeJob: (jobId: string) => invoke<void>("remove_job", { jobId }),
  reorderQueue: (jobIds: string[]) => invoke<void>("reorder_queue", { jobIds }),
  rescanAdapters: () => invoke<void>("rescan_adapters"),
  installAdapter: (adapterId: string, acceptLicense: boolean) => invoke<void>("install_adapter", { adapterId, acceptLicense }),
  cancelInstall: (adapterId: string) => invoke<void>("cancel_install", { adapterId }),
  uninstallAdapter: (adapterId: string) => invoke<void>("uninstall_adapter", { adapterId }),
  openLicense: (adapterId: string) => invoke<void>("open_license", { adapterId }),
  openFolder: (which: Folder, jobId?: string) => invoke<void>("open_folder", { which, jobId: jobId ?? null }),
};

export function onGeneratorEvent(cb: (ev: GeneratorEvent) => void): Promise<UnlistenFn> {
  return listen<GeneratorEvent>("generator-event", (e) => cb(e.payload));
}

export function onResync(cb: () => void): Promise<UnlistenFn> {
  return listen("generator-resync", () => cb());
}

export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return JSON.stringify(e);
}
