# Adapter spec

The generator knows nothing about specific models. Every model, refiner, texturer or post-process
step is an **adapter**: a folder with an `adapter.toml` manifest and a program (usually
`run_adapter.py`) that the generator starts once per job stage. The worker reads a `job.json`,
reports progress as JSON lines on stdout, and writes its result files to an output folder.

Adapters live in two places, both shown on the generator's **Adapters** page:

- **Bundled**: shipped inside the app (`adapters/` in this repo): `mock`, `postprocess-generic`,
  `postprocess-roblox` and `hunyuan3d-2mini`. Bundled or not, an adapter only contains the glue: model code and weights are
  downloaded when you install it and never belong in this repo.
- **User**: `<generator data folder>/adapters/<any-folder-name>/`. Drop a folder there and press
  **Rescan**. A user adapter with the same `id` as a bundled one replaces it.

Folders whose manifest is invalid are listed with the exact errors. Adapters that are valid but
can't run on this machine (no CUDA, wrong OS, not enough VRAM, no Python, no Blender, environment
not installed) are shown **greyed out with the reason**, never hidden, and the dev app shows them
disabled in its model picker with the same reason.

## `adapter.toml`

```toml
id = "my-model"                  # required: lower-case letters, digits, '-' or '_' (max 64)
name = "My Model"                # shown in both UIs (defaults to id)
version = "0.1.0"
kind = "generate"                # required: generate | refine | texture | postprocess
description = "One or two sentences shown in the UIs."
inputs = ["image"]               # required: any of image, multiview, text, mesh
outputs = ["glb"]                # required: file formats it writes, e.g. glb, obj, fbx, ply

[requirements]
gpu = "cuda"                     # cuda | any | none (default any)
min_vram_gb = 6                  # optional; checked against the largest NVIDIA GPU
os = ["windows", "linux"]        # optional; empty = any of windows, linux, macos

[setup]                          # optional: gives the adapter its own Python environment, see below
python = "3.11"
install = ["-r requirements.txt --torch-backend cu126"]
post_install = "fetch_model.py"
download_gb = 7
disk_gb = 10
license = "Some Model License 1.0"
license_url = "https://…"

[run]
entry = "run_adapter.py"         # required: path inside the adapter folder
args = []                        # optional extra arguments placed before --job
# blender = "4.2"                # optional: run the entry inside Blender, this version or newer

[params]                         # optional; shown as a form in the dev app, in this order
steps      = { type = "int",   default = 30, min = 5, max = 50, label = "Steps" }
guidance   = { type = "float", default = 5.0, min = 1, max = 15, step = 0.5, label = "Guidance" }
texture    = { type = "bool",  default = false, label = "Generate texture" }
octree_res = { type = "enum",  options = [256, 384], default = 256, label = "Octree resolution" }
seed_text  = { type = "string", default = "", label = "Seed", help = "Leave empty for random." }
```

Parameter fields: `type` (int, float, bool, enum, string) and `default` are required; `label`
(defaults to the key with `_` as spaces), `min`, `max`, `step`, `options` (enum only, required
there) and `help` are optional. The generator validates every submitted value against these specs
and fills in defaults for missing ones, so a worker always receives a complete `params` object.

**How the worker is started.** If `entry` ends in `.py` it is run by Python: the adapter's own
environment when `[setup]` has `install`, `repo` or `post_install`, otherwise the generator's
Python 3.9+ (standard-library-only adapters such as `mock` need nothing else). Any other entry is
executed directly, so an adapter can also be a compiled program.

**Inside Blender.** With `blender = "4.2"` the entry (a `.py` file) runs in Blender's own Python, with
`bpy` and NumPy available. It needs no other Python on the machine and can't be combined with
`[setup]`. The adapter is greyed out unless the generator finds that version of Blender or a newer
one. `adapters/postprocess-roblox` is a complete example.

## `[setup]`: the adapter's own environment

An adapter with a `[setup]` gets **Install**, **Reinstall** and **Uninstall** buttons on the
generator's Adapters page, with live logs. Until it is installed it is greyed out. The generator
runs these steps in order, using [uv](https://docs.astral.sh/uv/), which ships with the app:

1. Creates a virtual environment with `python` (default 3.11). uv downloads that Python; it
   doesn't use the machine's own.
2. If there is a `repo`, checks it out at `commit`. This needs Git on the machine.
3. Runs `uv pip install` once per `install` line.
4. Runs `post_install` with the new environment's Python. Use it to download weights.

| Field | Meaning |
|---|---|
| `python` | Version such as `"3.11"`. |
| `install` | Each line is a set of arguments for `uv pip install`; quotes group words. It runs in the adapter folder, so `-r requirements.txt` works. `{repo}` stands for the checkout, e.g. `"-e {repo}"`. |
| `repo`, `commit` | An `https://` Git repository and the full 40-character commit, for model code that isn't a Python package. |
| `post_install` | A `.py` file in the adapter folder. It reports `stage`, `progress`, `log` and `error` lines [like a worker](#stdout-json-lines). |
| `download_gb`, `disk_gb` | Shown before installing. |
| `license`, `license_url`, `license_note` | The user must accept this licence before anything is downloaded. The note is for terms they shouldn't miss. |

**Pin everything**, so that an install works the same next year: a requirements file with exact
versions (`uv pip compile --universal --generate-hashes`), a commit for source code, and a fixed
revision plus SHA-256 for weights. For PyTorch pass `--torch-backend cu126` (or another CUDA
version); without it Windows gets the CPU-only build.

**What counts as installed.** The generator marks an environment as finished after the last step
succeeds. If a step fails or the user cancels, it stops every process the install started and
deletes the environment; downloads are kept, so trying again is quick. If `python`, `repo`,
`commit`, `install`, a file named after `-r` or `-c`, or the `post_install` script changes later,
the adapter asks to be reinstalled.

Install steps and workers both get these variables:

| Variable | Folder |
|---|---|
| `MESHBRIDGE_ADAPTER_DIR` | The adapter folder. Treat it as read-only. |
| `MESHBRIDGE_MODEL_DIR` | For weights. Reinstall keeps it, Uninstall deletes it. `HF_HUB_CACHE` and `TORCH_HOME` point inside it, so weights that libraries fetch themselves end up there too. |
| `MESHBRIDGE_REPO_DIR` | The checkout of `repo`. |

## Running a stage

For each stage of a job the generator writes `job.json` and runs:

```
<python> <adapter>/run_adapter.py [args…] --job <job_dir>/s<N>/job.json
```

or, for an adapter that runs inside Blender:

```
<blender> --background --factory-startup --python-exit-code 1 --python <adapter>/run_adapter.py -- [args…] --job <job_dir>/s<N>/job.json
```

- **Working directory:** the adapter folder.
- **Arguments:** always an argument array, never a shell command line. Paths may contain spaces
  and non-ASCII characters.
- **Environment:** the generator's environment plus `PYTHONUNBUFFERED=1`, `PYTHONUTF8=1`,
  `PYTHONIOENCODING=utf-8`, `MESHBRIDGE_JOB_ID`, `MESHBRIDGE_STAGE` (generate, refine, …) and
  `MESHBRIDGE_ADAPTER_DIR`. Adapters with a `[setup]` also get the variables listed there.
- **Process group:** the worker runs in its own process group (Unix) or Job Object (Windows), so
  the generator can stop it **and every process it started**. On Windows it has no console window.
- **stdin:** stays open; the generator writes a cancel line to it (see below). On Windows, don't
  read `sys.stdin` in a thread and then import NumPy, PyTorch or similar: the import hangs. The
  template shows how to avoid that.

### `job.json`

```json
{
  "protocol": 1,
  "job_id": "9f2c0b6f3c3b4b7f9a5d1e2f3a4b5c6d",
  "stage": "generate",
  "stage_index": 0,
  "adapter_id": "my-model",
  "inputs": [
    { "kind": "image", "name": "chair.png", "path": "/…/jobs/9f2c…/inputs/input_0.png", "text": null }
  ],
  "params": { "steps": 30, "guidance": 5.0, "texture": false, "octree_res": 256, "seed_text": "" },
  "output_dir": "/…/jobs/9f2c…/s0/out",
  "work_dir": "/…/jobs/9f2c…/s0/work"
}
```

- `inputs[].kind` is `image`, `multiview`, `text` or `mesh`. Text inputs have `text` and no `path`.
  Later stages (refine, texture, postprocess) get the previous stage's output files as `mesh`
  inputs.
- Write result files into `output_dir`. Use `work_dir` for anything temporary; it is deleted
  with the job.
- Ignore unknown fields: later protocol versions may add some.

### stdout: JSON lines

One JSON object per line, UTF-8, `\n` or `\r\n`. Flush after every line (`PYTHONUNBUFFERED=1`
already does for `print`). Anything that isn't a valid message is kept as a debug log line, so a
stray `print` won't break a job, but libraries that write progress bars to **stdout** should be
redirected to stderr.

| Message | Fields | Meaning |
|---|---|---|
| `{"type":"stage","name":"shape","total":30}` | `name`, optional `total` | A new named step of work begins; progress resets to 0 of `total`. Names are free text (`load`, `shape`, `texture`, `export`…) and shown in the timeline. |
| `{"type":"progress","step":12}` | `step`, optional `total`, `message` | Progress within the current stage. Send as often as you like; the generator forwards at most about 2 updates a second. |
| `{"type":"log","level":"info","msg":"…"}` | `msg`, optional `level` (debug, info, warn, error) | Shown in the generator's log. |
| `{"type":"output","path":"model.glb"}` | `path` | A result file. Relative to `output_dir` (absolute paths must point inside it). Send one line per file. |
| `{"type":"error","msg":"Out of VRAM: …"}` | `msg` | A human-readable failure reason shown in both UIs. Then exit with a non-zero code. |

**stderr** is captured into the generator's log; when a worker fails, the last 15 stderr lines
are appended to the error the user sees. Use it for tracebacks.

### Exit codes and results

- Exit **0** with at least one `output` line: the stage succeeded. If it was the last stage, its
  outputs are the job's result files (each gets a SHA-256 the dev app verifies after download).
  With no post-process stage, the result is the raw file the last adapter produced.
- Exit **0** without an `output` line: the stage fails with "finished without reporting an
  output file".
- Non-zero exit: the stage fails with the last `error` message, or "exited with code N".

### Cancelling

When the user cancels a running job the generator, in this order:

1. writes `{"type":"cancel"}` and a newline to the worker's **stdin**;
2. sends **SIGTERM** to the process group (Unix) or **CTRL_BREAK** to the process group
   (Windows; this only reaches workers sharing a console, so on Windows the stdin line is the
   dependable signal);
3. waits the grace period (generator setting, default 5 s);
4. force-kills the **whole process tree** (process group / Job Object). This is what frees the
   VRAM if a worker hangs.

A well-behaved worker watches stdin and the signal, stops at the next step, cleans up its own
child processes and exits. Exit code doesn't matter after a cancel.

Inside Blender one operator can take longer than the grace period and can't be interrupted, so
`postprocess-roblox` ends the process from the thread that watches stdin (`os._exit`).

**Child processes:** start them normally (don't detach them, don't use `start_new_session` /
`DETACHED_PROCESS` / `CREATE_BREAKAWAY_FROM_JOB`) so they stay in the worker's group and are
killed with it.

## Template: `run_adapter.py`

A complete worker skeleton. Replace the middle with the model call.

```python
#!/usr/bin/env python3
"""meshbridge adapter worker. Run as: python run_adapter.py --job <job.json>"""
import json, os, signal, sys, threading

cancelled = threading.Event()

def emit(**msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()

def watch_stdin():
    # Read a private copy and leave an empty stdin behind. Otherwise `import numpy` hangs on Windows.
    commands = os.fdopen(os.dup(0), encoding="utf-8")
    empty = os.open(os.devnull, os.O_RDONLY)
    os.dup2(empty, 0)
    os.close(empty)
    def wait():
        for line in commands:                    # the generator writes {"type":"cancel"}
            if '"cancel"' in line:
                cancelled.set()
                return
    threading.Thread(target=wait, daemon=True).start()

def check_cancel():
    if cancelled.is_set():
        raise KeyboardInterrupt

def main():
    job = json.load(open(sys.argv[sys.argv.index("--job") + 1], encoding="utf-8"))
    params, out_dir = job["params"], job["output_dir"]
    signal.signal(signal.SIGTERM, lambda *_: cancelled.set())
    if hasattr(signal, "SIGBREAK"):              # Windows CTRL_BREAK
        signal.signal(signal.SIGBREAK, lambda *_: cancelled.set())
    watch_stdin()

    image = next(i["path"] for i in job["inputs"] if i["path"])
    try:
        emit(type="stage", name="load", total=1)
        model = load_model()                     # your code: load weights onto the GPU
        emit(type="progress", step=1)

        steps = int(params["steps"])
        emit(type="stage", name="shape", total=steps)
        def on_step(i):                          # call from the model's step callback
            check_cancel()
            emit(type="progress", step=i + 1)
        mesh = model.run(image, steps=steps, callback=on_step)   # your code

        emit(type="stage", name="export", total=1)
        mesh.export(os.path.join(out_dir, "model.glb"))          # your code
        emit(type="output", path="model.glb")
        return 0
    except KeyboardInterrupt:
        emit(type="log", level="warn", msg="cancelled")
        return 130
    except Exception as e:                       # e.g. torch.cuda.OutOfMemoryError
        emit(type="error", msg=f"{type(e).__name__}: {e}")
        raise                                    # traceback goes to stderr

if __name__ == "__main__":
    sys.exit(main())
```

`adapters/mock/run_adapter.py` is a fuller, runnable example: it starts a helper child process
(like a model server holding VRAM), reports several stages, supports `fail_at_step` to show how
failures look, and builds a real GLB with the standard library.

## Worked example: adding a model

1. Create `<generator data folder>/adapters/my-model/` (Adapters page → **Open folder**).
2. Write `adapter.toml` as above with `kind = "generate"`, `inputs = ["image"]`,
   `outputs = ["glb"]`, `[requirements] gpu = "cuda"`, `min_vram_gb`, and the parameters you want
   users to tune.
3. Copy the template to `run_adapter.py` and fill in `load_model` / `run` / `export`.
4. If the model needs packages or weights, add a `[setup]` and a `post_install` script that
   downloads the weights to `MESHBRIDGE_MODEL_DIR`. `adapters/hunyuan3d-2mini` is a complete example.
5. Press **Rescan** on the Adapters page. Fix any listed manifest errors, then press **Install**.
6. Test without the dev app: write a `job.json` by hand (point `output_dir`/`work_dir` at empty
   folders) and run `python run_adapter.py --job job.json`; you should see JSON lines and a file
   in `output_dir`.
7. In the dev app the model appears in the **Model** picker with its parameter form.

Tips: keep the first `stage` line quick so the UI shows life while weights load; report OOM and
other expected failures with an `error` line in plain words; never print tokens or keys.
