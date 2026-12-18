import type { DevEvent, DevSnapshot, Transfer } from "@meshbridge/shared";
import { applyQueueOrder, upsertJob } from "@meshbridge/shared";

export const MAX_TRANSFERS = 40;

/** Applies one event from the dev core to the UI's copy of its state. */
export function applyEvent(s: DevSnapshot, ev: DevEvent): DevSnapshot {
  switch (ev.kind) {
    case "status":
      return { ...s, status: ev.status, connection: ev.connection };
    case "synced":
      return { ...s, jobs: ev.jobs, adapters: ev.adapters };
    case "job":
      return { ...s, jobs: upsertJob(s.jobs, ev.job) };
    case "progress":
      return { ...s, jobs: s.jobs.map((j) => (j.id === ev.job_id ? { ...j, progress: ev.progress } : j)) };
    case "job_removed":
      return { ...s, jobs: s.jobs.filter((j) => j.id !== ev.job_id) };
    case "order":
      return { ...s, jobs: applyQueueOrder(s.jobs, ev.job_ids) };
    case "adapters":
      return { ...s, adapters: ev.adapters };
    case "stats":
      return { ...s, stats: ev.stats };
    case "transfer":
      return { ...s, transfers: upsertTransfer(s.transfers, ev.transfer) };
    case "result":
      return { ...s, history: [ev.record, ...s.history.filter((r) => r.job_id !== ev.record.job_id)] };
    case "history_removed":
      return { ...s, history: s.history.filter((r) => r.job_id !== ev.job_id) };
    case "settings":
      return { ...s, settings: ev.settings, output_dir: ev.output_dir };
    case "notice":
      return s;
  }
}

function upsertTransfer(list: Transfer[], t: Transfer): Transfer[] {
  const i = list.findIndex((x) => x.id === t.id);
  if (i >= 0) {
    const next = list.slice();
    next[i] = t;
    return next;
  }
  return [t, ...list].slice(0, MAX_TRANSFERS);
}

export type Action = { type: "snapshot"; snapshot: DevSnapshot } | { type: "event"; event: DevEvent };

export function reducer(state: DevSnapshot | null, action: Action): DevSnapshot | null {
  if (action.type === "snapshot") return action.snapshot;
  return state ? applyEvent(state, action.event) : state;
}
