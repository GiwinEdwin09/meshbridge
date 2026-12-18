import { useEffect, useMemo, useState } from "react";
import {
  extension,
  formatBytes,
  formatTime,
  shortHash,
  STAGE_LABELS,
  type DevSnapshot,
  type ResultRecord,
} from "@meshbridge/shared";
import { api, errorText } from "../api";
import type { Notify } from "../App";
import { ModelViewer, primaryModel, type MeshStats } from "../components/ModelViewer";
import { ImagePreview } from "./Composer";

export function ResultsPage({
  snap,
  notify,
  selected,
  select,
  rerun,
}: {
  snap: DevSnapshot;
  notify: Notify;
  selected: string | null;
  select: (jobId: string | null) => void;
  rerun: (record: ResultRecord) => void;
}) {
  const [filter, setFilter] = useState("");
  const records = useMemo(() => {
    const f = filter.trim().toLowerCase();
    return f ? snap.history.filter((r) => (r.label ?? "").toLowerCase().includes(f) || r.job_id.startsWith(f)) : snap.history;
  }, [snap.history, filter]);
  const current = snap.history.find((r) => r.job_id === selected) ?? snap.history[0] ?? null;

  return (
    <div className="page">
      <div className="page-header">
        <h1>Results</h1>
        <span className="sub">
          {snap.history.length} saved in <span className="mono small">{snap.output_dir}</span>
        </span>
        <span className="spacer" />
        <button className="btn" onClick={() => api.reveal(snap.output_dir).catch((e) => notify("err", errorText(e)))}>
          Open folder
        </button>
      </div>
      {snap.history.length === 0 ? (
        <div className="card">
          <div className="empty">Finished models are downloaded here automatically. Send an image from “New model” to get started.</div>
        </div>
      ) : (
        <div className="split">
          <div className="card flush">
            <div className="card-header">
              <input className="input" style={{ flex: 1 }} placeholder="Filter" value={filter} onChange={(e) => setFilter(e.target.value)} />
            </div>
            <div className="list" style={{ maxHeight: "calc(100vh - 190px)", overflow: "auto" }}>
              {records.map((r) => (
                <div
                  key={r.job_id}
                  className={`list-item selectable-item${current?.job_id === r.job_id ? " selected" : ""}`}
                  onClick={() => select(r.job_id)}
                >
                  <b className="ellipsis">{r.label ?? r.job_id.slice(0, 8)}</b>
                  <div className="row small muted">
                    <span>{formatTime(r.saved_at)}</span>
                    <span className="spacer" />
                    <span>{Array.from(new Set(r.files.map((f) => extension(f.name)))).join(", ")}</span>
                  </div>
                </div>
              ))}
              {records.length === 0 && <div className="empty small">No match.</div>}
            </div>
          </div>
          {current && <ResultDetail key={current.job_id} record={current} notify={notify} rerun={rerun} onForget={() => select(null)} />}
        </div>
      )}
    </div>
  );
}

function ResultDetail({
  record,
  notify,
  rerun,
  onForget,
}: {
  record: ResultRecord;
  notify: Notify;
  rerun: (r: ResultRecord) => void;
  onForget: () => void;
}) {
  const [stats, setStats] = useState<MeshStats | null>(null);
  const [confirm, setConfirm] = useState(false);
  const model = primaryModel(record.files);
  const run = (p: Promise<unknown>) => p.catch((e) => notify("err", errorText(e)));
  useEffect(() => setConfirm(false), [record.job_id]);

  return (
    <div className="col" style={{ gap: 16 }}>
      <div className="card">
        <div className="card-header">
          <h2 className="ellipsis">{record.label ?? record.job_id}</h2>
          <span className="spacer" />
          <button className="btn" onClick={() => run(api.reveal(model?.path ?? record.folder))}>
            Show in folder
          </button>
          <button className="btn primary" onClick={() => rerun(record)}>
            Re-run…
          </button>
        </div>
        {model ? <ModelViewer files={record.files} onStats={setStats} /> : <div className="empty">No previewable model (GLB, glTF or OBJ) in this result.</div>}
        {stats && (
          <div className="row wrap small muted">
            <span>{stats.triangles.toLocaleString()} triangles</span>·<span>{stats.vertices.toLocaleString()} vertices</span>·
            <span>
              {stats.meshes} mesh{stats.meshes === 1 ? "" : "es"}, {stats.materials} material{stats.materials === 1 ? "" : "s"}
            </span>
            ·<span>size {stats.size.map((v) => v.toFixed(2)).join(" × ")}</span>
          </div>
        )}
      </div>

      <div className="grid-2">
        <div className="card">
          <div className="card-header">
            <h3>Files</h3>
          </div>
          <table className="table">
            <tbody>
              {record.files.map((f) => (
                <tr key={f.path}>
                  <td>
                    <div className="ellipsis">{f.name}</div>
                    <div className="mono faint" title={f.sha256}>
                      SHA-256 {shortHash(f.sha256)}
                    </div>
                  </td>
                  <td className="tabular">{formatBytes(f.size)}</td>
                  <td style={{ textAlign: "right" }}>
                    <button className="btn ghost sm" onClick={() => run(api.reveal(f.path))}>
                      Reveal
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          <div className="small faint mono" style={{ overflowWrap: "anywhere" }}>
            {record.folder}
          </div>
        </div>
        <div className="card">
          <div className="card-header">
            <h3>How it was made</h3>
          </div>
          {record.inputs[0] && <ImagePreview path={record.inputs[0]} read={api.readResultFile} />}
          <dl className="kv">
            <dt>Generator</dt>
            <dd>{record.generator_name}</dd>
            <dt>Submitted</dt>
            <dd>{formatTime(record.created_at)}</dd>
            <dt>Finished</dt>
            <dd>{formatTime(record.finished_at)}</dd>
            {record.request.stages.map((s) => (
              <StageRow key={s.kind} kind={STAGE_LABELS[s.kind]} adapter={s.adapter_id} params={s.params} />
            ))}
          </dl>
          <div className="row">
            <button
              className="btn sm danger"
              onClick={() => {
                if (!confirm) return setConfirm(true);
                run(api.forgetResult(record.job_id).then(onForget));
              }}
            >
              {confirm ? "Click again to remove" : "Remove from history"}
            </button>
            <span className="small faint">Files stay on disk.</span>
          </div>
        </div>
      </div>
    </div>
  );
}

function StageRow({ kind, adapter, params }: { kind: string; adapter: string; params: Record<string, unknown> }) {
  const text = Object.entries(params)
    .map(([k, v]) => `${k}=${typeof v === "string" ? v : JSON.stringify(v)}`)
    .join(", ");
  return (
    <>
      <dt>{kind}</dt>
      <dd>
        <span className="mono">{adapter}</span>
        {text && <div className="small faint mono">{text}</div>}
      </dd>
    </>
  );
}
