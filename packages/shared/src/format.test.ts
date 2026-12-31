import { describe, expect, it } from "vitest";
import { baseName, extension, formatBytes, formatDuration, isTailscaleAddress, percent, shortHash, stateLabel } from "./format";

describe("format", () => {
  it("formats bytes", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(1023)).toBe("1023 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(50 * 1024 * 1024)).toBe("50 MB");
    expect(formatBytes(8 * 1024 ** 3)).toBe("8.0 GB");
    expect(formatBytes(-1)).toBe("–");
  });

  it("formats durations", () => {
    expect(formatDuration(400)).toBe("0.4 s");
    expect(formatDuration(12_000)).toBe("12 s");
    expect(formatDuration(185_000)).toBe("3 min 05 s");
    expect(formatDuration(3_720_000)).toBe("1 h 02 min");
  });

  it("recognises Tailscale addresses", () => {
    expect(isTailscaleAddress("100.101.102.103")).toBe(true);
    expect(isTailscaleAddress("100.64.0.1")).toBe(true);
    expect(isTailscaleAddress("100.127.255.254")).toBe(true);
    expect(isTailscaleAddress("100.63.0.1")).toBe(false);
    expect(isTailscaleAddress("100.128.0.1")).toBe(false);
    expect(isTailscaleAddress("192.168.1.20")).toBe(false);
    expect(isTailscaleAddress("2001:db8::1")).toBe(false);
  });

  it("formats other bits", () => {
    expect(percent(0.456)).toBe("46%");
    expect(percent(2)).toBe("100%");
    expect(stateLabel("postprocessing")).toBe("Post-processing");
    expect(shortHash("0123456789abcdef0123")).toBe("012345…0123");
    expect(baseName("C:\\Users\\Zoë\\model.glb")).toBe("model.glb");
    expect(baseName("/tmp/a b/model.obj")).toBe("model.obj");
    expect(extension("/x/Model.GLB")).toBe("glb");
    expect(extension("/x/.hidden")).toBe("");
  });
});
