import { useEffect, useState } from "react";
import { parseFieldValue, type ParamSpec, type ParamValues } from "@meshbridge/shared";

/** A form built from an adapter's `[params]`. */
export function ParamsForm({
  specs,
  values,
  errors,
  onChange,
}: {
  specs: ParamSpec[];
  values: ParamValues;
  errors: { [key: string]: string };
  onChange: (values: ParamValues) => void;
}) {
  if (specs.length === 0) return <p className="small faint">No settings for this adapter.</p>;
  const set = (spec: ParamSpec, raw: string | boolean) => onChange({ ...values, [spec.key]: parseFieldValue(spec, raw) });
  return (
    <div className="form-grid">
      {specs.map((spec) => {
        const value = values[spec.key];
        const error = errors[spec.key];
        if (spec.type === "bool") {
          return (
            <label key={spec.key} className="field" title={spec.help ?? undefined}>
              <span>&nbsp;</span>
              <span className="check" style={{ color: "var(--fg)", fontWeight: 400 }}>
                <input type="checkbox" checked={value === true} onChange={(e) => set(spec, e.target.checked)} />
                {spec.label}
              </span>
              {spec.help && <span className="help">{spec.help}</span>}
            </label>
          );
        }
        return (
          <label key={spec.key} className="field">
            <span>{spec.label}</span>
            {spec.type === "enum" ? (
              <select className="select" value={String(value ?? "")} onChange={(e) => set(spec, e.target.value)}>
                {spec.options.map((o) => (
                  <option key={String(o)} value={String(o)}>
                    {String(o)}
                  </option>
                ))}
              </select>
            ) : spec.type === "string" ? (
              <input className={`input${error ? " invalid" : ""}`} value={String(value ?? "")} onChange={(e) => set(spec, e.target.value)} />
            ) : (
              <NumberInput spec={spec} value={value} invalid={!!error} onChange={(raw) => set(spec, raw)} />
            )}
            {error ? <span className="field-error">{error}</span> : spec.help && <span className="help">{spec.help}</span>}
          </label>
        );
      })}
    </div>
  );
}

/** Keeps the typed text (e.g. "0." while typing 0.5) and reports every change. */
function NumberInput({ spec, value, invalid, onChange }: { spec: ParamSpec; value: unknown; invalid: boolean; onChange: (raw: string) => void }) {
  const [text, setText] = useState(typeof value === "number" ? String(value) : "");
  useEffect(() => {
    // Values set from outside (defaults, re-run) replace the text; our own edits don't.
    if (parseFieldValue(spec, text) !== value) setText(typeof value === "number" ? String(value) : "");
  }, [value]);
  const range = spec.min != null || spec.max != null ? `${spec.min ?? "…"} – ${spec.max ?? "…"}` : undefined;
  return (
    <input
      className={`input${invalid ? " invalid" : ""}`}
      type="text"
      inputMode={spec.type === "int" ? "numeric" : "decimal"}
      placeholder={range}
      title={range}
      value={text}
      onChange={(e) => {
        setText(e.target.value);
        onChange(e.target.value);
      }}
    />
  );
}
