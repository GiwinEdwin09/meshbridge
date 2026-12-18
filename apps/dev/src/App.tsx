import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { Toasts, useToasts, type LocalInput, type ResultRecord, type StageSpec, type ToastKind } from "@meshbridge/shared";
import { api, errorText, onDevEvent, onResync } from "./api";
import { reducer } from "./state";
import { Composer } from "./pages/Composer";
import { QueuePage } from "./pages/Queue";
import { ResultsPage } from "./pages/Results";
import { ConnectPage } from "./pages/Connect";
import { SettingsPage } from "./pages/Settings";

type Page = "create" | "queue" | "results" | "connect" | "settings";

export type Notify = (kind: ToastKind, text: string) => void;

/** Fills the composer (used by "Re-run"). `n` changes on every request. */
export interface Prefill {
  n: number;
  label: string | null;
  inputs: LocalInput[];
  stages: StageSpec[];
}

export function App() {
  const [snap, dispatch] = useReducer(reducer, null);
  const [page, setPage] = useState<Page>("create");
  const [loadError, setLoadError] = useState<string | null>(null);
  const [toasts, notify, dismiss] = useToasts();
  const [selected, setSelected] = useState<string | null>(null);
  const [prefill, setPrefill] = useState<Prefill | null>(null);
  const [dropped, setDropped] = useState<{ paths: string[]; n: number } | null>(null);
  const [dragging, setDragging] = useState(false);
  const counter = useRef(0);
  const firstLoad = useRef(true);

  const reload = useCallback(() => {
    api
      .snapshot()
      .then((snapshot) => {
        dispatch({ type: "snapshot", snapshot });
        if (firstLoad.current) {
          firstLoad.current = false;
          if (snapshot.settings.connections.length === 0) setPage("connect");
        }
      })
      .catch((e) => setLoadError(errorText(e)));
  }, []);

  useEffect(() => {
    const subs = [
      onDevEvent((event) => {
        dispatch({ type: "event", event });
        if (event.kind === "notice") notify(event.level === "error" ? "err" : "info", event.message);
        if (event.kind === "result") notify("ok", `Saved “${event.record.label ?? "model"}”`);
      }),
      onResync(reload),
      getCurrentWebview().onDragDropEvent((e) => {
        if (e.payload.type === "enter" || e.payload.type === "over") setDragging(true);
        else if (e.payload.type === "leave") setDragging(false);
        else if (e.payload.type === "drop") {
          setDragging(false);
          if (e.payload.paths.length > 0) {
            setDropped({ paths: e.payload.paths, n: ++counter.current });
            setPage("create");
          }
        }
      }),
    ];
    reload();
    return () => subs.forEach((p) => p.then((un) => un()));
  }, [reload, notify]);

  if (!snap) {
    return <div className="page">{loadError ? <div className="banner err">{loadError}</div> : <p className="muted">Starting…</p>}</div>;
  }

  const st = snap.status;
  const dot = st.state === "connected" ? "ok" : st.state === "failed" ? "err" : st.state === "idle" ? "" : "busy";
  const statusText =
    st.state === "connected"
      ? `Connected to ${snap.connection?.name ?? "generator"}`
      : st.state === "connecting"
        ? "Connecting…"
        : st.state === "retrying"
          ? "Reconnecting…"
          : st.state === "failed"
            ? "Not connected"
            : "Not connected";
  const active = snap.jobs.filter((j) => j.state === "queued" || j.state === "running" || j.state === "postprocessing").length;

  const rerun = (r: ResultRecord) => {
    const inputs: LocalInput[] =
      r.inputs.length > 0
        ? r.inputs.map((p) => ({ kind: r.request.inputs[0]?.kind === "multiview" ? "multiview" : "image", path: p, text: null }))
        : r.request.inputs.filter((i) => i.kind === "text").map((i) => ({ kind: "text", path: null, text: i.text }));
    setPrefill({ n: ++counter.current, label: r.label, inputs, stages: r.request.stages });
    setPage("create");
  };

  const nav = (p: Page, label: string, count?: number) => (
    <button className={`nav-item${page === p ? " active" : ""}`} onClick={() => setPage(p)}>
      {label}
      {count ? <span className="count">{count}</span> : null}
    </button>
  );

  return (
    <div className="app">
      <nav className="sidebar">
        <div className="brand">
          <div className="brand-mark" />
          <div>
            meshbridge
            <small>Image to 3D</small>
          </div>
        </div>
        {nav("create", "New model")}
        {nav("queue", "Queue", active)}
        {nav("results", "Results", snap.history.length)}
        {nav("connect", "Generator")}
        {nav("settings", "Settings")}
        <div className="sidebar-footer">
          <button className="nav-item" style={{ width: "100%", padding: "6px 0" }} onClick={() => setPage("connect")}>
            <span className={`dot ${dot}`} />
            <span className="ellipsis">{statusText}</span>
          </button>
        </div>
      </nav>
      <main className="main" style={dragging ? { outline: "3px dashed var(--accent)", outlineOffset: -6 } : undefined}>
        <div style={{ display: page === "create" ? undefined : "none" }}>
          <Composer
            snap={snap}
            notify={notify}
            onSubmitted={() => setPage("queue")}
            goConnect={() => setPage("connect")}
            prefill={prefill}
            dropped={dropped}
          />
        </div>
        {page === "queue" && (
          <QueuePage
            snap={snap}
            notify={notify}
            openResult={(id) => {
              setSelected(id);
              setPage("results");
            }}
          />
        )}
        {page === "results" && <ResultsPage snap={snap} notify={notify} selected={selected} select={setSelected} rerun={rerun} />}
        {page === "connect" && <ConnectPage snap={snap} notify={notify} onPaired={() => setPage("create")} />}
        {page === "settings" && <SettingsPage snap={snap} notify={notify} />}
      </main>
      <Toasts toasts={toasts} onDismiss={dismiss} />
    </div>
  );
}
