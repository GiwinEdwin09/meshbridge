import { describe, expect, it } from "vitest";
import type { ParamSpec } from "./generated";
import { checkParam, defaultParams, mergeParams, parseFieldValue, validateParams } from "./params";

const spec = (p: Partial<ParamSpec> & Pick<ParamSpec, "key" | "type" | "default">): ParamSpec => ({
  label: p.key,
  min: null,
  max: null,
  step: null,
  options: [],
  help: null,
  ...p,
});

const specs: ParamSpec[] = [
  spec({ key: "steps", type: "int", default: 20, min: 1, max: 200 }),
  spec({ key: "size", type: "float", default: 1, min: 0.1 }),
  spec({ key: "texture", type: "bool", default: false }),
  spec({ key: "shape", type: "enum", default: "cube", options: ["cube", "pyramid"] }),
  spec({ key: "res", type: "enum", default: 256, options: [256, 512] }),
  spec({ key: "name", type: "string", default: "" }),
];

describe("params", () => {
  it("starts from defaults", () => {
    expect(defaultParams(specs)).toEqual({ steps: 20, size: 1, texture: false, shape: "cube", res: 256, name: "" });
    expect(validateParams(specs, defaultParams(specs))).toEqual({});
  });

  it("validates ranges and types", () => {
    expect(checkParam(specs[0], 0)).toMatch(/at least 1/);
    expect(checkParam(specs[0], 2.5)).toMatch(/whole number/);
    expect(checkParam(specs[1], 0.5)).toBeNull();
    expect(checkParam(specs[2], "yes")).toMatch(/on or off/);
    expect(checkParam(specs[3], "sphere")).toMatch(/one of/);
    expect(checkParam(specs[0], null)).toMatch(/required/);
  });

  it("keeps saved values that are still valid", () => {
    const merged = mergeParams(specs, { steps: 50, shape: "sphere", unknown: 1, texture: true });
    expect(merged).toEqual({ steps: 50, size: 1, texture: true, shape: "cube", res: 256, name: "" });
  });

  it("parses form fields", () => {
    expect(parseFieldValue(specs[0], "42")).toBe(42);
    expect(parseFieldValue(specs[1], "0,5")).toBe(0.5);
    expect(parseFieldValue(specs[1], "")).toBeNull();
    expect(parseFieldValue(specs[1], "abc")).toBeNull();
    expect(parseFieldValue(specs[2], true)).toBe(true);
    expect(parseFieldValue(specs[4], "512")).toBe(512);
    expect(parseFieldValue(specs[3], "pyramid")).toBe("pyramid");
  });
});
