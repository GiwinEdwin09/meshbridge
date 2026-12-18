import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { ThemeSelect, type DevSnapshot } from "@meshbridge/shared";
import { api, errorText } from "../api";
import type { Notify } from "../App";

export function SettingsPage({ snap, notify }: { snap: DevSnapshot; notify: Notify }) {
  const [name, setName] = useState(snap.settings.client_name);
  const [outputDir, setOutputDir] = useState(snap.settings.output_dir ?? "");
  const [error, setError] = useState<string | null>(null);
  const dirty = name !== snap.settings.client_name || (outputDir || null) !== (snap.settings.output_dir || null);

  useEffect(() => {
    setName(snap.settings.client_name);
    setOutputDir(snap.settings.output_dir ?? "");
  }, [snap.settings.client_name, snap.settings.output_dir]);

  const save = () => {
    setError(null);
    api
      .updateSettings(name, outputDir.trim() || null)
      .then(() => notify("ok", "Settings saved"))
      .catch((e) => setError(errorText(e)));
  };
  const browse = async () => {
    const dir = await open({ directory: true, multiple: false });
    if (typeof dir === "string") setOutputDir(dir);
  };

  return (
    <div className="page">
      <div className="page-header">
        <h1>Settings</h1>
      </div>
      <div className="card">
        <div className="form-grid" style={{ gridTemplateColumns: "minmax(0, 1fr)" }}>
          <label className="field">
            <span>Name shown on the generator</span>
            <input className="input" value={name} onChange={(e) => setName(e.target.value)} />
          </label>
          <label className="field">
            <span>Save results in</span>
            <div className="row">
              <input className="input" style={{ flex: 1 }} placeholder={snap.output_dir} value={outputDir} onChange={(e) => setOutputDir(e.target.value)} />
              <button className="btn" onClick={browse}>
                Browse…
              </button>
              {outputDir && (
                <button className="btn ghost" onClick={() => setOutputDir("")}>
                  Use default
                </button>
              )}
            </div>
            <span className="help">Each result gets its own folder with the model files and a copy of the input.</span>
          </label>
        </div>
        {error && <div className="banner err">{error}</div>}
        <div className="row">
          <button className="btn primary" disabled={!dirty} onClick={save}>
            Save
          </button>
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
            <dd>{snap.app_version}</dd>
            <dt>Protocol</dt>
            <dd>{snap.protocol_version}</dd>
            <dt>App id</dt>
            <dd className="mono small">{snap.settings.client_id}</dd>
            <dt>Tokens</dt>
            <dd className="small">Kept in the system keychain, never in files.</dd>
          </dl>
        </div>
      </div>
    </div>
  );
}
