import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { DevEvent, DevSettings, DevSnapshot, JobInfo, SavedConnection, SubmitRequest } from "@meshbridge/shared";

/** The Rust commands in src-tauri/src/main.rs. */
export const api = {
  snapshot: () => invoke<DevSnapshot>("snapshot"),
  pair: (address: string, code: string) => invoke<SavedConnection>("pair", { address, code }),
  connect: (id: string) => invoke<void>("connect", { id }),
  disconnect: () => invoke<void>("disconnect"),
  retryNow: () => invoke<void>("retry_now"),
  forgetConnection: (id: string) => invoke<void>("forget_connection", { id }),
  submit: (request: SubmitRequest) => invoke<JobInfo>("submit", { request }),
  cancelJob: (jobId: string) => invoke<void>("cancel_job", { jobId }),
  removeJob: (jobId: string) => invoke<void>("remove_job", { jobId }),
  reorderQueue: (jobIds: string[]) => invoke<void>("reorder_queue", { jobIds }),
  fetchResults: (jobId: string) => invoke<void>("fetch_results", { jobId }),
  subscribeStats: (enabled: boolean) => invoke<void>("subscribe_stats", { enabled }),
  refresh: () => invoke<void>("refresh"),
  forgetResult: (jobId: string) => invoke<void>("forget_result", { jobId }),
  updateSettings: (clientName: string, outputDir: string | null) => invoke<DevSettings>("update_settings", { clientName, outputDir }),
  storePasted: (bytes: Uint8Array, extension: string) => invoke<string>("store_pasted", bytes, { headers: { "x-extension": extension } }),
  readResultFile: (path: string) => invoke<ArrayBuffer>("read_result_file", { path }),
  readImage: (path: string) => invoke<ArrayBuffer>("read_image", { path }),
  reveal: (path: string) => invoke<void>("reveal", { path }),
};

export function onDevEvent(cb: (ev: DevEvent) => void): Promise<UnlistenFn> {
  return listen<DevEvent>("dev-event", (e) => cb(e.payload));
}

export function onResync(cb: () => void): Promise<UnlistenFn> {
  return listen("dev-resync", () => cb());
}

export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return JSON.stringify(e);
}
