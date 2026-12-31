# Cross-platform notes

meshbridge runs on macOS, Windows and Linux. Usually the dev app is on a Mac and the generator is
on a Windows or Linux PC with an NVIDIA GPU, but either app runs on all three. This page lists the
rules the code follows and the platform quirks they exist for. Keep it in sync with the code.

## Paths and files

- `PathBuf` everywhere; never build paths with `/` or `\`. App folders come from Tauri's path
  resolver (`app_data_dir`, `app_config_dir`, `document_dir`), so they're correct per OS:

  | | macOS | Windows | Linux |
  |---|---|---|---|
  | Generator data (jobs, queue DB, user adapters) | `~/Library/Application Support/dev.meshbridge.generator` | `%APPDATA%\dev.meshbridge.generator` | `~/.local/share/dev.meshbridge.generator` |
  | Dev app data (settings, history, pasted images) | `~/Library/Application Support/dev.meshbridge.devapp` | `%APPDATA%\dev.meshbridge.devapp` | `~/.local/share/dev.meshbridge.devapp` |
  | Dev app results (default) | `~/Documents/meshbridge` | `Documents\meshbridge` | `~/Documents/meshbridge` |

  Both can be changed in each app's settings.
- **Windows path limit:** generated folder names are short (`jobs/<32-char id>/s0/out`, result
  folders are `<slug ≤ 32 chars>-<8 hex>`, adapter env folders `<12 chars>-<6 hex>`) so deep
  model repositories stay under `MAX_PATH`; Git checkouts also set `core.longpaths`. Users can still pick long base folders; keep them short
  on Windows.
- **`\\?\` paths:** on Windows, Tauri's resource folder and `canonicalize` come back as `\\?\C:\...`.
  `util::plain_path` turns them into `C:\...` before they are shown or given to an adapter, because
  some tools can't open the long form.
- Paths may contain spaces and non-ASCII characters (the end-to-end tests use folders like
  `results ü` and `tést`). File names coming from the network are sanitised; names that would
  escape a folder (`..`, absolute paths, reserved Windows names) are rejected or rewritten.
- Settings and history files are written atomically (write `*.tmp`, then rename).

## Text, time and line endings

- UTF-8 everywhere: JSON, logs, `adapter.toml`, worker stdout/stderr.
- Timestamps are UTC unix milliseconds on the wire and in storage, shown in local time in the UIs.
- Parsers accept LF and CRLF (worker JSON lines, manifests).

## Spawning processes

- Always an **argument array**, never a shell string, so quoting and spaces can't break or inject
  anything. This includes opening folders: `open` (macOS), `explorer` (Windows),
  `xdg-open` (Linux).
- Every Python process gets `PYTHONUNBUFFERED=1`, `PYTHONUTF8=1`, `PYTHONIOENCODING=utf-8`.
  Without them, Windows Python writes cp1252 and buffers stdout, so progress arrives late or
  garbled.
- On Windows, workers and probes start with `CREATE_NO_WINDOW` so no console windows flash up.
- **Explorer `/select`:** "Show in folder" passes `/select,"<path>"` as one raw argument
  (`raw_arg`), because Explorer parses that argument itself and Rust's normal quoting breaks it.

## Killing process trees

Model workers often start helper processes (servers, data loaders) that hold VRAM. Cancelling a
job must stop all of them:

- Unix: the worker is a **process group** leader; SIGTERM goes to the group, then SIGKILL to the
  group after the grace period.
- Windows: the worker is in a **Job Object** and its own process group; the generator writes a
  cancel line to stdin and sends CTRL_BREAK (only reaches workers sharing a console), then
  terminates the Job Object, which kills every process in it.
- Both via `process-wrap`. The stdin cancel line is the one graceful signal that works everywhere,
  so adapters should watch stdin (see adapter-spec.md). The test
  `cancel_kills_the_whole_process_tree` checks the helper process is gone after a cancel.

## Adapter environments (uv)

- **Where uv comes from:** `scripts/fetch-uv.mjs` downloads a pinned uv for the target platform,
  checks its SHA-256 and puts it in `apps/generator/src-tauri/binaries/` (ignored by Git). It runs
  as part of the generator's `pnpm build`, so CI and release builds need no extra step. Tauri
  bundles it as the sidecar `meshbridge-uv`, next to the app's own program; the name avoids
  a clash with a system-wide uv in the Linux package. If it's missing, uv on `PATH` is used.
- **Where things go**, all inside the generator's data folder: `envs/<short name>` (environments),
  `models/<short name>` (weights), `uv/cache` and `uv/python`. Nothing is added to the registry or
  `PATH`. Keeping the cache on the same drive lets uv hard-link files instead of storing them twice.
  Uninstall deletes the environment, the weights and the cache, and also uv's Pythons once no
  environment is left.
- **Stopping:** each step runs like a worker, in a process group or Job Object, so cancelling or
  quitting kills uv and everything it started. On Windows a virus scanner can keep fresh files open
  for a moment, so deleting a folder is retried for about 5 seconds.
- Environments can't be moved. After changing the data folder in Settings, install again.

## Python and Blender detection

- Python 3.9+, for adapters without their own environment: a path set in the generator's settings wins. Otherwise Windows tries `py -3`,
  `python`, `python3`; macOS/Linux try `python3`, `python`. On macOS also
  `/opt/homebrew/bin/python3` and `/usr/local/bin/python3`, because apps started from Finder get a
  minimal `PATH` without Homebrew. Each candidate must answer a version probe within 15 s; the
  Adapters page shows what was found or why nothing was.
- Blender, for adapters that run inside it (the Roblox post-process): settings path, then `PATH`, then
  `/Applications/Blender.app` (macOS) or the newest `C:\Program Files\Blender Foundation\Blender *`
  (Windows). It must answer `--version` within 30 s. The Adapters page shows its version, or why it
  can't be used. After installing or updating Blender press **Rescan**.

## GPU stats (NVML)

NVML is loaded at runtime (`nvml.dll` from the NVIDIA driver on Windows, `libnvidia-ml.so.1` on
Linux) and is optional. If it's missing (Mac, AMD/Intel GPU, no driver), nothing crashes: the GPU
tiles and charts say **"GPU stats unavailable"** (in both UIs). CPU and RAM still work via
`sysinfo`; temperature is the GPU's, from NVML. Adapters needing CUDA are greyed out with the
reason.

## Networking

- The generator listens on port **47800** on all interfaces, IPv6 (`[::]`) and IPv4 (`0.0.0.0`).
  The dashboard lists the machine's LAN address to type into the dev app, and its Tailscale address
  if Tailscale is running. Both are looked up when the server starts, by asking the OS which local
  address it would use (no packets are sent).
- **Windows Firewall** asks on first start whether to allow "meshbridge Generator"; allow it on
  **private** networks. If you dismissed it: Windows Security → Firewall → Allow an app.
- **Linux:** open the port if a firewall is active, e.g. `sudo ufw allow 47800/tcp`.
- **macOS Local Network privacy:** the dev app's `Info.plist` has `NSLocalNetworkUsageDescription`
  and `NSBonjourServices` (`_meshbridge._tcp`, for Phase 4 discovery), so macOS asks once for
  permission to reach devices on the LAN. If it was denied: System Settings → Privacy & Security →
  Local Network. `127.0.0.1` is not affected.
- No TLS in Phase 1: keep it on your LAN or Tailscale. Tokens are random, long and stored only as
  hashes on the generator.

## Tokens and the keychain

The dev app stores each generator token in the OS credential store via `keyring`: macOS Keychain,
Windows Credential Manager, Linux Secret Service (GNOME Keyring / KWallet; a desktop session with
one running is required). Tokens never appear in logs, settings files or the repo.

**The macOS prompt "meshbridge wants to use your confidential information stored in “meshbridge”
in your keychain".** A keychain item remembers which apps may read it, identified by their code
signature. meshbridge builds are not signed with a stable identity (debug and CI builds get an
ad-hoc signature that is unique to each build), so after every rebuild or update macOS treats the
app as a stranger to the token it saved earlier and asks. Enter the login password and choose
**Always Allow**: that build then reads the token silently until the next rebuild. **Deny** is
safe too: the dev app shows "Couldn't read the token from the keychain" and you can pair again.
While macOS is asking, the dev app shows *Connecting…*; the keychain is read off the UI thread, so
the window stays responsive.

To stop the prompts:

- **Released builds:** sign them with an Apple Developer ID (see "Builds and unsigned apps"
  below). The signature then stays the same across updates, so "Always Allow" sticks.
- **Local development:** sign your debug bundles with one self-made certificate. In Keychain
  Access choose Certificate Assistant → Create a Certificate…, name it e.g. `meshbridge dev`,
  identity type *Self Signed Root*, certificate type *Code Signing*. Then build with
  `APPLE_SIGNING_IDENTITY="meshbridge dev" pnpm tauri build --debug --bundles app` (in
  `apps/dev`) and answer **Always Allow** once. `pnpm dev:dev` runs an unbundled binary that is
  re-signed ad hoc on every Rust rebuild, so it still asks after Rust changes (frontend-only
  changes don't rebuild it).

## Keeping the machine awake

While a job or an install runs, the generator asks the OS not to sleep (`keepawake`: `SetThreadExecutionState`
on Windows, an IOKit assertion on macOS, the systemd/D-Bus inhibitor on Linux). Turn it off in the
generator's settings. The display can still turn off.

## Web views

Tauri uses the system web view: **WKWebView** (macOS), **WebView2** (Windows, Chromium-based),
**WebKitGTK** (Linux). The UIs avoid Chromium-only APIs and CSS:

- Build targets: `safari15` on macOS/Linux, `chrome105` on Windows (see `vite.config.ts`).
- No `showOpenFilePicker`, File System Access API, `:has()`-dependent layout, or `color-mix()`;
  files are picked with the Tauri dialog plugin and dropped files arrive as paths through Tauri's
  drag-and-drop event, not the DOM `drop` event.
- The 3D viewer needs WebGL (on by default in all three). WebKitGTK in some VMs has none; the
  viewer then shows an error instead of crashing.
- Light/dark follows the OS (`prefers-color-scheme`) unless overridden in settings.
- Both windows set `acceptFirstMouse` (macOS), so a click on an inactive window acts right away
  instead of only focusing it; WKWebView otherwise swallows that first click.

**WebView2 on Windows:** installers use `embedBootstrapper`, which installs the WebView2 runtime if
it is missing (Windows 10 machines without Edge updates). Windows 11 has it already.

## Linux build dependencies

Building (not running) needs:

```bash
sudo apt-get install -y libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev \
  libssl-dev libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev pkg-config
```

Running the `.deb` pulls in WebKitGTK automatically; the AppImage bundles it. The generator also
needs `python3` (a `.deb` dependency).

## Builds and unsigned apps

CI (`.github/workflows/ci.yml`) tests and builds on `macos-latest`, `windows-latest` and
`ubuntu-22.04`. Bundles: `.dmg`/`.app` (macOS), `.msi` and NSIS `-setup.exe` (Windows),
`.AppImage` and `.deb` (Linux), uploaded as workflow artifacts. `release.yml` builds the same and
attaches them to a draft GitHub release when a `v*` tag is pushed.

Both apps contain `THIRD-PARTY-NOTICES.txt`, the licence notices of the open-source code inside them.
On macOS it is in `Contents/Resources` in the app; on Windows it is in the install folder.
`scripts/make-notices.mjs` writes it for the target platform during `pnpm build`, from the crates and
npm packages that go into the app. The build fails when a new dependency has no licence text it can
find; add the text to the script then.

The builds are **not signed by a registered developer**:

- **macOS:** the first time, Gatekeeper blocks a downloaded app. Move it to Applications, try to open
  it, then click **Open Anyway** in System Settings → Privacy & Security (offered for about an hour).
  Or run `xattr -dr com.apple.quarantine "/Applications/meshbridge.app"`. Right-click → **Open** no
  longer works on recent macOS. See the keychain note above.
  `"signingIdentity": "-"` in both `tauri.conf.json` files signs the whole bundle ad hoc. Without it
  the signature is incomplete and macOS calls a downloaded app damaged, with no *Open Anyway*; CI
  checks this. `APPLE_SIGNING_IDENTITY` takes precedence over it.
- **Windows:** SmartScreen shows "Windows protected your PC". Click **More info** → **Run anyway**.
- **Linux:** `chmod +x` the AppImage.

Signing (Apple Developer ID + notarisation, a Windows code-signing certificate) can be added to
`release.yml` later via the secrets `tauri-action` documents.
