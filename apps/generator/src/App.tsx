import { useCallback, useEffect, useReducer, useState } from "react";
import { Toasts, useToasts, type ToastKind } from "@meshbridge/shared";
import { api, errorText, onGeneratorEvent, onResync } from "./api";
import { reducer } from "./state";
import { Dashboard } from "./pages/Dashboard";
import { AdaptersPage } from "./pages/Adapters";
import { SettingsPage } from "./pages/Settings";

type Page = "dashboard" | "adapters" | "settings";

export type Notify = (kind: ToastKind, text: string) => void;

export function App() {
  const [snap, dispatch] = useReducer(reducer, null);
  const [page, setPage] = useState<Page>("dashboard");
  const [loadError, setLoadError] = useState<string | null>(null);
  const [toasts, notify, dismiss] = useToasts();

  const reload = useCallback(() => {
    api
      .snapshot()
      .then((snapshot) => dispatch({ type: "snapshot", snapshot }))
      .catch((e) => setLoadError(errorText(e)));
  }, []);

  useEffect(() => {
    // Listen first, then load, so nothing that happens in between is lost.
    const subs = [onGeneratorEvent((event) => dispatch({ type: "event", event })), onResync(reload)];
    reload();
    return () => subs.forEach((p) => p.then((un) => un()));
  }, [reload]);

  if (!snap) {
    return (
      <div className="page">
        {loadError ? <div className="banner err">Couldn't start the generator: {loadError}</div> : <p className="muted">Starting…</p>}
      </div>
    );
  }

  const active = snap.jobs.filter((j) => j.state === "running" || j.state === "postprocessing").length;
  const queued = snap.jobs.filter((j) => j.state === "queued").length;
  const broken = snap.adapters.filter((a) => !a.info || !a.info.available).length;
  const serverOk = !snap.server.error;

  return (
    <div className="app">
      <nav className="sidebar">
        <div className="brand">
          <div className="brand-mark" />
          <div>
            meshbridge
            <small>Generator</small>
          </div>
        </div>
        <button className={`nav-item${page === "dashboard" ? " active" : ""}`} onClick={() => setPage("dashboard")}>
          Dashboard
          {active + queued > 0 && <span className="count">{active + queued}</span>}
        </button>
        <button className={`nav-item${page === "adapters" ? " active" : ""}`} onClick={() => setPage("adapters")}>
          Adapters
          {broken > 0 && <span className="count">{broken} unavailable</span>}
        </button>
        <button className={`nav-item${page === "settings" ? " active" : ""}`} onClick={() => setPage("settings")}>
          Settings
        </button>
        <div className="sidebar-footer col" style={{ gap: 4 }}>
          <div className="row">
            <span className={`dot ${serverOk ? "ok" : "err"}`} />
            <span>{serverOk ? `Port ${snap.server.port}` : "Server stopped"}</span>
          </div>
          <div className="row">
            <span className={`dot ${snap.clients.length > 0 ? "ok" : ""}`} />
            <span>
              {snap.clients.length} dev app{snap.clients.length === 1 ? "" : "s"} connected
            </span>
          </div>
          <div>v{snap.version} · protocol {snap.protocol_version}</div>
        </div>
      </nav>
      <main className="main">
        {page === "dashboard" && <Dashboard snap={snap} notify={notify} />}
        {page === "adapters" && <AdaptersPage snap={snap} notify={notify} />}
        {page === "settings" && <SettingsPage snap={snap} notify={notify} />}
      </main>
      <Toasts toasts={toasts} onDismiss={dismiss} />
    </div>
  );
}
