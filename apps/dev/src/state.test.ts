import { describe, expect, it } from "vitest";
import type { DevSnapshot, JobInfo, ResultRecord, Transfer } from "@meshbridge/shared";
import { applyEvent, MAX_TRANSFERS } from "./state";

function job(id: string, extra: Partial<JobInfo> = {}): JobInfo {
  return {
    id,
    client_id: "me",
    client_name: "Mac",
    label: id,
    state: "queued",
    request: { label: null, inputs: [], stages: [{ kind: "generate", adapter_id: "mock", params: {} }] },
    created_at: 1,
    started_at: null,
    finished_at: null,
    position: 0,
    progress: null,
    error: null,
    outputs: [],
    outputs_expired: false,
    ...extra,
  };
}

function snapshot(): DevSnapshot {
  return {
    app_version: "0.1.0",
    protocol_version: "1.0",
    settings: { client_id: "me", client_name: "Mac", output_dir: null, connections: [], active: null },
    output_dir: "/out",
    connection: null,
    status: { state: "idle" },
    jobs: [],
    adapters: [],
    transfers: [],
    history: [],
    stats: null,
  };
}

function record(jobId: string): ResultRecord {
  return {
    job_id: jobId,
    label: "chair",
    generator_id: "g",
    generator_name: "PC",
    request: { label: null, inputs: [], stages: [] },
    folder: "/out/chair",
    files: [],
    inputs: [],
    created_at: 1,
    finished_at: 2,
    saved_at: 3,
  };
}

function transfer(id: string, done: number): Transfer {
  return { id, direction: "upload", job_id: null, name: "a.png", done, total: 10, state: "active", error: null };
}

describe("dev state", () => {
  it("follows the connection and the queue", () => {
    let s = snapshot();
    s = applyEvent(s, { kind: "status", status: { state: "connected", generator_name: "PC", generator_version: "0.1.0", protocol_version: "1.0" }, connection: null });
    expect(s.status.state).toBe("connected");
    s = applyEvent(s, { kind: "synced", jobs: [job("a"), job("b", { position: 1 })], adapters: [] });
    s = applyEvent(s, { kind: "job", job: job("a", { state: "running", position: null }) });
    s = applyEvent(s, {
      kind: "progress",
      job_id: "a",
      progress: { stage_index: 0, stage_kind: "generate", adapter_id: "mock", stage: "shape", step: 2, total: 4, message: null },
    });
    expect(s.jobs.find((j) => j.id === "a")?.progress?.step).toBe(2);
    s = applyEvent(s, { kind: "job_removed", job_id: "b" });
    expect(s.jobs.map((j) => j.id)).toEqual(["a"]);
  });

  it("updates transfers in place and caps the list", () => {
    let s = snapshot();
    s = applyEvent(s, { kind: "transfer", transfer: transfer("t1", 1) });
    s = applyEvent(s, { kind: "transfer", transfer: transfer("t1", 5) });
    expect(s.transfers).toHaveLength(1);
    expect(s.transfers[0].done).toBe(5);
    for (let i = 0; i < MAX_TRANSFERS + 5; i++) s = applyEvent(s, { kind: "transfer", transfer: transfer(`x${i}`, 0) });
    expect(s.transfers).toHaveLength(MAX_TRANSFERS);
  });

  it("keeps the newest result first, without duplicates", () => {
    let s = snapshot();
    s = applyEvent(s, { kind: "result", record: record("a") });
    s = applyEvent(s, { kind: "result", record: record("b") });
    s = applyEvent(s, { kind: "result", record: record("a") });
    expect(s.history.map((r) => r.job_id)).toEqual(["a", "b"]);
    s = applyEvent(s, { kind: "history_removed", job_id: "a" });
    expect(s.history.map((r) => r.job_id)).toEqual(["b"]);
  });
});
