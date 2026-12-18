import { describe, expect, it } from "vitest";
import type { JobInfo, JobState } from "./generated";
import { applyQueueOrder, jobFraction, moveInQueue, sortJobs, stageTimeline, upsertJob } from "./jobs";

function job(id: string, state: JobState, extra: Partial<JobInfo> = {}): JobInfo {
  return {
    id,
    client_id: "c",
    client_name: null,
    label: id,
    state,
    request: {
      label: null,
      inputs: [],
      stages: [
        { kind: "generate", adapter_id: "mock", params: {} },
        { kind: "postprocess", adapter_id: "postprocess-generic", params: {} },
      ],
    },
    created_at: 1,
    started_at: state === "queued" ? null : 10,
    finished_at: state === "done" || state === "failed" || state === "cancelled" ? 20 : null,
    position: null,
    progress: null,
    error: null,
    outputs: [],
    outputs_expired: false,
    ...extra,
  };
}

describe("jobs", () => {
  it("builds a per-stage timeline", () => {
    const running = job("a", "running", {
      progress: { stage_index: 0, stage_kind: "generate", adapter_id: "mock", stage: "shape", step: 5, total: 10, message: null },
    });
    const t = stageTimeline(running);
    expect(t.map((s) => s.status)).toEqual(["active", "pending"]);
    expect(t[0].fraction).toBe(0.5);
    expect(t[0].detail).toBe("shape");
    expect(jobFraction(running)).toBe(0.25);

    const post = job("b", "postprocessing", {
      progress: { stage_index: 1, stage_kind: "postprocess", adapter_id: "x", stage: "export", step: 0, total: 0, message: null },
    });
    expect(stageTimeline(post).map((s) => s.status)).toEqual(["done", "active"]);

    expect(stageTimeline(job("c", "done")).map((s) => s.status)).toEqual(["done", "done"]);
    expect(jobFraction(job("c", "done"))).toBe(1);
    expect(stageTimeline(job("d", "queued")).map((s) => s.status)).toEqual(["pending", "pending"]);

    const failedLate = job("e", "failed", {
      progress: { stage_index: 1, stage_kind: "postprocess", adapter_id: "x", stage: "load", step: 1, total: 4, message: null },
    });
    expect(stageTimeline(failedLate).map((s) => s.status)).toEqual(["done", "failed"]);
    expect(stageTimeline(job("f", "cancelled")).map((s) => s.status)).toEqual(["cancelled", "pending"]);
  });

  it("sorts running, then queue order, then newest finished", () => {
    const jobs = [
      job("done-old", "done", { finished_at: 5 }),
      job("q2", "queued", { position: 1 }),
      job("run", "running"),
      job("q1", "queued", { position: 0 }),
      job("done-new", "done", { finished_at: 50 }),
    ];
    expect(sortJobs(jobs).map((j) => j.id)).toEqual(["run", "q1", "q2", "done-new", "done-old"]);
  });

  it("reorders the queue", () => {
    const jobs = [job("a", "queued", { position: 0 }), job("b", "queued", { position: 1 }), job("c", "queued", { position: 2 })];
    expect(moveInQueue(jobs, "c", -1)).toEqual(["a", "c", "b"]);
    expect(moveInQueue(jobs, "a", -1)).toBeNull();
    const reordered = applyQueueOrder(jobs, ["c", "a", "b"]);
    expect(reordered.map((j) => j.position)).toEqual([1, 2, 0]);
    expect(upsertJob(jobs, job("b", "running")).find((j) => j.id === "b")?.state).toBe("running");
    expect(upsertJob(jobs, job("z", "queued")).length).toBe(4);
  });
});
