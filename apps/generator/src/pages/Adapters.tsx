import { useState } from "react";
import { formatBytes, STAGE_LABELS, type AdapterStatus, type GeneratorSnapshot } from "@meshbridge/shared";
import { api, errorText } from "../api";
import type { Notify } from "../App";
import { needsPanel, SetupButtons, SetupPanel, type SetupPanelKind } from "./AdapterSetup";

export function AdaptersPage({ snap, notify }: { snap: GeneratorSnapshot; notify: Notify }) {
  const [busy, setBusy] = useState(false);
  const m = snap.machine;
  const rescan = () => {
    setBusy(true);
    api
      .rescanAdapters()
      .then(() => notify("ok", "Adapter folders rescanned"))
      .catch((e) => notify("err", errorText(e)))
      .finally(() => setBusy(false));
  };
  const sorted = [...snap.adapters].sort((a, b) => order(a) - order(b) || (a.info?.id ?? a.dir).localeCompare(b.info?.id ?? b.dir));

  return (
    <div className="page">
      <div className="page-header">
        <h1>Adapters</h1>
        <span className="sub">Each model is an adapter folder with an adapter.toml</span>
        <span className="spacer" />
        <button className="btn" disabled={busy} onClick={rescan}>
          {busy ? "Rescanning…" : "Rescan"}
        </button>
      </div>

      <div className="grid-2">
        <div className="card">
          <div className="card-header">
            <h2>Folders</h2>
          </div>
          <dl className="kv">
            <dt>Your adapters</dt>
            <dd>
              <div className="mono small">{snap.adapter_folders.user}</div>
              <button className="btn sm" style={{ marginTop: 4 }} onClick={() => api.openFolder("user_adapters").catch((e) => notify("err", errorText(e)))}>
                Open
              </button>
            </dd>
            <dt>Bundled</dt>
            <dd>
              <div className="mono small">{snap.adapter_folders.bundled ?? "–"}</div>
              {snap.adapter_folders.bundled && (
                <button className="btn sm" style={{ marginTop: 4 }} onClick={() => api.openFolder("bundled_adapters").catch((e) => notify("err", errorText(e)))}>
                  Open
                </button>
              )}
            </dd>
          </dl>
          <p className="muted small">
            To add a model, copy its adapter folder into “Your adapters” and press Rescan. A user adapter with the same id as a bundled one
            replaces it.
          </p>
        </div>
        <div className="card">
          <div className="card-header">
            <h2>What this machine can run</h2>
            <span className="sub">{m.os}</span>
          </div>
          <dl className="kv">
            <dt>GPU</dt>
            <dd>
              {m.gpus.length > 0
                ? m.gpus.map((g, i) => (
                    <div key={i}>
                      {g.name} · {formatBytes(g.vram_total)} VRAM
                    </div>
                  ))
                : `No NVIDIA GPU detected${m.gpu_note ? ` (${m.gpu_note})` : ""}`}
            </dd>
            <dt>Python</dt>
            <dd>
              {m.python ? (
                <>
                  {m.python.version} <span className="mono small faint">{m.python.path}</span>
                </>
              ) : (
                <span className="error-text">{m.python_note ?? "Not found"}</span>
              )}
            </dd>
            <dt>Blender</dt>
            <dd>
              {m.blender ? (
                <>
                  {m.blender.version} <span className="mono small faint">{m.blender.path}</span>
                </>
              ) : (
                <span className="faint">{m.blender_note ?? "Not found"} Only some adapters need it.</span>
              )}
            </dd>
          </dl>
        </div>
      </div>

      <div className="card flush">
        <div className="card-header">
          <h2>All adapters</h2>
          <span className="sub">{snap.adapters.filter((a) => a.info?.available).length} ready</span>
        </div>
        <table className="table">
          <thead>
            <tr>
              <th>Adapter</th>
              <th>Stage</th>
              <th>Takes → makes</th>
              <th>Needs</th>
              <th>Status</th>
            </tr>
          </thead>
          <tbody>
            {sorted.map((a) => (
              <AdapterRow key={a.dir} status={a} snap={snap} notify={notify} />
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function order(a: AdapterStatus): number {
  if (!a.info) return 3;
  return a.info.available ? ["generate", "refine", "texture", "postprocess"].indexOf(a.info.kind) : 2 + 0.5;
}

function AdapterRow({ status, snap, notify }: { status: AdapterStatus; snap: GeneratorSnapshot; notify: Notify }) {
  const [open, setOpen] = useState(false);
  const [panel, setPanel] = useState<SetupPanelKind>(null);
  const info = status.info;
  if (!info) {
    return (
      <tr className="unavailable">
        <td>
          <div className="mono small">{status.dir}</div>
        </td>
        <td colSpan={3}>–</td>
        <td>
          <span className="badge err">invalid</span>
          {status.errors.map((e, i) => (
            <div key={i} className="small error-text">
              {e}
            </div>
          ))}
        </td>
      </tr>
    );
  }
  const setup = status.setup;
  const busy = (a: AdapterStatus) => a.setup?.state === "installing" || a.setup?.state === "removing";
  const req = info.requirements;
  const needs = [
    req.gpu === "cuda" ? "NVIDIA GPU (CUDA)" : req.gpu === "any" ? "GPU optional" : "CPU only",
    req.min_vram_gb ? `${req.min_vram_gb} GB VRAM` : null,
    req.os.length > 0 ? req.os.join(", ") : null,
  ].filter(Boolean);
  return (
    <>
      <tr className={info.available ? "" : "unavailable"}>
        <td>
          <div className="row">
            <button className="btn ghost sm icon" onClick={() => setOpen(!open)} aria-label="Show parameters">
              {open ? "▾" : "▸"}
            </button>
            <div className="col" style={{ gap: 0 }}>
              <b>{info.name}</b>
              <span className="mono small faint">
                {info.id} · v{info.version} · {info.source}
              </span>
            </div>
          </div>
        </td>
        <td>{STAGE_LABELS[info.kind]}</td>
        <td>
          {info.inputs.join(", ")} → {info.outputs.join(", ")}
        </td>
        <td>{needs.join(" · ")}</td>
        <td>
          {info.available ? <span className="badge ok">ready</span> : <span className="badge warn">unavailable</span>}
          {info.unavailable_reason && <div className="small">{info.unavailable_reason}</div>}
          {status.notes.map((n, i) => (
            <div key={i} className="small faint">
              {n}
            </div>
          ))}
          {setup && (
            <div style={{ marginTop: 6 }}>
              <SetupButtons info={info} setup={setup} otherBusy={snap.adapters.some((a) => a !== status && busy(a))} onOpen={setPanel} notify={notify} />
            </div>
          )}
        </td>
      </tr>
      {setup && (panel || needsPanel(setup)) && (
        <tr>
          <td colSpan={5}>
            <SetupPanel snap={snap} info={info} setup={setup} panel={panel} onClose={() => setPanel(null)} notify={notify} />
          </td>
        </tr>
      )}
      {open && (
        <tr>
          <td colSpan={5}>
            {info.description && <p className="small muted" style={{ marginBottom: 6 }}>{info.description}</p>}
            {info.params.length === 0 ? (
              <span className="small faint">No parameters.</span>
            ) : (
              <table className="table">
                <thead>
                  <tr>
                    <th>Parameter</th>
                    <th>Type</th>
                    <th>Default</th>
                    <th>Allowed</th>
                  </tr>
                </thead>
                <tbody>
                  {info.params.map((p) => (
                    <tr key={p.key}>
                      <td>
                        {p.label} <span className="mono faint">{p.key}</span>
                        {p.help && <div className="small faint">{p.help}</div>}
                      </td>
                      <td>{p.type}</td>
                      <td className="mono">{JSON.stringify(p.default)}</td>
                      <td className="small">
                        {p.type === "enum"
                          ? p.options.map((o) => String(o)).join(", ")
                          : p.min != null || p.max != null
                            ? `${p.min ?? "…"} – ${p.max ?? "…"}`
                            : "–"}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </td>
        </tr>
      )}
    </>
  );
}
