import type { GeneratorEvent, GeneratorSnapshot, Progress, ServerMessage } from "@meshbridge/shared";
import { applyQueueOrder, upsertJob } from "@meshbridge/shared";

export const MAX_STATS = 300; // 5 minutes at one sample per second
export const MAX_LOGS = 500;

/** Applies one event from the generator core to the UI's copy of its state. */
export function applyEvent(s: GeneratorSnapshot, ev: GeneratorEvent): GeneratorSnapshot {
  switch (ev.kind) {
    case "wire":
      return applyWire(s, ev.message);
    case "log":
      return { ...s, logs: [...s.logs, ev.line].slice(-MAX_LOGS) };
    case "clients":
      return { ...s, clients: ev.clients };
    case "server":
      return { ...s, server: ev.status };
    case "pairing":
      return { ...s, pairing: ev.pairing };
    case "adapters":
      return { ...s, adapters: ev.statuses, machine: ev.machine };
    case "setup":
      return { ...s, adapters: s.adapters.map((a) => (a.setup && a.info?.id === ev.adapter_id ? { ...a, setup: ev.setup } : a)) };
    case "tokens_revoked":
      return s;
  }
}

function applyWire(s: GeneratorSnapshot, m: ServerMessage): GeneratorSnapshot {
  switch (m.type) {
    case "job_accepted":
    case "job_state":
      return { ...s, jobs: upsertJob(s.jobs, m.job) };
    case "job_progress": {
      const { type: _type, job_id, ...progress } = m;
      return {
        ...s,
        jobs: s.jobs.map((j) => (j.id === job_id ? { ...j, progress: progress as Progress } : j)),
      };
    }
    case "job_output":
      return { ...s, jobs: s.jobs.map((j) => (j.id === m.job_id ? { ...j, outputs: m.files } : j)) };
    case "job_removed":
      return { ...s, jobs: s.jobs.filter((j) => j.id !== m.job_id) };
    case "queue_order":
      return { ...s, jobs: applyQueueOrder(s.jobs, m.job_ids) };
    case "queue_snapshot":
      return { ...s, jobs: m.jobs };
    case "stats": {
      const { type: _type, ...stats } = m;
      return { ...s, stats_history: [...s.stats_history, stats].slice(-MAX_STATS) };
    }
    case "welcome":
    case "adapters_changed":
    case "error":
      return s;
  }
}

export type Action = { type: "snapshot"; snapshot: GeneratorSnapshot } | { type: "event"; event: GeneratorEvent };

export function reducer(state: GeneratorSnapshot | null, action: Action): GeneratorSnapshot | null {
  if (action.type === "snapshot") return action.snapshot;
  return state ? applyEvent(state, action.event) : state;
}
