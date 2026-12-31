import type { JobState } from "./generated";

/** `1536` → `"1.5 KB"`. Binary units, labelled the way most people read them. */
export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n < 0) return "–";
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v < 10 ? v.toFixed(1) : Math.round(v)} ${units[i]}`;
}

/** Milliseconds → `"0.4 s"`, `"12 s"`, `"3 min 05 s"`, `"1 h 02 min"`. */
export function formatDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return "–";
  if (ms < 10_000) return `${(ms / 1000).toFixed(1)} s`;
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} min ${String(s % 60).padStart(2, "0")} s`;
  return `${Math.floor(m / 60)} h ${String(m % 60).padStart(2, "0")} min`;
}

/** UTC unix ms → local time; the date is added when it isn't today. */
export function formatTime(ts: number | null | undefined, now: Date = new Date()): string {
  if (ts == null) return "–";
  const d = new Date(ts);
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
  const sameDay =
    d.getFullYear() === now.getFullYear() && d.getMonth() === now.getMonth() && d.getDate() === now.getDate();
  return sameDay ? time : `${d.toLocaleDateString()} ${time}`;
}

/** Whole percent, clamped to 0–100. */
export function percent(fraction: number): string {
  if (!Number.isFinite(fraction)) return "0%";
  return `${Math.round(Math.min(1, Math.max(0, fraction)) * 100)}%`;
}

export const STATE_LABELS: Record<JobState, string> = {
  queued: "Queued",
  running: "Running",
  postprocessing: "Post-processing",
  done: "Done",
  failed: "Failed",
  cancelled: "Cancelled",
};

export function stateLabel(state: JobState): string {
  return STATE_LABELS[state] ?? state;
}

/** First and last characters of a long hash: `"3f2a91…be07"`. */
export function shortHash(hash: string, keep = 6): string {
  return hash.length <= keep * 2 + 1 ? hash : `${hash.slice(0, keep)}…${hash.slice(-4)}`;
}

/** Tailscale gives every machine an IPv4 address in 100.64.0.0/10. */
export function isTailscaleAddress(address: string): boolean {
  const m = /^100\.(\d{1,3})\.\d{1,3}\.\d{1,3}$/.exec(address);
  return m !== null && Number(m[1]) >= 64 && Number(m[1]) <= 127;
}

/** Last path component, for either separator. */
export function baseName(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

/** Lower-case extension without the dot (`""` when there is none). */
export function extension(path: string): string {
  const name = baseName(path);
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}
