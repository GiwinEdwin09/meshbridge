import type { JsonValue, ParamSpec } from "./generated";

export type ParamValues = { [key: string]: JsonValue };

/** Every parameter at its default. */
export function defaultParams(specs: ParamSpec[]): ParamValues {
  const out: ParamValues = {};
  for (const s of specs) out[s.key] = s.default;
  return out;
}

/** Checks one value against its spec. Returns an error message, or `null` when it's fine. */
export function checkParam(spec: ParamSpec, value: JsonValue | undefined): string | null {
  if (value === undefined || value === null) return `${spec.label} is required`;
  switch (spec.type) {
    case "bool":
      return typeof value === "boolean" ? null : `${spec.label} must be on or off`;
    case "int":
    case "float": {
      if (typeof value !== "number" || !Number.isFinite(value)) return `${spec.label} must be a number`;
      if (spec.type === "int" && !Number.isInteger(value)) return `${spec.label} must be a whole number`;
      if (spec.min != null && value < spec.min) return `${spec.label} must be at least ${spec.min}`;
      if (spec.max != null && value > spec.max) return `${spec.label} must be at most ${spec.max}`;
      return null;
    }
    case "enum":
      return spec.options.some((o) => o === value) ? null : `${spec.label} must be one of ${spec.options.join(", ")}`;
    case "string":
      return typeof value === "string" ? null : `${spec.label} must be text`;
  }
}

/** Errors by parameter key; empty when everything is valid. */
export function validateParams(specs: ParamSpec[], values: ParamValues): { [key: string]: string } {
  const errors: { [key: string]: string } = {};
  for (const s of specs) {
    const e = checkParam(s, values[s.key]);
    if (e) errors[s.key] = e;
  }
  return errors;
}

/**
 * Starts from the defaults and keeps every saved value that is still valid. Use it when an
 * adapter may have changed since the values were saved (remembered choices, "re-run").
 */
export function mergeParams(specs: ParamSpec[], saved: ParamValues | null | undefined): ParamValues {
  const out = defaultParams(specs);
  if (!saved) return out;
  for (const s of specs) {
    const v = saved[s.key];
    if (v !== undefined && checkParam(s, v) === null) out[s.key] = v;
  }
  return out;
}

/**
 * Converts what a form field holds into a parameter value. Number fields give text; an empty
 * or unparsable number becomes `null` so validation can flag it.
 */
export function parseFieldValue(spec: ParamSpec, raw: string | boolean): JsonValue {
  switch (spec.type) {
    case "bool":
      return typeof raw === "boolean" ? raw : raw === "true";
    case "int":
    case "float": {
      const text = String(raw).trim().replace(",", ".");
      if (text === "") return null;
      const n = Number(text);
      return Number.isFinite(n) ? n : null;
    }
    case "enum": {
      // Options can be numbers; give back the option itself, not its text.
      const match = spec.options.find((o) => String(o) === String(raw));
      return match ?? String(raw);
    }
    case "string":
      return String(raw);
  }
}
