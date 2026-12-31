// Downloads the pinned uv release for this platform to apps/generator/src-tauri/binaries/, where
// Tauri picks it up as a sidecar. The binary is never committed. Runs as part of the generator's
// `pnpm build` and does nothing when the right version is already there.
//
// To update uv: change VERSION and the checksums (each release lists them as *.sha256 files).
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const VERSION = "0.14.0";
const SHA256 = {
  "aarch64-apple-darwin": "9f29a3f22aff771cb5695eb5e3f77e359177e6d09ea0278b0aa3928ec6b63fb1",
  "x86_64-apple-darwin": "07fdb9ee2c47f75a690aa112499a47795d16f4d4c6003e1fb039d129a7f75f45",
  "aarch64-pc-windows-msvc": "8499027486706f43a068b484e8ff22cc2eafe84d9207da46de848832544ff404",
  "x86_64-pc-windows-msvc": "4599e5fcab7f4eb1c1524c2ead0a95f825971b5d32015cdc22477193b4b7e27f",
  "aarch64-unknown-linux-gnu": "8c02faed8eca1fba99194a9ee56c4795ff78d894bb28559cc2898257d7a88fef",
  "x86_64-unknown-linux-gnu": "5ef099434875a9c9178db4c6d058b829f9b0619aaf9258ee38dec848acc216b9",
};

function hostTriple() {
  const arch = { x64: "x86_64", arm64: "aarch64" }[process.arch];
  const os = { win32: "pc-windows-msvc", darwin: "apple-darwin", linux: "unknown-linux-gnu" }[process.platform];
  return `${arch}-${os}`;
}

// Tauri sets the variable when it runs beforeBuildCommand, so cross-builds get the right one.
const triple = process.env.TAURI_ENV_TARGET_TRIPLE || hostTriple();
const sha256 = SHA256[triple];
if (!sha256) throw new Error(`No pinned uv build for ${triple}. Known: ${Object.keys(SHA256).join(", ")}`);

const windows = triple.includes("windows");
const dir = join(dirname(fileURLToPath(import.meta.url)), "..", "apps", "generator", "src-tauri", "binaries");
const target = join(dir, `meshbridge-uv-${triple}${windows ? ".exe" : ""}`);
const stamp = `${target}.version`;
if (existsSync(target) && existsSync(stamp) && readFileSync(stamp, "utf8") === VERSION) process.exit(0);

const archive = `uv-${triple}${windows ? ".zip" : ".tar.gz"}`;
const url = `https://github.com/astral-sh/uv/releases/download/${VERSION}/${archive}`;
console.log(`Downloading uv ${VERSION} for ${triple}`);
const res = await fetch(url);
if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
const bytes = Buffer.from(await res.arrayBuffer());
const actual = createHash("sha256").update(bytes).digest("hex");
if (actual !== sha256) throw new Error(`${archive}: SHA-256 is ${actual}, expected ${sha256}`);

const tmp = mkdtempSync(join(tmpdir(), "meshbridge-uv-"));
try {
  writeFileSync(join(tmp, archive), bytes);
  // Windows' own tar also reads .zip; the one from Git Bash, which may come first on PATH, doesn't.
  const tar = process.platform === "win32" ? join(process.env.SystemRoot ?? "C:\\Windows", "System32", "tar.exe") : "tar";
  execFileSync(tar, ["-xf", archive], { cwd: tmp });
  const exe = windows ? "uv.exe" : "uv";
  const found = readdirSync(tmp, { recursive: true }).find((p) => p === exe || p.endsWith(join("/", exe)) || p.endsWith(`\\${exe}`));
  if (!found) throw new Error(`${archive} has no ${exe}`);
  mkdirSync(dir, { recursive: true });
  copyFileSync(join(tmp, found), target);
  chmodSync(target, 0o755);
  writeFileSync(stamp, VERSION);
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
