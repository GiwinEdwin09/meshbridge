import { useEffect, useMemo, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  baseName,
  extension,
  mergeParams,
  STAGE_LABELS,
  validateParams,
  type AdapterInfo,
  type DevSnapshot,
  type InputKind,
  type LocalInput,
  type ParamValues,
  type StageKind,
  type StageSpec,
} from "@meshbridge/shared";
import { api, errorText } from "../api";
import type { Notify, Prefill } from "../App";
import { ParamsForm } from "../components/ParamsForm";

const KINDS: StageKind[] = ["generate", "refine", "texture", "postprocess"];
const IMAGE_EXTENSIONS = ["png", "jpg", "jpeg", "webp", "bmp", "gif"];
const SAVED_KEY = "meshbridge.composer";
const MAX_VIEWS = 6;

type Choice = Record<StageKind, string | null>;

interface Saved {
  choice: Choice;
  params: Record<string, ParamValues>;
}

function loadSaved(): Saved {
  const empty: Saved = { choice: { generate: null, refine: null, texture: null, postprocess: null }, params: {} };
  try {
    const v = JSON.parse(localStorage.getItem(SAVED_KEY) ?? "null");
    if (v && typeof v === "object" && v.choice && v.params) return { choice: { ...empty.choice, ...v.choice }, params: v.params };
  } catch {
    // ignore a broken entry
  }
  return empty;
}

export function isImagePath(p: string): boolean {
  return IMAGE_EXTENSIONS.includes(extension(p));
}

export function Composer({
  snap,
  notify,
  onSubmitted,
  goConnect,
  prefill,
  dropped,
}: {
  snap: DevSnapshot;
  notify: Notify;
  onSubmitted: () => void;
  goConnect: () => void;
  prefill: Prefill | null;
  dropped: { paths: string[]; n: number } | null;
}) {
  const saved = useMemo(loadSaved, []);
  const [choice, setChoice] = useState<Choice>(saved.choice);
  const [params, setParams] = useState<Record<string, ParamValues>>(saved.params);
  const [mode, setMode] = useState<InputKind>("image");
  const [images, setImages] = useState<string[]>([]);
  const [prompt, setPrompt] = useState("");
  const [label, setLabel] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const connected = snap.status.state === "connected";
  const byKind = (kind: StageKind) => snap.adapters.filter((a) => a.kind === kind);
  const adapter = (kind: StageKind): AdapterInfo | null => snap.adapters.find((a) => a.kind === kind && a.id === choice[kind]) ?? null;
  const generator = adapter("generate");
  const modes = (generator?.inputs ?? ["image"]).filter((k): k is InputKind => k !== "mesh");
  const valuesFor = (a: AdapterInfo) => mergeParams(a.params, params[a.id]);

  // Pick sensible adapters when the list changes (e.g. after connecting).
  useEffect(() => {
    if (snap.adapters.length === 0) return;
    setChoice((c) => {
      const next = { ...c };
      const gens = snap.adapters.filter((a) => a.kind === "generate");
      if (!gens.some((a) => a.id === c.generate && a.available)) next.generate = gens.find((a) => a.available)?.id ?? gens[0]?.id ?? null;
      for (const k of KINDS.slice(1)) {
        if (c[k] && !snap.adapters.some((a) => a.kind === k && a.id === c[k])) next[k] = null;
      }
      return next;
    });
  }, [snap.adapters]);

  useEffect(() => {
    if (!modes.includes(mode)) setMode(modes[0] ?? "image");
  }, [modes.join(), mode]);

  useEffect(() => {
    localStorage.setItem(SAVED_KEY, JSON.stringify({ choice, params }));
  }, [choice, params]);

  const addImages = (paths: string[]) => {
    const imgs = paths.filter(isImagePath);
    if (imgs.length === 0) {
      notify("err", "That isn't an image. Use PNG, JPG or WebP.");
      return;
    }
    if (mode === "text") setMode(modes.includes("image") ? "image" : modes.includes("multiview") ? "multiview" : "text");
    if (mode === "multiview") setImages((cur) => [...cur, ...imgs.filter((p) => !cur.includes(p))].slice(0, MAX_VIEWS));
    else setImages([imgs[0]]);
    setError(null);
  };

  // Files dropped anywhere on the window.
  useEffect(() => {
    if (dropped) addImages(dropped.paths);
  }, [dropped?.n]);

  // "Re-run" from the results page.
  useEffect(() => {
    if (!prefill) return;
    setLabel(prefill.label ?? "");
    const first = prefill.inputs[0];
    if (first?.kind === "text") {
      setMode("text");
      setPrompt(first.text ?? "");
    } else if (first) {
      setMode(first.kind);
      setImages(prefill.inputs.map((i) => i.path).filter((p): p is string => !!p));
    }
    const next: Choice = { generate: null, refine: null, texture: null, postprocess: null };
    const nextParams = { ...params };
    for (const s of prefill.stages) {
      next[s.kind] = s.adapter_id;
      nextParams[s.adapter_id] = s.params;
    }
    setChoice(next);
    setParams(nextParams);
  }, [prefill?.n]);

  // Paste an image from the clipboard.
  useEffect(() => {
    const onPaste = async (e: ClipboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA")) return;
      const item = Array.from(e.clipboardData?.items ?? []).find((i) => i.type.startsWith("image/"));
      const file = item?.getAsFile();
      if (!file) return;
      e.preventDefault();
      try {
        const bytes = new Uint8Array(await file.arrayBuffer());
        const ext = file.type.split("/")[1]?.replace("jpeg", "jpg") || "png";
        const path = await api.storePasted(bytes, ext);
        addImages([path]);
        if (!label) setLabel("Pasted image");
      } catch (err) {
        notify("err", errorText(err));
      }
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  });

  const browse = async () => {
    const picked = await open({
      multiple: mode === "multiview",
      directory: false,
      filters: [{ name: "Images", extensions: IMAGE_EXTENSIONS }],
    });
    if (typeof picked === "string") addImages([picked]);
    else if (Array.isArray(picked)) addImages(picked);
  };

  // What's missing, in plain words.
  const problems: string[] = [];
  if (!connected) problems.push("Connect to a generator first.");
  if (!generator) problems.push(snap.adapters.length === 0 && connected ? "The generator has no generate adapters." : "Choose a model.");
  for (const k of KINDS) {
    const a = adapter(k);
    if (a && !a.available) problems.push(`${a.name} can't run on the generator: ${a.unavailable_reason ?? "unavailable"}`);
  }
  if (mode === "text" ? !prompt.trim() : images.length === 0) problems.push(mode === "text" ? "Write a prompt." : "Add an image.");
  const stageErrors: Record<string, { [key: string]: string }> = {};
  for (const k of KINDS) {
    const a = adapter(k);
    if (!a) continue;
    const errs = validateParams(a.params, valuesFor(a));
    stageErrors[a.id] = errs;
    if (Object.keys(errs).length > 0) problems.push(`Fix the ${STAGE_LABELS[k].toLowerCase()} settings.`);
  }

  const submit = () => {
    const stages: StageSpec[] = KINDS.flatMap((kind) => {
      const a = adapter(kind);
      return a ? [{ kind, adapter_id: a.id, params: valuesFor(a) }] : [];
    });
    const inputs: LocalInput[] =
      mode === "text" ? [{ kind: "text", path: null, text: prompt }] : images.map((p) => ({ kind: mode, path: p, text: null }));
    setBusy(true);
    setError(null);
    api
      .submit({ label: label.trim() || null, inputs, stages })
      .then((job) => {
        notify("ok", `Queued “${job.label ?? "job"}”`);
        setLabel("");
        onSubmitted();
      })
      .catch((e) => setError(errorText(e)))
      .finally(() => setBusy(false));
  };

  return (
    <div className="page">
      <div className="page-header">
        <h1>New model</h1>
        <span className="sub">Image in, 3D model out</span>
      </div>
      {!connected && (
        <div className="banner warn">
          <span style={{ flex: 1 }}>
            {snap.status.state === "connecting" || snap.status.state === "retrying"
              ? `Connecting to ${snap.connection?.name ?? "the generator"}… If macOS asks for keychain access, answer it first. You can prepare the job meanwhile.`
              : "Not connected to a generator. You can prepare the job, but sending needs a connection."}
          </span>
          <button className="btn sm" onClick={goConnect}>
            Connect…
          </button>
        </div>
      )}
      <div className="grid-2" style={{ alignItems: "start" }}>
        <div className="card">
          <div className="card-header">
            <h2>Input</h2>
            <span className="spacer" />
            {modes.length > 1 &&
              modes.map((m) => (
                <button key={m} className={`btn sm${mode === m ? " primary" : " ghost"}`} onClick={() => setMode(m)}>
                  {m === "image" ? "Image" : m === "multiview" ? "Several views" : "Text prompt"}
                </button>
              ))}
          </div>
          {mode === "text" ? (
            <textarea className="textarea" rows={5} placeholder="A wooden chair with curved legs" value={prompt} onChange={(e) => setPrompt(e.target.value)} />
          ) : (
            <InputImages mode={mode} images={images} setImages={setImages} browse={browse} />
          )}
          <label className="field">
            <span>Name (optional)</span>
            <input
              className="input"
              placeholder={mode === "text" ? "Uses the prompt" : images[0] ? baseName(images[0]) : "Uses the file name"}
              value={label}
              onChange={(e) => setLabel(e.target.value)}
            />
          </label>
        </div>

        <div className="col" style={{ gap: 16 }}>
          {KINDS.map((kind) => {
            const options = byKind(kind);
            if (kind !== "generate" && options.length === 0) return null;
            const a = adapter(kind);
            return (
              <div key={kind} className="card">
                <div className="card-header">
                  <h2>{kind === "generate" ? "Model" : STAGE_LABELS[kind]}</h2>
                  {kind !== "generate" && <span className="sub">optional</span>}
                </div>
                <select
                  className="select"
                  value={choice[kind] ?? ""}
                  onChange={(e) => setChoice((c) => ({ ...c, [kind]: e.target.value || null }))}
                >
                  {kind !== "generate" && <option value="">None (skip)</option>}
                  {kind === "generate" && options.length === 0 && <option value="">{connected ? "No models installed" : "Connect to see models"}</option>}
                  {options.map((o) => (
                    <option key={o.id} value={o.id} disabled={!o.available}>
                      {o.name}
                      {o.available ? "" : " (unavailable)"}
                    </option>
                  ))}
                </select>
                {options.some((o) => !o.available) && (
                  <div className="small faint">
                    {options
                      .filter((o) => !o.available)
                      .map((o) => (
                        <div key={o.id}>
                          {o.name}: {o.unavailable_reason}
                        </div>
                      ))}
                  </div>
                )}
                {a && (
                  <>
                    {a.description && <p className="small muted">{a.description}</p>}
                    <ParamsForm
                      specs={a.params}
                      values={valuesFor(a)}
                      errors={stageErrors[a.id] ?? {}}
                      onChange={(v) => setParams((p) => ({ ...p, [a.id]: v }))}
                    />
                    {Object.keys(params[a.id] ?? {}).length > 0 && (
                      <div>
                        <button className="btn ghost sm" onClick={() => setParams((p) => ({ ...p, [a.id]: {} }))}>
                          Reset to defaults
                        </button>
                      </div>
                    )}
                  </>
                )}
              </div>
            );
          })}
        </div>
      </div>
      {error && <div className="banner err selectable">{error}</div>}
      <div className="row">
        <button className="btn primary" disabled={busy || problems.length > 0} onClick={submit}>
          {busy ? "Sending…" : "Send to generator"}
        </button>
        {problems.length > 0 && <span className="muted small">{problems[0]}</span>}
      </div>
    </div>
  );
}

function InputImages({
  mode,
  images,
  setImages,
  browse,
}: {
  mode: InputKind;
  images: string[];
  setImages: (f: (cur: string[]) => string[]) => void;
  browse: () => void;
}) {
  if (images.length === 0) {
    return (
      <div className="dropzone">
        <b>Drop an image here</b>
        <span className="small">or paste one (⌘V / Ctrl+V)</span>
        <button className="btn" onClick={browse}>
          Choose {mode === "multiview" ? "images" : "an image"}…
        </button>
      </div>
    );
  }
  return (
    <div className="col">
      <div className={mode === "multiview" ? "grid-3" : ""} style={{ gap: 8 }}>
        {images.map((p) => (
          <div key={p} className="col" style={{ gap: 4 }}>
            <ImagePreview path={p} />
            <div className="row small">
              <span className="ellipsis muted" title={p}>
                {baseName(p)}
              </span>
              <span className="spacer" />
              <button className="btn ghost sm" onClick={() => setImages((cur) => cur.filter((x) => x !== p))}>
                Remove
              </button>
            </div>
          </div>
        ))}
      </div>
      <div className="row">
        <button className="btn sm" onClick={browse}>
          {mode === "multiview" ? "Add views…" : "Choose another…"}
        </button>
        <span className="small faint">or drop / paste to replace</span>
      </div>
    </div>
  );
}

/** Shows a local image through the app (the webview can't read files itself). */
export function ImagePreview({ path, read }: { path: string; read?: (p: string) => Promise<ArrayBuffer> }) {
  const [url, setUrl] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let alive = true;
    let made: string | null = null;
    setFailed(false);
    (read ?? api.readImage)(path)
      .then((bytes) => {
        if (!alive) return;
        made = URL.createObjectURL(new Blob([bytes]));
        setUrl(made);
      })
      .catch(() => alive && setFailed(true));
    return () => {
      alive = false;
      if (made) URL.revokeObjectURL(made);
    };
  }, [path, read]);
  if (failed) return <div className="thumb empty small">Can't show this image</div>;
  return url ? <img className="thumb" src={url} alt={baseName(path)} /> : <div className="thumb" style={{ height: 160 }} />;
}
