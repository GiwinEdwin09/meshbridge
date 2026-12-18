// Small React pieces both apps use. No component library: plain elements + theme.css classes.

import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import type { JobInfo, JobState } from "./generated";
import { formatDuration, formatTime, stateLabel } from "./format";
import { elapsedMs, isActive, jobFraction, STAGE_LABELS, stageTimeline } from "./jobs";

export function StateBadge({ state }: { state: JobState }) {
  return <span className={`badge ${state}`}>{stateLabel(state)}</span>;
}

export function ProgressBar({ value, indeterminate }: { value: number; indeterminate?: boolean }) {
  const pct = Math.round(Math.min(1, Math.max(0, value)) * 1000) / 10;
  return (
    <div
      className={`progress${indeterminate ? " indeterminate" : ""}`}
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={indeterminate ? undefined : pct}
    >
      <div style={{ width: `${pct}%` }} />
    </div>
  );
}

/** One segment per pipeline stage, filled as the job advances. */
export function StageTimeline({ job }: { job: JobInfo }) {
  const stages = stageTimeline(job);
  return (
    <div className="timeline">
      {stages.map((s) => {
        const steps =
          s.status === "active" && job.progress && job.progress.stage_index === s.index && job.progress.total > 0
            ? ` ${job.progress.step}/${job.progress.total}`
            : "";
        return (
          <div key={s.index} className={`tl-stage ${s.status}`} title={`${STAGE_LABELS[s.kind]}: ${s.adapterId}`}>
            <div className="tl-bar">
              <div style={{ width: `${(s.status === "done" ? 1 : s.fraction) * 100}%` }} />
            </div>
            <div className="tl-label">
              <b>{STAGE_LABELS[s.kind]}</b>
              <span className="ellipsis">
                {s.detail ? `${s.detail}${steps}` : s.adapterId}
              </span>
            </div>
          </div>
        );
      })}
    </div>
  );
}

/** Re-renders every `ms` milliseconds; returns the current time. */
export function useNow(ms = 1000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), ms);
    return () => window.clearInterval(t);
  }, [ms]);
  return now;
}

/** A job with its timeline, timing and error. `actions` go top-right. */
export function JobSummary({
  job,
  now,
  actions,
  mine,
  extra,
}: {
  job: JobInfo;
  now: number;
  actions?: ReactNode;
  mine?: boolean;
  extra?: ReactNode;
}) {
  const elapsed = elapsedMs(job, now);
  const message = job.progress?.message;
  return (
    <div className={`job${mine ? " mine" : ""}`}>
      <div className="row">
        <StateBadge state={job.state} />
        <span className="job-title ellipsis" title={job.label ?? job.id}>
          {job.label ?? job.id}
        </span>
        <span className="spacer" />
        {actions}
      </div>
      <div className="job-meta">
        {job.state === "queued" && job.position != null && <span>#{job.position + 1} in queue</span>}
        <span>from {job.client_name ?? job.client_id.slice(0, 8)}</span>
        <span>submitted {formatTime(job.created_at)}</span>
        {elapsed != null && <span className="tabular">{isActive(job.state) ? "running" : "took"} {formatDuration(elapsed)}</span>}
        {isActive(job.state) && <span className="tabular">{Math.round(jobFraction(job) * 100)}%</span>}
      </div>
      <StageTimeline job={job} />
      {message && isActive(job.state) && <div className="small muted ellipsis">{message}</div>}
      {job.error && job.state !== "cancelled" && <div className="small error-text selectable">{job.error}</div>}
      {extra}
    </div>
  );
}

// ---------------------------------------------------------------- toasts

export type ToastKind = "info" | "ok" | "err";

export interface Toast {
  id: number;
  kind: ToastKind;
  text: string;
}

/** A tiny notification queue. Errors stay until dismissed; the rest fade after a few seconds. */
export function useToasts(): [Toast[], (kind: ToastKind, text: string) => void, (id: number) => void] {
  const [toasts, setToasts] = useState<Toast[]>([]);
  const next = useRef(1);
  const dismiss = useCallback((id: number) => setToasts((t) => t.filter((x) => x.id !== id)), []);
  const push = useCallback(
    (kind: ToastKind, text: string) => {
      const id = next.current++;
      setToasts((t) => [...t.filter((x) => x.text !== text), { id, kind, text }].slice(-5));
      if (kind !== "err") window.setTimeout(() => dismiss(id), 4000);
    },
    [dismiss],
  );
  return [toasts, push, dismiss];
}

export function Toasts({ toasts, onDismiss }: { toasts: Toast[]; onDismiss: (id: number) => void }) {
  return (
    <div className="toasts" aria-live="polite">
      {toasts.map((t) => (
        <div key={t.id} className={`toast ${t.kind}`}>
          <span className="selectable" style={{ flex: 1 }}>
            {t.text}
          </span>
          <button className="btn ghost sm icon" onClick={() => onDismiss(t.id)} aria-label="Dismiss">
            ×
          </button>
        </div>
      ))}
    </div>
  );
}

// ---------------------------------------------------------------- theme

export type ThemePreference = "system" | "light" | "dark";

const THEME_KEY = "meshbridge.theme";

export function loadTheme(): ThemePreference {
  const v = localStorage.getItem(THEME_KEY);
  return v === "light" || v === "dark" ? v : "system";
}

export function applyTheme(pref: ThemePreference) {
  if (pref === "system") document.documentElement.removeAttribute("data-theme");
  else document.documentElement.setAttribute("data-theme", pref);
  localStorage.setItem(THEME_KEY, pref);
  window.dispatchEvent(new Event("meshbridge-theme"));
}

/** True when the dark palette is showing (explicitly or by system preference). */
export function useDarkMode(): boolean {
  const query = typeof window.matchMedia === "function" ? window.matchMedia("(prefers-color-scheme: dark)") : null;
  const read = () => {
    const attr = document.documentElement.getAttribute("data-theme");
    return attr ? attr === "dark" : !!query?.matches;
  };
  const [dark, setDark] = useState(read);
  useEffect(() => {
    const update = () => setDark(read());
    query?.addEventListener?.("change", update);
    window.addEventListener("meshbridge-theme", update);
    return () => {
      query?.removeEventListener?.("change", update);
      window.removeEventListener("meshbridge-theme", update);
    };
  }, []);
  return dark;
}

export function ThemeSelect() {
  const [pref, setPref] = useState<ThemePreference>(loadTheme);
  return (
    <label className="field">
      <span>Appearance</span>
      <select
        className="select"
        value={pref}
        onChange={(e) => {
          const p = e.target.value as ThemePreference;
          setPref(p);
          applyTheme(p);
        }}
      >
        <option value="system">Match system</option>
        <option value="light">Light</option>
        <option value="dark">Dark</option>
      </select>
    </label>
  );
}

/** Reads a CSS custom property from the root element (for charts and the 3D viewer). */
export function cssVar(name: string, fallback = "#888"): string {
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || fallback;
}
