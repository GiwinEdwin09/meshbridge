import { useEffect, useMemo } from "react";
import {
  formatBytes,
  isTerminal,
  JobSummary,
  moveInQueue,
  ProgressBar,
  sortJobs,
  useNow,
  type DevSnapshot,
  type JobInfo,
  type Transfer,
} from "@meshbridge/shared";
import { api, errorText } from "../api";
import type { Notify } from "../App";

export function QueuePage({ snap, notify, openResult }: { snap: DevSnapshot; notify: Notify; openResult: (jobId: string) => void }) {
  const now = useNow(1000);
  const connected = snap.status.state === "connected";
  const jobs = useMemo(() => sortJobs(snap.jobs), [snap.jobs]);
  const saved = new Set(snap.history.map((r) => r.job_id));
  const run = (p: Promise<unknown>) => p.catch((e) => notify("err", errorText(e)));
  const transfers = snap.transfers.filter((t) => t.state !== "done").slice(0, 8);

  // Show the generator's load while this page is open.
  useEffect(() => {
    if (!connected) return;
    api.subscribeStats(true).catch(() => {});
    return () => {
      api.subscribeStats(false).catch(() => {});
    };
  }, [connected]);

  return (
    <div className="page">
      <div className="page-header">
        <h1>Queue</h1>
        <span className="sub">
          {snap.connection ? `on ${snap.connection.name}` : "not connected"} · shared by every app connected to it
        </span>
        <span className="spacer" />
        <button className="btn" disabled={!connected} onClick={() => run(api.refresh())}>
          Refresh
        </button>
      </div>
      {connected && <LoadLine snap={snap} />}
      {transfers.length > 0 && (
        <div className="card">
          <div className="card-header">
            <h2>Transfers</h2>
          </div>
          {transfers.map((t) => (
            <TransferRow key={t.id} t={t} />
          ))}
        </div>
      )}
      <div className="card flush">
        <div className="list">
          {jobs.length === 0 && <div className="empty">{connected ? "The queue is empty." : "Connect to a generator to see its queue."}</div>}
          {jobs.map((job) => (
            <JobSummary
              key={job.id}
              job={job}
              now={now}
              mine={job.client_id === snap.settings.client_id}
              actions={<Actions job={job} jobs={snap.jobs} saved={saved.has(job.id)} connected={connected} run={run} openResult={openResult} />}
              extra={
                job.state === "done" && job.outputs_expired && !saved.has(job.id) ? (
                  <div className="small faint">The generator deleted the files after its retention period.</div>
                ) : null
              }
            />
          ))}
        </div>
      </div>
    </div>
  );
}

function Actions({
  job,
  jobs,
  saved,
  connected,
  run,
  openResult,
}: {
  job: JobInfo;
  jobs: JobInfo[];
  saved: boolean;
  connected: boolean;
  run: (p: Promise<unknown>) => void;
  openResult: (jobId: string) => void;
}) {
  const move = (delta: -1 | 1) => {
    const order = moveInQueue(jobs, job.id, delta);
    if (order) run(api.reorderQueue(order));
  };
  return (
    <div className="row">
      {job.state === "queued" && (
        <>
          <button className="btn ghost sm icon" disabled={!connected} title="Move up" onClick={() => move(-1)}>
            ↑
          </button>
          <button className="btn ghost sm icon" disabled={!connected} title="Move down" onClick={() => move(1)}>
            ↓
          </button>
        </>
      )}
      {job.state === "done" && saved && (
        <button className="btn sm primary" onClick={() => openResult(job.id)}>
          View
        </button>
      )}
      {job.state === "done" && !saved && !job.outputs_expired && (
        <button className="btn sm" disabled={!connected} onClick={() => run(api.fetchResults(job.id))}>
          Download
        </button>
      )}
      {!isTerminal(job.state) ? (
        <button className="btn sm danger" disabled={!connected} onClick={() => run(api.cancelJob(job.id))}>
          Cancel
        </button>
      ) : (
        <button className="btn sm" disabled={!connected} title="Remove from the generator's queue" onClick={() => run(api.removeJob(job.id))}>
          Remove
        </button>
      )}
    </div>
  );
}

function TransferRow({ t }: { t: Transfer }) {
  const fraction = t.total > 0 ? t.done / t.total : 0;
  return (
    <div className="col" style={{ gap: 4 }}>
      <div className="row small">
        <span>{t.direction === "upload" ? "↑" : "↓"}</span>
        <span className="ellipsis">{t.name}</span>
        <span className="spacer" />
        <span className="muted tabular">
          {formatBytes(t.done)} / {formatBytes(t.total)}
        </span>
      </div>
      {t.state === "failed" ? <div className="small error-text">{t.error}</div> : <ProgressBar value={fraction} />}
    </div>
  );
}

function LoadLine({ snap }: { snap: DevSnapshot }) {
  const s = snap.stats;
  if (!s) return null;
  const parts = [`CPU ${Math.round(s.cpu.usage_pct)}%`, `RAM ${formatBytes(s.ram.used)} / ${formatBytes(s.ram.total)}`];
  for (const g of s.gpu) {
    parts.push(
      `${g.name}: ${g.util_pct != null ? `${Math.round(g.util_pct)}%` : "–"}, VRAM ${formatBytes(g.vram_used)} / ${formatBytes(g.vram_total)}${g.temp_c != null ? `, ${Math.round(g.temp_c)}°C` : ""}`,
    );
  }
  if (s.gpu.length === 0) parts.push("GPU stats unavailable");
  return <div className="small muted">Generator load: {parts.join(" · ")}</div>;
}
