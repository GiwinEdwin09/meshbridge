import { useState } from "react";
import { ProgressBar, type AdapterInfo, type AdapterSetup, type GeneratorSnapshot, type LogLine } from "@meshbridge/shared";
import { api, errorText } from "../api";
import type { Notify } from "../App";
import { LogView } from "../LogView";

export type SetupPanelKind = "install" | "uninstall" | null;

/** Install, Reinstall, Uninstall and Cancel for an adapter with its own environment. */
export function SetupButtons({
  info,
  setup,
  otherBusy,
  onOpen,
  notify,
}: {
  info: AdapterInfo;
  setup: AdapterSetup;
  /** Another adapter is being installed or removed. */
  otherBusy: boolean;
  onOpen: (panel: SetupPanelKind) => void;
  notify: Notify;
}) {
  if (setup.state === "removing") return null;
  if (setup.state === "installing") {
    return (
      <button className="btn sm" onClick={() => api.cancelInstall(info.id).catch((e) => notify("err", errorText(e)))}>
        Cancel install
      </button>
    );
  }
  const again = setup.state === "ready" || setup.state === "outdated";
  const why = otherBusy ? "Another adapter is being installed or removed" : undefined;
  return (
    <div className="row wrap">
      <button
        className={`btn sm${setup.state === "ready" ? "" : " primary"}`}
        disabled={otherBusy || !!setup.blocked}
        title={setup.blocked ?? why}
        onClick={() => onOpen("install")}
      >
        {again ? "Reinstall" : "Install"}
      </button>
      {setup.removable && (
        <button className="btn sm" disabled={otherBusy} title={why} onClick={() => onOpen("uninstall")}>
          Uninstall
        </button>
      )}
    </div>
  );
}

/** What's shown under the adapter: the question before starting, then progress, log or error. */
export function SetupPanel({
  snap,
  info,
  setup,
  panel,
  onClose,
  notify,
}: {
  snap: GeneratorSnapshot;
  info: AdapterInfo;
  setup: AdapterSetup;
  panel: SetupPanelKind;
  onClose: () => void;
  notify: Notify;
}) {
  const [accepted, setAccepted] = useState(false);
  const [starting, setStarting] = useState(false);
  const start = (command: Promise<void>) => {
    setStarting(true);
    command
      .then(onClose)
      .catch((e) => notify("err", errorText(e)))
      .finally(() => {
        setStarting(false);
        setAccepted(false);
      });
  };
  const busy = setup.state === "installing" || setup.state === "removing";

  if (!busy && panel === "install") {
    const size = sizeText(setup);
    return (
      <div className="col" style={{ gap: 8 }}>
        <b>{setup.state === "ready" ? `Install ${info.name} again?` : `Install ${info.name}?`}</b>
        {size && <span className="small">{size}</span>}
        <span className="small muted">Everything goes into the generator's data folder. Uninstall removes it again.</span>
        {setup.license && (
          <>
            {setup.license_note && <div className="banner warn small">{setup.license_note}</div>}
            <label className="check small">
              <input type="checkbox" checked={accepted} onChange={(e) => setAccepted(e.target.checked)} />I have read and accept the {setup.license}
            </label>
            {setup.license_url && (
              <div>
                <button className="btn sm" onClick={() => api.openLicense(info.id).catch((e) => notify("err", errorText(e)))}>
                  Read the licence
                </button>{" "}
                <span className="mono small faint selectable">{setup.license_url}</span>
              </div>
            )}
          </>
        )}
        <div className="row">
          <button
            className="btn primary sm"
            disabled={starting || (!!setup.license && !accepted)}
            onClick={() => start(api.installAdapter(info.id, accepted))}
          >
            {setup.state === "ready" ? "Reinstall" : "Install"}
          </button>
          <button className="btn sm" onClick={onClose}>
            Not now
          </button>
        </div>
      </div>
    );
  }
  if (!busy && panel === "uninstall") {
    return (
      <div className="col" style={{ gap: 8 }}>
        <b>Uninstall {info.name}?</b>
        <span className="small">
          This deletes its environment and downloaded model files
          {setup.disk_gb != null ? ` (about ${setup.disk_gb} GB)` : ""}. To use it again, you'd have to download them again.
        </span>
        <div className="row">
          <button className="btn danger sm" disabled={starting} onClick={() => start(api.uninstallAdapter(info.id))}>
            Uninstall
          </button>
          <button className="btn sm" onClick={onClose}>
            Keep it
          </button>
        </div>
      </div>
    );
  }

  const step = setup.step;
  return (
    <div className="col" style={{ gap: 8 }}>
      {setup.state === "removing" && <span>Deleting files…</span>}
      {setup.state === "installing" && (
        <>
          <span>
            {step ? `Step ${step.index} of ${step.total}: ${step.title}` : "Starting…"}
            {step?.message && <span className="muted"> · {step.message}</span>}
          </span>
          <ProgressBar value={step?.fraction ?? 0} indeterminate={step?.fraction == null} />
        </>
      )}
      {setup.error && !busy && <div className="banner err small selectable" style={{ whiteSpace: "pre-wrap" }}>{setup.error}</div>}
      <LogView lines={installLog(snap.logs, info.id)} showSource={false} />
    </div>
  );
}

/** True while there is something to show without the user asking for it. */
export function needsPanel(setup: AdapterSetup): boolean {
  return setup.state === "installing" || setup.state === "removing" || !!setup.error;
}

export function installLog(logs: LogLine[], adapterId: string): LogLine[] {
  return logs.filter((l) => l.source === `install:${adapterId}`);
}

export function sizeText(setup: AdapterSetup): string | null {
  const parts = [
    setup.download_gb != null ? `downloads about ${setup.download_gb} GB` : null,
    setup.disk_gb != null ? `needs about ${setup.disk_gb} GB of disk space` : null,
  ].filter(Boolean);
  if (parts.length === 0) return null;
  const text = parts.join(" and ");
  return `${text[0].toUpperCase()}${text.slice(1)}.`;
}
