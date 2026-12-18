import { useEffect, useState } from "react";
import { formatTime, useNow, type DevSnapshot } from "@meshbridge/shared";
import { api, errorText } from "../api";
import type { Notify } from "../App";

export function ConnectPage({ snap, notify, onPaired }: { snap: DevSnapshot; notify: Notify; onPaired: () => void }) {
  const now = useNow(1000);
  const last = snap.connection;
  const [address, setAddress] = useState(last ? (last.port === 47800 ? last.host : `${last.host.includes(":") ? `[${last.host}]` : last.host}:${last.port}`) : "");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const status = snap.status;

  useEffect(() => {
    if (!address && last) setAddress(last.port === 47800 ? last.host : `${last.host}:${last.port}`);
  }, [last?.id]);

  const pair = () => {
    setBusy(true);
    setError(null);
    api
      .pair(address, code)
      .then((c) => {
        notify("ok", `Paired with ${c.name}`);
        setCode("");
        onPaired();
      })
      .catch((e) => setError(errorText(e)))
      .finally(() => setBusy(false));
  };
  const run = (p: Promise<unknown>) => p.catch((e) => notify("err", errorText(e)));

  return (
    <div className="page">
      <div className="page-header">
        <h1>Generator</h1>
      </div>

      {last && (
        <div className="card">
          <div className="card-header">
            <h2>{last.name}</h2>
            <span className="sub mono">
              {last.host}:{last.port}
            </span>
            <span className="spacer" />
            {status.state === "connected" || status.state === "connecting" || status.state === "retrying" ? (
              <button className="btn" onClick={() => run(api.disconnect())}>
                Disconnect
              </button>
            ) : (
              <button className="btn primary" onClick={() => run(api.connect(last.id))}>
                Connect
              </button>
            )}
          </div>
          {status.state === "connected" && (
            <div className="banner ok">
              Connected · generator v{status.generator_version} · protocol {status.protocol_version}
            </div>
          )}
          {status.state === "connecting" && <div className="banner info">Connecting…</div>}
          {status.state === "retrying" && (
            <div className="banner warn">
              <div className="col" style={{ flex: 1, gap: 2 }}>
                <span className="selectable">{status.error}</span>
                <span className="small muted">
                  Trying again in {Math.max(0, Math.ceil((status.retry_at - now) / 1000))} s (attempt {status.attempt}).
                </span>
              </div>
              <button className="btn sm" onClick={() => run(api.retryNow())}>
                Retry now
              </button>
            </div>
          )}
          {status.state === "failed" && (
            <div className="banner err">
              <div className="col" style={{ flex: 1, gap: 2 }}>
                <b>
                  {status.code === "protocol_mismatch"
                    ? "The apps' versions don't match"
                    : status.code === "unauthorized"
                      ? "The generator no longer accepts this app"
                      : "Can't connect"}
                </b>
                <span className="selectable">{status.error}</span>
                {status.code === "unauthorized" && <span className="small">Get a new pairing code from the generator and pair again below.</span>}
              </div>
            </div>
          )}
        </div>
      )}

      <div className="card">
        <div className="card-header">
          <h2>{last ? "Pair with a generator" : "Pair with your generator"}</h2>
        </div>
        <p className="muted small">
          Open the generator app on the GPU machine. Its dashboard shows the address and a 6-digit pairing code. If both apps run on this
          computer, use <span className="mono">127.0.0.1</span>.
        </p>
        <div className="form-grid">
          <label className="field">
            <span>Address</span>
            <input className="input" placeholder="192.168.1.20 or my-pc.local" value={address} onChange={(e) => setAddress(e.target.value)} />
            <span className="help">Add :port if it isn't 47800.</span>
          </label>
          <label className="field">
            <span>Pairing code</span>
            <input
              className="input mono"
              inputMode="numeric"
              placeholder="123456"
              maxLength={9}
              value={code}
              onChange={(e) => setCode(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && address && code && pair()}
            />
          </label>
        </div>
        {error && <div className="banner err selectable">{error}</div>}
        <div className="row">
          <button className="btn primary" disabled={busy || !address.trim() || !code.trim()} onClick={pair}>
            {busy ? "Pairing…" : "Pair and connect"}
          </button>
        </div>
      </div>

      {snap.settings.connections.length > 0 && (
        <div className="card flush">
          <div className="card-header">
            <h2>Paired generators</h2>
          </div>
          <div className="list">
            {snap.settings.connections.map((c) => (
              <div key={c.id} className="list-item">
                <div className="row">
                  <b>{c.name}</b>
                  <span className="mono small muted">
                    {c.host}:{c.port}
                  </span>
                  {snap.connection?.id === c.id && <span className="badge info">selected</span>}
                  <span className="spacer" />
                  <span className="small faint">paired {formatTime(c.paired_at)}</span>
                  {snap.connection?.id !== c.id && (
                    <button className="btn sm" onClick={() => run(api.connect(c.id))}>
                      Connect
                    </button>
                  )}
                  <button className="btn sm danger" title="Delete the token and forget this generator" onClick={() => run(api.forgetConnection(c.id))}>
                    Forget
                  </button>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      <div className="card">
        <div className="card-header">
          <h3>If it doesn't connect</h3>
        </div>
        <ul className="small muted" style={{ margin: 0, paddingLeft: 18 }}>
          <li>Both machines must be on the same network (or the same Tailscale network).</li>
          <li>On Windows, allow “meshbridge Generator” through the firewall for private networks (it asks on first start).</li>
          <li>On macOS, allow meshbridge to find devices on your local network (System Settings → Privacy &amp; Security → Local Network).</li>
          <li>The generator's port is 47800 unless changed in its settings.</li>
        </ul>
      </div>
    </div>
  );
}
