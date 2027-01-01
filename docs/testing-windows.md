# Testing with the generator on Windows

The usual setup: the **generator** runs on a Windows PC with an NVIDIA GPU, and the **dev app**
runs on a Mac on the same network (or the same Tailscale network). This page takes you from a
fresh Windows PC to a finished, cancelled and failed job. The checklist uses the `mock` model, which
runs on the CPU; the GPU charts still show the real card. For a real model, see
[Testing Hunyuan3D 2 mini](../adapters/hunyuan3d-2mini/TESTING.md).

## 1. Get the installers

Download them from the [latest release](https://github.com/GiwinEdwin09/meshbridge/releases/latest):

- **On the PC:** `meshbridge-Generator_…_x64-setup.exe`. The `.msi` works too; you need only one.
- **On the Mac:** `meshbridge_…_aarch64.dmg`, unless you run the dev app from source.

To test a change that isn't released yet, use the installers CI builds for every push to `main`. Sign
in to GitHub, open **Actions → CI**, click the latest green run and scroll to **Artifacts**:
`meshbridge-Windows` and `meshbridge-macOS` each hold both apps. They are kept for 90 days; **Run
workflow** on the CI page builds a fresh set.

## 2. Prepare the Windows PC

- **NVIDIA driver:** any recent driver. It installs `nvml.dll`, which the generator uses for GPU
  load, VRAM and temperature. Without it the app still works and says "GPU stats unavailable".
- **Python 3.9 or newer** from [python.org](https://www.python.org/downloads/windows/). The default
  install includes the `py` launcher, which the generator finds; ticking *Add python.exe to PATH*
  also helps. The Microsoft Store `python` placeholder is not a real Python.
- **Blender 4.2 or newer**, only for the **Roblox** post-process, from
  [blender.org](https://www.blender.org/download/). Use the installer (`.msi`): the generator finds
  Blender in its usual folder. For the portable `.zip`, set **Blender** in **Settings**.
- **WebView2:** already on Windows 11. On Windows 10 the installer downloads it if missing.
- **Network profile:** the PC's network should be **Private** (Settings → Network & internet →
  your Wi-Fi or Ethernet → *Network profile type*). Windows blocks incoming connections on
  *Public* networks.

## 3. Install and start the generator

1. Run the installer. The builds aren't code-signed, so SmartScreen says "Windows protected your
   PC": click **More info → Run anyway**.
2. Start **meshbridge Generator**. Windows Defender Firewall asks whether it may communicate on
   networks: tick **Private** and click **Allow access**.
   - Dismissed it? Windows Security → Firewall & network protection → *Allow an app through
     firewall* → enable **meshbridge Generator** for Private.
3. Check the **Dashboard**:
   - *Connect a dev app* lists the PC's LAN address (e.g. `192.168.1.20`) and says *listening*.
     If Tailscale was running when the generator started, its address (`100.x.y.z`) is listed too.
   - *Pairing code* shows 6 digits. A code is single-use and lasts 10 minutes (the app shows a new
     one when it expires; **New code** makes one now).
   - *This machine* shows your GPU (e.g. RTX 2070), and the GPU charts show load, VRAM and
     temperature.
4. Check **Adapters**: *Mock generator* and *Generic cleanup* say **ready**, and *What this machine
   can run* shows your GPU and Python. If Python shows as missing, set **Python for adapters** in
   **Settings** to your `python.exe` (e.g. `C:\Users\<you>\AppData\Local\Programs\Python\Python312\python.exe`).

## 4. Check the Mac can reach it

In Terminal on the Mac, with the PC's address:

```bash
curl http://192.168.1.20:47800/health
```

It should print JSON with `"ok":true` and the generator's name. If it times out, it's the
network or the firewall (step 2 and 3), not the apps. With Tailscale, use the PC's Tailscale
address (`100.x.y.z`) instead. You need it when the two machines are on different networks, e.g. the
Mac has `192.168.1.30` and the PC `192.168.4.20` because each is on a different router.

## 5. Pair the dev app

1. Open the dev app on the Mac. From the `.dmg`: move it to Applications and try to open it, then
   click **Open Anyway** in System Settings → Privacy & Security. If that isn't offered, run
   `xattr -dr com.apple.quarantine "/Applications/meshbridge.app"` in Terminal. From source:
   `pnpm dev:dev`.
2. **Generator** page → address `192.168.1.20` (add `:port` only if you changed it) and the
   pairing code → **Pair and connect**.
3. macOS asks once whether meshbridge may find devices on your local network: **Allow**. (When the
   dev app runs from a terminal, macOS may ask for the terminal app instead.)
4. The token goes into the Mac's keychain. After a rebuild or update macOS may ask whether
   meshbridge may use it: enter your login password and **Always Allow**
   (why: [cross-platform.md](cross-platform.md#tokens-and-the-keychain)).

The sidebar turns green: *Connected to <PC name>*. The generator's footer shows *1 dev app
connected*, and **Settings → Paired dev apps** lists the Mac.

## 6. Test checklist

Run these from the Mac's **New model** page and watch both apps.

| # | Do this | Expect |
|---|---|---|
| 1 | Choose or drop an image, keep **Mock generator** with defaults, **Send to generator**. | The dev app's **Queue** and the generator's **Queue** both show stages and progress live. After a few seconds the job is *Done*, and the dev app saves it. **View** opens it in **Results** with a 3D preview and the file's SHA-256. |
| 2 | Same, with **Post-process → Generic cleanup**, format OBJ. | The job passes through *postprocessing*; Results lists `model.obj` and `model.mtl` and previews them. |
| 3 | Set **Delay per step (ms)** to 500, send, and press **Cancel** halfway. | The job ends *Cancelled* in both apps within a few seconds. In PowerShell on the PC, the check below lists no `run_adapter.py` or `import time` process (the mock's worker and the helper it starts). |
| 4 | Set **Fail at step** to 5 and send. | The job ends *Failed* with the adapter's message in both apps. |
| 5 | Quit the generator while the dev app is open, then start it again. | The dev app shows *Reconnecting…*, then reconnects on its own and the queue and history are still there. |
| 6 | Generator **Settings → Revoke all** (click twice). | The dev app stops retrying and its **Generator** page says *The generator no longer accepts this app*; a fresh code pairs it again. |
| 7 | With Blender installed (press **Rescan** on **Adapters** if the generator was already open): **Post-process → Roblox** with defaults, on any model. | The Adapters page shows Blender's version and *Roblox* says **ready**. The job passes through *load*, *reduce*, *textures* and *export*; the generator's **Log** then gives the triangles (10,000 at most) and the size in studs. The mock model is small enough already, so it keeps its shape and skips *reduce* and *textures*. |
| 8 | Optional: leave a long job running (Steps 200, delay 500). | The PC doesn't go to sleep while it runs (**Keep the computer awake while jobs run** in Settings). |

PowerShell check for step 3 (run it before and after cancelling):

```powershell
Get-CimInstance Win32_Process -Filter "Name LIKE 'py%'" | Select-Object ProcessId, ParentProcessId, CommandLine
```

While the job runs you see the worker (`...\adapters\mock\run_adapter.py --job ...`) and its
helper (`python -c import time...`). After the cancel, both are gone: the generator puts every
worker in a Job Object and closes the whole tree.

## 7. If something doesn't work

- **Dev app can't connect, `curl` times out:** network profile is Public, the firewall rule is
  missing or only for Public networks, or the PC is on a different network or VPN (use the Tailscale
  address, see step 4). A changed port
  (generator **Settings → Port**) needs its own firewall permission and `:port` in the address.
- **"Wrong or expired pairing code":** codes are single-use and last 10 minutes. Use the one the
  dashboard shows now.
- **Mock adapter greyed out:** its reason is shown on the Adapters page; usually Python wasn't
  found. Set the path in Settings, then **Rescan**.
- **Roblox is greyed out:** the reason is shown on the Adapters page: Blender wasn't found or is older
  than 4.2. Install it or set its path in Settings, then **Rescan**.
- **An adapter's install failed:** the reason and the log are shown under the adapter. Press
  **Install** again; finished downloads are kept.
- **GPU stats unavailable on an NVIDIA PC:** update or reinstall the NVIDIA driver (it provides
  `nvml.dll`). Everything else keeps working.
- **Where things are on the PC:** the generator's data folder is
  `%APPDATA%\dev.meshbridge.generator` (queue database, `jobs\`, an `adapters\` folder for
  your own models, and `envs\`, `models\` and `uv\` for installed ones). The dashboard's **Log** panel shows what the generator and workers did.

## Running the generator from source on Windows (optional)

Needs Rust (rustup, MSVC toolchain, with Visual Studio Build Tools' *Desktop development with
C++*), Node 24 with pnpm (`corepack enable`) and Python 3.9+. Then, in the repo:

```powershell
pnpm install
pnpm dev:generator
```

A generator without a window (prints its address and pairing code to the console):

```powershell
cargo run -p meshbridge-generator-core --bin meshbridge-headless
```

`cargo test --workspace` runs the same tests as CI, including the end-to-end ones with the mock
adapter and an install of a tiny adapter, which needs `pnpm build:ui` first and a network
connection.
