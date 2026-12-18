import type { JobInfo, JobState, StageKind } from "./generated";

export type StageStatus = "pending" | "active" | "done" | "failed" | "cancelled";

export interface TimelineStage {
  index: number;
  kind: StageKind;
  adapterId: string;
  status: StageStatus;
  /** 0–1 inside this stage (1 when done). */
  fraction: number;
  /** Sub-stage the worker reports, e.g. "shape" (only while active). */
  detail: string | null;
}

export const STAGE_LABELS: Record<StageKind, string> = {
  generate: "Generate",
  refine: "Refine",
  texture: "Texture",
  postprocess: "Post-process",
};

export function isTerminal(state: JobState): boolean {
  return state === "done" || state === "failed" || state === "cancelled";
}

export function isActive(state: JobState): boolean {
  return state === "running" || state === "postprocessing";
}

function stepFraction(step: number, total: number): number {
  return total > 0 ? Math.min(1, Math.max(0, step / total)) : 0;
}

/** Where a job is in its pipeline, one entry per stage. */
export function stageTimeline(job: JobInfo): TimelineStage[] {
  const current = job.progress?.stage_index ?? (isActive(job.state) ? 0 : -1);
  return job.request.stages.map((stage, index) => {
    let status: StageStatus = "pending";
    let fraction = 0;
    let detail: string | null = null;
    if (job.state === "done") {
      status = "done";
      fraction = 1;
    } else if (index < current) {
      status = "done";
      fraction = 1;
    } else if (index === current) {
      if (job.state === "failed") status = "failed";
      else if (job.state === "cancelled") status = "cancelled";
      else if (isActive(job.state)) status = "active";
      if (job.progress && job.progress.stage_index === index) {
        fraction = stepFraction(job.progress.step, job.progress.total);
        detail = job.progress.stage || null;
      }
    } else if (index === 0 && current < 0 && (job.state === "failed" || job.state === "cancelled") && job.started_at != null) {
      status = job.state;
    }
    return { index, kind: stage.kind, adapterId: stage.adapter_id, status, fraction, detail };
  });
}

/** Overall progress 0–1, each stage weighing the same. */
export function jobFraction(job: JobInfo): number {
  if (job.state === "done") return 1;
  const stages = stageTimeline(job);
  if (stages.length === 0) return 0;
  return stages.reduce((sum, s) => sum + (s.status === "done" ? 1 : s.fraction), 0) / stages.length;
}

/** Running first, then queued in queue order, then finished (newest first). */
export function sortJobs(jobs: JobInfo[]): JobInfo[] {
  const rank = (j: JobInfo) => (isActive(j.state) ? 0 : j.state === "queued" ? 1 : 2);
  return [...jobs].sort((a, b) => {
    const r = rank(a) - rank(b);
    if (r !== 0) return r;
    if (a.state === "queued" && b.state === "queued") {
      return (a.position ?? Number.MAX_SAFE_INTEGER) - (b.position ?? Number.MAX_SAFE_INTEGER) || a.created_at - b.created_at;
    }
    if (isActive(a.state)) return (a.started_at ?? 0) - (b.started_at ?? 0);
    return (b.finished_at ?? b.created_at) - (a.finished_at ?? a.created_at);
  });
}

/** Time spent so far (running) or in total (finished); `null` before it started. */
export function elapsedMs(job: JobInfo, now: number): number | null {
  if (job.started_at == null) return null;
  return (job.finished_at ?? now) - job.started_at;
}

/** Applies a new queue order to the queued jobs' positions. */
export function applyQueueOrder(jobs: JobInfo[], order: string[]): JobInfo[] {
  return jobs.map((j) => {
    const p = order.indexOf(j.id);
    if (p >= 0) return { ...j, position: p };
    return j.state === "queued" ? j : { ...j, position: null };
  });
}

/** Moves a queued job up (-1) or down (+1); returns the full new order of queued job ids. */
export function moveInQueue(jobs: JobInfo[], id: string, delta: -1 | 1): string[] | null {
  const queued = sortJobs(jobs.filter((j) => j.state === "queued")).map((j) => j.id);
  const i = queued.indexOf(id);
  const k = i + delta;
  if (i < 0 || k < 0 || k >= queued.length) return null;
  [queued[i], queued[k]] = [queued[k], queued[i]];
  return queued;
}

/** Replaces a job by id (or appends it). */
export function upsertJob(jobs: JobInfo[], job: JobInfo): JobInfo[] {
  const i = jobs.findIndex((j) => j.id === job.id);
  if (i < 0) return [...jobs, job];
  const next = jobs.slice();
  next[i] = job;
  return next;
}
