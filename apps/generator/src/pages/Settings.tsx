import { useEffect, useState, type ChangeEvent } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { formatTime, ThemeSelect, type GeneratorSettings, type GeneratorSnapshot } from "@meshbridge/shared";
import { api, errorText } from "../api";
import type { Notify } from "../App";

export function SettingsPage({ snap, notify }: { snap: GeneratorSnapshot; notify: Notify }) {
  const [form, setForm] = useState<GeneratorSettings>(snap.settings);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirmRevoke, setConfirmRevoke] = useState(false);
  const dirty = JSON.stringify(form) !== JSON.stringify(snap.settings);

  // Follow changes saved elsewhere while the form is untouched.
  useEffect(() => {
    if (!dirty) setForm(snap.settings);
  }, [snap.settings]);

  const set = <K extends keyof GeneratorSettings>(key: K, value: GeneratorSettings[K]) => setForm((f) => ({ ...f, [key]: value }));
  const num = (key: "port" | "max_concurrent" | "retention_hours" | "cancel_grace_secs") => (e: ChangeEvent<HTMLInputElement>) =>
    set(key, e.target.value === "" ? 0 : Math.trunc(Number(e.target.value)));
  const optional = (v: string) => (v.trim() === "" ? null : v);

  const pick = async (key: "python_path" | "blender_path" | "data_dir", directory: boolean) => {
    const chosen = await open({ directory, multiple: false });
    if (typeof chosen === "string") set(key, chosen);
  };

  const save = () => {
    setSaving(true);
    setError(null);
    const dataDirChanged = (form.data_dir ?? "") !== (snap.settings.data_dir ?? "");
    api
      .updateSettings(form)
      .then((saved) => {
        setForm(saved);
        notify("ok", dataDirChanged ? "Saved. The new data folder is used after a restart." : "Settings saved");
      })
      .catch((e) => setError(errorText(e)))
      .finally(() => setSaving(false));
  };

  const revoke = () => {
    if (!confirmRevoke) {
      setConfirmRevoke(true);
      window.setTimeout(() => setConfirmRevoke(false), 5000);
      return;
    }
    setConfirmRevoke(false);
    api
      .revokeAll()
      .then((n) => notify("ok", `Revoked ${n} pairing${n === 1 ? "" : "s"}. Dev apps must pair again.`))
      .catch((e) => notify("err", errorText(e)));
  };

  return (
    <div className="page">
      <div className="page-header">
        <h1>Settings</h1>
      </div>

      <div className="card">
        <div className="card-header">
          <h2>Generator</h2>
        </div>
        <div className="form-grid">
          <label className="field">
            <span>Name shown to dev apps</span>
            <input className="input" value={form.name} onChange={(e) => set("name", e.target.value)} />
          </label>
          <label className="field">
            <span>Port</span>
            <input className="input" type="number" min={1} max={65535} value={form.port || ""} onChange={num("port")} />
            <span className="help">Default 47800. Allow it through the firewall.</span>
          </label>
          <label className="field">
            <span>Jobs at once</span>
            <input className="input" type="number" min={1} max={16} value={form.max_concurrent || ""} onChange={num("max_concurrent")} />
            <span className="help">1 is right for a single GPU.</span>
          </label>
          <label className="field">
            <span>Keep output files (hours)</span>
            <input className="input" type="number" min={1} value={form.retention_hours || ""} onChange={num("retention_hours")} />
          </label>
          <label className="field">
            <span>Cancel grace period (seconds)</span>
            <input className="input" type="number" min={0} max={300} value={form.cancel_grace_secs} onChange={num("cancel_grace_secs")} />
            <span className="help">Then the job's processes are killed.</span>
          </label>
          <label className="field" style={{ justifyContent: "center" }}>
            <span>&nbsp;</span>
            <span className="check" style={{ color: "var(--fg)", fontWeight: 400 }}>
              <input type="checkbox" checked={form.keep_awake} onChange={(e) => set("keep_awake", e.target.checked)} />
              Keep the computer awake while jobs run
            </span>
          </label>
        </div>
        <div className="form-grid" style={{ gridTemplateColumns: "minmax(0, 1fr)" }}>
          <PathField label="Python for adapters" placeholder="Detected automatically" value={form.python_path} onChange={(v) => set("python_path", optional(v))} onBrowse={() => pick("python_path", false)} help={snap.machine.python ? `Now using ${snap.machine.python.path} (${snap.machine.python.version})` : (snap.machine.python_note ?? undefined)} />
          <PathField label="Blender" placeholder="Detected automatically" value={form.blender_path} onChange={(v) => set("blender_path", optional(v))} onBrowse={() => pick("blender_path", false)} help={snap.machine.blender ? `Found: ${snap.machine.blender.path} (${snap.machine.blender.version})` : `${snap.machine.blender_note ?? "Not found."} Only some adapters need it.`} />
          <PathField label="Data folder (queue and job files)" placeholder={snap.data_dir} value={form.data_dir} onChange={(v) => set("data_dir", optional(v))} onBrowse={() => pick("data_dir", true)} help="Takes effect after restarting the app." />
        </div>
        {error && <div className="banner err">{error}</div>}
        <div className="row">
          <button className="btn primary" disabled={!dirty || saving} onClick={save}>
            {saving ? "Saving…" : "Save"}
          </button>
          <button className="btn" disabled={!dirty || saving} onClick={() => setForm(snap.settings)}>
            Discard changes
          </button>
          <span className="spacer" />
          <button className="btn ghost" onClick={() => api.openFolder("data").catch((e) => notify("err", errorText(e)))}>
            Open data folder
          </button>
        </div>
      </div>

      <div className="card">
        <div className="card-header">
          <h2>Paired dev apps</h2>
          <span className="spacer" />
          <span className="mono">{snap.pairing.code}</span>
          <button className="btn sm" onClick={() => api.newPairingCode().catch((e) => notify("err", errorText(e)))}>
            New code
          </button>
        </div>
        {snap.pairing.paired.length === 0 ? (
          <p className="muted">No dev app is paired yet.</p>
        ) : (
          <table className="table">
            <thead>
              <tr>
                <th>App</th>
                <th>Paired</th>
                <th>Last used</th>
              </tr>
            </thead>
            <tbody>
              {snap.pairing.paired.map((p) => (
                <tr key={p.client_id + p.created_at}>
                  <td>
                    {p.client_name ?? "Unnamed"} <span className="mono faint">{p.client_id.slice(0, 8)}</span>
                  </td>
                  <td>{formatTime(p.created_at)}</td>
                  <td>{formatTime(p.last_used_at)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        <div className="row">
          <button className="btn danger" disabled={snap.pairing.paired.length === 0} onClick={revoke}>
            {confirmRevoke ? "Click again to revoke all" : "Revoke all"}
          </button>
          <span className="muted small">Disconnects every dev app; each must pair again with a new code.</span>
        </div>
      </div>

      <div className="grid-2">
        <div className="card">
          <div className="card-header">
            <h2>Appearance</h2>
          </div>
          <ThemeSelect />
        </div>
        <div className="card">
          <div className="card-header">
            <h2>About</h2>
          </div>
          <dl className="kv">
            <dt>Version</dt>
            <dd>{snap.version}</dd>
            <dt>Protocol</dt>
            <dd>{snap.protocol_version}</dd>
            <dt>Generator id</dt>
            <dd className="mono small">{snap.generator_id}</dd>
            <dt>Data folder</dt>
            <dd className="mono small">{snap.data_dir}</dd>
          </dl>
        </div>
      </div>
    </div>
  );
}

function PathField({
  label,
  value,
  placeholder,
  help,
  onChange,
  onBrowse,
}: {
  label: string;
  value: string | null;
  placeholder?: string;
  help?: string;
  onChange: (v: string) => void;
  onBrowse: () => void;
}) {
  return (
    <label className="field">
      <span>{label}</span>
      <div className="row">
        <input className="input" style={{ flex: 1 }} value={value ?? ""} placeholder={placeholder} onChange={(e) => onChange(e.target.value)} />
        <button className="btn" type="button" onClick={onBrowse}>
          Browse…
        </button>
        {value && (
          <button className="btn ghost" type="button" onClick={() => onChange("")}>
            Reset
          </button>
        )}
      </div>
      {help && <span className="help">{help}</span>}
    </label>
  );
}
