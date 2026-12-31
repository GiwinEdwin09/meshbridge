# meshbridge

Turn images into 3D models on your GPU machine, from any computer.

meshbridge is two desktop apps:

- **Generator** (usually a Windows or Linux PC with an NVIDIA GPU): queues jobs, runs installed
  image-to-3D models through plugin **adapters**, streams progress and machine stats (GPU, VRAM,
  CPU, RAM, temperature), and sends the finished model files back.
- **Dev app** (usually a Mac): drop or paste an image, pick a model and settings, send it, watch
  the shared queue live, and preview the returned GLB/OBJ in a 3D viewer. Results are saved to
  `~/Documents/meshbridge` with a history you can re-run.

They talk over one WebSocket plus plain HTTP on port 47800 (LAN or Tailscale), paired once with a
6-digit code. See [docs/protocol.md](docs/protocol.md).

Bundled adapters:

- `hunyuan3d-2mini` makes real, untextured 3D models from a photo. It needs a Windows or Linux PC
  with an NVIDIA GPU (made for 8 GB of VRAM). Press **Install** on the generator's **Adapters** page.
- `mock` fakes a model (realistic stages, a real GLB), so everything can be tried without a GPU.
- `postprocess-generic` cleans up and exports GLB/OBJ.
- `postprocess-roblox` gets a model ready for Roblox: at most 20,000 triangles (10,000 by default),
  one material and a size in studs, with the removed detail kept in textures. It needs
  [Blender](https://www.blender.org/download/) 4.2 or newer on the generator.

**Any other model** can be added as an adapter: a folder with a manifest and a small script, see
[docs/adapter-spec.md](docs/adapter-spec.md). The apps know nothing about specific models. Model
code and weights are never part of this repo; the generator downloads them, after you accept
the model's licence, into its own data folder.

## Install

Put **meshbridge Generator** on the computer with the NVIDIA GPU, and **meshbridge** (the dev app) on
the computer you work on. One computer can also run both.

1. **Download.** There is no published release yet, so sign in to GitHub, open the latest green
   [CI run](https://github.com/GiwinEdwin09/meshbridge/actions/workflows/ci.yml?query=branch%3Amain+is%3Asuccess)
   and scroll to **Artifacts**. Get `meshbridge-Windows`, `meshbridge-macOS` (Apple silicon) or
   `meshbridge-Linux`; each has both apps. Files are kept for 90 days.
2. **On the GPU computer**, install the generator, a recent NVIDIA driver and
   [Python](https://www.python.org/downloads/) 3.9 or newer. For the Roblox step, also install
   [Blender](https://www.blender.org/download/) 4.2 or newer.
3. **On your own computer**, install the dev app.
4. **Allow the apps.** They aren't signed by a registered developer, so each system objects the first time:
   - Windows: **More info → Run anyway**. When the generator starts, allow it on **Private** networks.
   - macOS: move the app to Applications and try to open it, then click **Open Anyway** in **System
     Settings → Privacy & Security**. If that isn't offered, run this in Terminal (for the generator,
     use `meshbridge Generator.app`):
     ```bash
     xattr -dr com.apple.quarantine "/Applications/meshbridge.app"
     ```
   - Linux: `chmod +x` the AppImage, or install the `.deb`.
5. **Pair them.** In the dev app, open **Generator** and enter the address and 6-digit code from the
   generator's **Dashboard**.
6. **Add a model.** On the generator's **Adapters** page, press **Install** next to *Hunyuan3D 2 mini*
   (a 7 GB download that needs 10 GB of disk space). Then send a photo from the dev app's **New model** page.

For a Windows generator with a Mac dev app, [docs/testing-windows.md](docs/testing-windows.md) goes
through every step, with a test checklist and fixes for common problems.

## Run both apps on one Mac, from source

Needs Rust (stable), Node 24 with pnpm (`corepack enable`), Python 3.9+ (for the adapters) and the
Xcode command-line tools.

```bash
pnpm install
```

```bash
pnpm dev:generator
```

In a second terminal:

```bash
pnpm dev:dev
```

1. The generator's **Dashboard** shows its addresses and a 6-digit **pairing code**.
2. In the dev app (it opens on **Generator**), enter `127.0.0.1` and the code → **Pair and
   connect**. The token is kept in the macOS keychain. After each rebuild macOS asks whether
   meshbridge may use it (local builds aren't signed with a stable identity): enter your login
   password and choose **Always Allow**. Why, and how to stop it:
   [docs/cross-platform.md](docs/cross-platform.md#tokens-and-the-keychain).
3. **New model**: drop, paste or choose an image, keep **Mock generator**, optionally add
   **Generic cleanup** as post-process, and **Send to generator**.
4. **Queue** shows the stages and progress live (and in the generator's dashboard). **Cancel** a
   running job to see the worker's whole process tree stop. Set *Delay per step* higher to have
   time to cancel; set *Fail at step* to see a failure.
5. When a job finishes, the dev app downloads the files, verifies their SHA-256 and opens them in
   **Results** with an orbitable 3D preview, file details, **Show in folder** and **Re-run**.

A generator without a window (for servers): `cargo run -p meshbridge-generator-core --bin
meshbridge-headless`.

## Builds and releases

Every push to `main` and every pull request runs [CI](.github/workflows/ci.yml): tests on macOS,
Windows and Ubuntu, then builds both apps on all three: `.msi` and NSIS `-setup.exe` for Windows,
`.dmg` for macOS, `.AppImage` and `.deb` for Linux. You can also start a run by hand with **Run
workflow**.

To make a release:

1. Set the new version in `Cargo.toml` and both `apps/*/src-tauri/tauri.conf.json`, run `cargo check`
   (it updates `Cargo.lock`), and update [.github/release-notes.md](.github/release-notes.md).
2. Once CI is green on `main`, tag that commit and push the tag:
   `git tag v0.1.0 && git push origin v0.1.0`.
3. [release.yml](.github/workflows/release.yml) builds all ten installers and attaches them to a
   **draft** release, which only you can see. Check it on GitHub and press **Publish release**.

Builds aren't signed by a registered developer, see
[docs/cross-platform.md](docs/cross-platform.md#builds-and-unsigned-apps).

## Develop

```bash
cargo test --workspace     # Rust tests, incl. end-to-end with the mock adapter; regenerates TS types
pnpm typecheck && pnpm test
python adapters/postprocess-generic/test_postprocess.py
python adapters/hunyuan3d-2mini/test_adapter.py
python adapters/postprocess-roblox/test_adapter.py   # skipped without Blender, so CI doesn't run them
pnpm build:ui              # both frontends, licence notices, and uv for the generator (needed before cargo builds or tests the workspace)
```

- [docs/protocol.md](docs/protocol.md): messages and HTTP endpoints.
- [docs/adapter-spec.md](docs/adapter-spec.md): how to add a model (manifest, worker protocol,
  template).
- [docs/cross-platform.md](docs/cross-platform.md): paths, processes, GPU stats, networking,
  packaging.
- [adapters/hunyuan3d-2mini/TESTING.md](adapters/hunyuan3d-2mini/TESTING.md): testing the real model
  on a GPU machine.
- [CLAUDE.md](CLAUDE.md): layout and conventions.

App icons are drawn by `scripts/make_icons.py`; regenerate the sizes with
`pnpm tauri icon src-tauri/app-icon.png -o src-tauri/icons` in each app folder.

## Licence

[MIT](LICENSE), for the code in this repository. Models have their own licences, which the generator
shows before it downloads anything.
