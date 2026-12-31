import { describe, expect, it } from "vitest";
import type { AdapterSetup, AdapterStatus, GeneratorSnapshot, JobInfo } from "@meshbridge/shared";
import { installLog, needsPanel, sizeText } from "./pages/AdapterSetup";
import { applyEvent, MAX_STATS, reducer } from "./state";

function job(id: string, extra: Partial<JobInfo> = {}): JobInfo {
  return {
    id,
    client_id: "c",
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

function snapshot(): GeneratorSnapshot {
  return {
    generator_id: "g",
    version: "0.1.0",
    protocol_version: "1.0",
    settings: {
      name: "PC",
      port: 47800,
      max_concurrent: 1,
      retention_hours: 24,
      cancel_grace_secs: 5,
      keep_awake: true,
      python_path: null,
      blender_path: null,
      data_dir: null,
    },
    machine: { os: "windows", gpus: [], gpu_note: null, python: null, python_note: null, blender: null, blender_note: null, uv: null },
    jobs: [job("a"), job("b", { position: 1 })],
    adapters: [],
    adapter_folders: { bundled: null, user: "/u" },
    clients: [],
    server: { listening: [], port: 47800, lan_addresses: [], error: null },
    pairing: { code: "123456", expires_at: 0, paired: [] },
    stats_history: [],
    logs: [],
    data_dir: "/d",
  };
}

const SETUP: AdapterSetup = {
  state: "missing",
  blocked: null,
  removable: false,
  download_gb: null,
  disk_gb: null,
  license: null,
  license_url: null,
  license_note: null,
  step: null,
  error: null,
};

function adapter(id: string, source: AdapterStatus["source"], setup: AdapterSetup | null): AdapterStatus {
  const requirements = { gpu: "any", min_vram_gb: null, os: [] } as const;
  const info = { id, name: id, version: "1", kind: "generate", description: null, inputs: ["image"], outputs: ["glb"], requirements, params: [], source, available: false, unavailable_reason: null };
  return { dir: `/${source}/${id}`, source, info: info as unknown as AdapterStatus["info"], errors: [], notes: [], setup };
}

describe("installing an adapter", () => {
  it("updates only the adapter in use, not one it replaces", () => {
    const s = { ...snapshot(), adapters: [adapter("x", "bundled", null), adapter("x", "user", SETUP), adapter("y", "user", SETUP)] };
    const installing: AdapterSetup = { ...SETUP, state: "installing", step: { index: 1, total: 3, title: "Setting up", fraction: null, message: null } };
    const after = applyEvent(s, { kind: "setup", adapter_id: "x", setup: installing });
    expect(after.adapters.map((a) => a.setup?.state)).toEqual([undefined, "installing", "missing"]);
  });

  it("opens the panel by itself while something happens or after a failure", () => {
    expect(needsPanel(SETUP)).toBe(false);
    expect(needsPanel({ ...SETUP, state: "installing" })).toBe(true);
    expect(needsPanel({ ...SETUP, error: "no space" })).toBe(true);
  });

  it("shows only that adapter's log, and its size if it's known", () => {
    const line = (source: string) => ({ timestamp: 1, level: "info", job_id: null, source, message: source });
    expect(installLog([line("generator"), line("install:x"), line("install:xy")], "x").map((l) => l.source)).toEqual(["install:x"]);
    expect(sizeText(SETUP)).toBeNull();
    expect(sizeText({ ...SETUP, download_gb: 7, disk_gb: 10 })).toBe("Downloads about 7 GB and needs about 10 GB of disk space.");
  });
});

describe("generator state", () => {
  it("applies job progress and state changes", () => {
    let s = snapshot();
    s = applyEvent(s, { kind: "wire", message: { type: "job_state", job_id: "a", state: "running", error: null, job: job("a", { state: "running", position: null }) } });
    s = applyEvent(s, {
      kind: "wire",
      message: { type: "job_progress", job_id: "a", stage_index: 0, stage_kind: "generate", adapter_id: "mock", stage: "shape", step: 3, total: 10, message: null },
    });
    const a = s.jobs.find((j) => j.id === "a")!;
    expect(a.state).toBe("running");
    expect(a.progress?.step).toBe(3);
    expect((a.progress as Record<string, unknown>)["type"]).toBeUndefined();
    s = applyEvent(s, { kind: "wire", message: { type: "job_removed", job_id: "b" } });
    expect(s.jobs.map((j) => j.id)).toEqual(["a"]);
  });

  it("reorders the queue", () => {
    const s = applyEvent(snapshot(), { kind: "wire", message: { type: "queue_order", job_ids: ["b", "a"] } });
    expect(s.jobs.find((j) => j.id === "b")!.position).toBe(0);
    expect(s.jobs.find((j) => j.id === "a")!.position).toBe(1);
  });

  it("keeps a bounded stats history", () => {
    let s = snapshot();
    for (let i = 0; i < MAX_STATS + 20; i++) {
      s = applyEvent(s, {
        kind: "wire",
        message: { type: "stats", timestamp: i, gpu: [], gpu_note: "no NVML", cpu: { usage_pct: 5, cores: 8 }, ram: { used: 1, total: 2 } },
      });
    }
    expect(s.stats_history.length).toBe(MAX_STATS);
    expect(s.stats_history[0].timestamp).toBe(20);
    expect((s.stats_history[0] as Record<string, unknown>)["type"]).toBeUndefined();
  });

  it("ignores events before the snapshot arrives", () => {
    expect(reducer(null, { type: "event", event: { kind: "tokens_revoked" } })).toBeNull();
    expect(reducer(null, { type: "snapshot", snapshot: snapshot() })?.generator_id).toBe("g");
  });
});
