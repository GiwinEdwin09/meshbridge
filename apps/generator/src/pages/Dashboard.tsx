import { useEffect, useMemo, useState } from "react";
import {
  formatBytes,
  formatTime,
  isActive,
  isTailscaleAddress,
  isTerminal,
  JobSummary,
  moveInQueue,
  sortJobs,
  useNow,
  type GeneratorSnapshot,
  type JobInfo,
} from "@meshbridge/shared";
import { api, errorText } from "../api";
import type { Notify } from "../App";
import { LineChart, useStatsSeries } from "../components/Charts";

export function Dashboard({ snap, notify }: { snap: GeneratorSnapshot; notify: Notify }) {
  const now = useNow(1000);
  const run = (p: Promise<unknown>) => p.catch((e) => notify("err", errorText(e)));
  const jobs = useMemo(() => sortJobs(snap.jobs), [snap.jobs]);
  const live = jobs.filter((j) => !isTerminal(j.state));
  const finished = jobs.filter((j) => isTerminal(j.state)).slice(0, 15);

  return (
    <div className="page">
      <div className="page-header">
        <h1>Dashboard</h1>
        <span className="sub">{snap.settings.name}</span>
      </div>
      {snap.server.error && (
        <div className="banner err">
          <div className="col" style={{ flex: 1 }}>
            <b>The server isn't running</b>
            <span>{snap.server.error}</span>
          </div>
          <button className="btn" onClick={() => run(api.restartServer())}>
            Try again
          </button>
        </div>
      )}
      <div className="grid-3">
        <ConnectionCard snap={snap} />
        <PairingCard snap={snap} now={now} notify={notify} />
        <MachineCard snap={snap} />
      </div>
      <ChartsCard snap={snap} />
      <div className="card flush">
        <div className="card-header">
          <h2>Queue</h2>
          <span className="sub">
            {live.length === 0 ? "idle" : `${live.filter((j) => isActive(j.state)).length} running, ${live.filter((j) => j.state === "queued").length} queued`}
          </span>
        </div>
        <div className="list">
          {live.length === 0 && <div className="empty">No jobs waiting. Jobs sent from a dev app appear here.</div>}
          {live.map((job) => (
            <JobSummary key={job.id} job={job} now={now} actions={<JobActions job={job} jobs={snap.jobs} run={run} />} />
          ))}
        </div>
      </div>
      {finished.length > 0 && (
        <div className="card flush">
          <div className="card-header">
            <h2>Recent</h2>
            <span className="sub">output files are kept for {snap.settings.retention_hours} h</span>
          </div>
          <div className="list">
            {finished.map((job) => (
              <JobSummary key={job.id} job={job} now={now} actions={<JobActions job={job} jobs={snap.jobs} run={run} />} />
            ))}
          </div>
        </div>
      )}
      <LogCard snap={snap} />
    </div>
  );
}

function JobActions({ job, jobs, run }: { job: JobInfo; jobs: JobInfo[]; run: (p: Promise<unknown>) => void }) {
  const move = (delta: -1 | 1) => {
    const order = moveInQueue(jobs, job.id, delta);
    if (order) run(api.reorderQueue(order));
  };
  return (
    <div className="row">
      {job.state === "queued" && (
        <>
          <button className="btn ghost sm icon" title="Move up" onClick={() => move(-1)}>
            ↑
          </button>
          <button className="btn ghost sm icon" title="Move down" onClick={() => move(1)}>
            ↓
          </button>
        </>
      )}
      <button className="btn ghost sm" title="Open the job's folder" onClick={() => run(api.openFolder("job", job.id))}>
        Folder
      </button>
      {!isTerminal(job.state) ? (
        <button className="btn sm danger" onClick={() => run(api.cancelJob(job.id))}>
          Cancel
        </button>
      ) : (
        <button className="btn sm" onClick={() => run(api.removeJob(job.id))}>
          Remove
        </button>
      )}
    </div>
  );
}

function ConnectionCard({ snap }: { snap: GeneratorSnapshot }) {
  const port = snap.server.port;
  const v4 = snap.server.lan_addresses.filter((a) => !a.includes(":"));
  const lan = v4.filter((a) => !isTailscaleAddress(a));
  const tailscale = v4.filter(isTailscaleAddress);
  const v6 = snap.server.lan_addresses.filter((a) => a.includes(":"));
  const row = (a: string) => <div key={a}>{port === 47800 ? a : `${a}:${port}`}</div>;
  return (
    <div className="card">
      <div className="card-header">
        <h2>Connect a dev app</h2>
        <span className="spacer" />
        <span className={`badge ${snap.server.error ? "err" : "ok"}`}>{snap.server.error ? "stopped" : "listening"}</span>
      </div>
      <p className="muted small">In the dev app, enter this machine's address and the pairing code.</p>
      <dl className="kv">
        <dt>Address</dt>
        <dd className="mono">{lan.length > 0 ? lan.map(row) : "–"}</dd>
        {tailscale.length > 0 && (
          <>
            <dt>Tailscale</dt>
            <dd className="mono">{tailscale.map(row)}</dd>
          </>
        )}
        {v6.length > 0 && (
          <>
            <dt>IPv6</dt>
            <dd className="mono small">{v6.map((a) => <div key={a}>[{a}]:{port}</div>)}</dd>
          </>
        )}
        <dt>Same machine</dt>
        <dd className="mono">127.0.0.1{port === 47800 ? "" : `:${port}`}</dd>
        <dt>Connected</dt>
        <dd>
          {snap.clients.length === 0
            ? "none"
            : snap.clients.map((c) => (
                <div key={c.client_id + c.address} className="ellipsis" title={c.address}>
                  {c.client_name ?? c.client_id.slice(0, 8)} <span className="faint">({c.address})</span>
                </div>
              ))}
        </dd>
      </dl>
    </div>
  );
}

function PairingCard({ snap, now, notify }: { snap: GeneratorSnapshot; now: number; notify: Notify }) {
  const left = Math.max(0, snap.pairing.expires_at - now);
  const expired = left <= 0;
  // Codes last 10 minutes; show a fresh one instead of "expired" when the window is left open.
  useEffect(() => {
    if (expired) api.newPairingCode().catch((e) => notify("err", errorText(e)));
  }, [expired, notify]);
  const mins = Math.floor(left / 60000);
  const secs = Math.floor((left % 60000) / 1000);
  return (
    <div className="card">
      <div className="card-header">
        <h2>Pairing code</h2>
      </div>
      <div className="code-display">{left > 0 ? snap.pairing.code : "––––––"}</div>
      <p className="muted small">
        {left > 0 ? `Single use, expires in ${mins}:${String(secs).padStart(2, "0")}.` : "Expired."} {snap.pairing.paired.length} app
        {snap.pairing.paired.length === 1 ? "" : "s"} paired.
      </p>
      <div className="row">
        <button className="btn" onClick={() => api.newPairingCode().catch((e) => notify("err", errorText(e)))}>
          New code
        </button>
      </div>
    </div>
  );
}

function MachineCard({ snap }: { snap: GeneratorSnapshot }) {
  const last = snap.stats_history[snap.stats_history.length - 1];
  const m = snap.machine;
  return (
    <div className="card">
      <div className="card-header">
        <h2>This machine</h2>
        <span className="sub">{m.os}</span>
      </div>
      <div className="grid-2" style={{ gap: 10 }}>
        <Tile label="CPU" value={last ? `${Math.round(last.cpu.usage_pct)}%` : "–"} />
        <Tile label="RAM" value={last ? `${formatBytes(last.ram.used)} / ${formatBytes(last.ram.total)}` : "–"} />
        {last && last.gpu.length > 0 ? (
          last.gpu.map((g) => (
            <Tile
              key={g.index}
              label={`${g.name}${g.temp_c != null ? ` · ${Math.round(g.temp_c)}°C` : ""}`}
              value={`${g.util_pct != null ? `${Math.round(g.util_pct)}%` : "–"} · ${formatBytes(g.vram_used)} / ${formatBytes(g.vram_total)}`}
            />
          ))
        ) : (
          <Tile label="GPU" value="Stats unavailable" note={gpuReason(last?.gpu_note ?? m.gpu_note)} />
        )}
        <Tile
          label="Python (for adapters)"
          value={m.python ? m.python.version : "not found"}
          note={m.python ? m.python.path : (m.python_note ?? undefined)}
        />
      </div>
    </div>
  );
}

/** The generator's note reads "GPU stats unavailable: <reason>"; the UI already says the first part. */
function gpuReason(note: string | null | undefined): string | undefined {
  return note ? note.replace(/^GPU stats unavailable:\s*/, "") : undefined;
}

function Tile({ label, value, note }: { label: string; value: string; note?: string }) {
  return (
    <div className="stat-tile" title={note}>
      <span className="label ellipsis">{label}</span>
      <span className="value small ellipsis" style={{ fontSize: 14 }}>
        {value}
      </span>
      {note && <span className="faint small ellipsis">{note}</span>}
    </div>
  );
}

function ChartsCard({ snap }: { snap: GeneratorSnapshot }) {
  const s = useStatsSeries(snap.stats_history);
  const note = gpuReason(snap.stats_history[snap.stats_history.length - 1]?.gpu_note ?? snap.machine.gpu_note);
  return (
    <div className="grid-3">
      <div className="card">
        <div className="card-header">
          <h3>GPU</h3>
          <span className="sub">load and VRAM</span>
        </div>
        {s.hasGpu ? (
          <LineChart data={s.gpu} unit="%" max={100} series={[{ label: "Load", color: "--chart-1" }, { label: "VRAM", color: "--chart-4" }]} />
        ) : (
          <div className="empty small">
            GPU stats unavailable
            {note && <div className="faint">{note}</div>}
          </div>
        )}
      </div>
      <div className="card">
        <div className="card-header">
          <h3>CPU and RAM</h3>
        </div>
        <LineChart data={s.system} unit="%" max={100} series={[{ label: "CPU", color: "--chart-2" }, { label: "RAM", color: "--chart-3" }]} />
      </div>
      <div className="card">
        <div className="card-header">
          <h3>GPU temperature</h3>
        </div>
        {s.hasGpu ? (
          <LineChart data={s.temp} unit="°C" series={[{ label: "Temp", color: "--chart-5" }]} />
        ) : (
          <div className="empty small">GPU stats unavailable</div>
        )}
      </div>
    </div>
  );
}

function LogCard({ snap }: { snap: GeneratorSnapshot }) {
  const [onlyProblems, setOnlyProblems] = useState(false);
  const lines = snap.logs.filter((l) => !onlyProblems || l.level === "warn" || l.level === "error").slice(-250);
  return (
    <div className="card">
      <div className="card-header">
        <h2>Log</h2>
        <span className="spacer" />
        <label className="check small">
          <input type="checkbox" checked={onlyProblems} onChange={(e) => setOnlyProblems(e.target.checked)} />
          Warnings and errors only
        </label>
      </div>
      <div
        className="log"
        ref={(el) => {
          if (el) el.scrollTop = el.scrollHeight;
        }}
      >
        {lines.length === 0 && <span className="faint">Nothing yet.</span>}
        {lines.map((l, i) => (
          <div key={i} className={l.level}>
            <span className="t">{formatTime(l.timestamp)}</span> {l.job_id ? <span className="t">[{l.job_id.slice(0, 8)}]</span> : null}{" "}
            {l.source !== "generator" ? <span className="t">{l.source}:</span> : null} {l.message}
          </div>
        ))}
      </div>
    </div>
  );
}
