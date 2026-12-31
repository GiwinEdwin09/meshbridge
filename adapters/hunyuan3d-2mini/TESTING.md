# Testing Hunyuan3D 2 mini

One photo in, an untextured GLB out. Needs Windows or Linux and an NVIDIA GPU with at least 6 GB of
VRAM. It can't run on a Mac: there it is **untested** and greyed out. It has not been run on Linux
yet either.

## What to expect

Measured on a Windows 11 laptop with an RTX 2070 (8 GB) and 16 GB of RAM, 30 steps, on ordinary
photos with a background. Windows and other programs were already using about 1.4 GB of VRAM.

| Mesh detail | Time | VRAM used by the job | RAM | Triangles | File |
|---|---|---|---|---|---|
| 256 (default) | about 30 s | 4.4 GB | 4.4 GB | 540,000–630,000 | 13–15 MB |
| 384 (highest) | about 42 s | 4.8 GB | 4.1 GB | 1,420,000 | 34 MB |

At the default detail: preparing the photo 5 s, loading the model 9 s, shape 7 s, mesh 5–8 s, saving
1 s. The first job after installing, or after starting the PC, takes longer (81 s here), because
everything is read from disk.

The GPU works flat out during *shape* and *mesh* and got to about 91 °C on this laptop. Many jobs in
a row get slower as it heats up, so give a laptop room to breathe.

## Install

1. On the generator's **Adapters** page press **Install** next to *Hunyuan3D 2 mini*, read the
   licence and accept it. It downloads about 7 GB and needs about 10 GB of disk space.
2. The log shows PyTorch finding your graphics card before the model is downloaded, for example
   `PyTorch 2.9.1+cu126 works on NVIDIA GeForce RTX 2070`. If it doesn't, the install stops there.
3. When it is done the adapter says **ready**, and the dev app offers it under **New model**.
4. Optional: press **Cancel install** during the download, then **Install** again. It continues where
   it stopped.

## Generate

| # | Do this | Expect |
|---|---|---|
| 1 | Send a photo of one object, with its background, using the defaults. | The stages *photo*, *load*, *shape* and *mesh* with live progress, then *export*. **View** shows the object upright and without its background. |
| 2 | Send a PNG with a transparent background. | The log says *The picture already has a transparent background*. |
| 3 | Send the same photo twice with the same **Seed** (not 0). | The same shape. |
| 4 | Press **Cancel** during *shape*, and again in another job during *mesh*. | The job ends *Cancelled* within about a second and the VRAM on the generator's dashboard drops back to what it was. |
| 5 | Send a photo of an empty wall. | Either a clear error or a meaningless slab, but the next job works. |

To check VRAM and leftover processes by hand while cancelling:

```powershell
nvidia-smi --query-gpu=memory.used --format=csv
```

```powershell
Get-CimInstance Win32_Process -Filter "Name LIKE 'py%'" | Select-Object ProcessId, CommandLine
```

## Uninstall

**Uninstall** on the Adapters page removes the packages, the model and uv's downloads: about 9 GB
in 40 seconds here. Afterwards `envs` and `models` in the generator's data folder are empty.

## If something goes wrong

- **"The graphics card ran out of memory":** lower **Mesh detail**, or close games and other programs
  that use the GPU.
- **The wrong thing is modelled, or parts are missing:** background removal kept or cut the wrong
  part. Use a photo with one clear object, or cut it out yourself and send a PNG with a transparent
  background.
- **Odd back side:** the model has to guess what the photo doesn't show. Try another **Seed**.

## Automatic tests

These need no GPU or model, and run in CI. The picture and mesh tests only run where the adapter's
packages are installed, so also run them with the Python in its environment (`envs` in the
generator's data folder).

```bash
python adapters/hunyuan3d-2mini/test_adapter.py
```

## Changing versions

- **Packages:** edit `requirements.in`, then lock it again in this folder with uv. The date keeps out
  releases that are too new to trust; move it forward on purpose. PyTorch's own index has no upload
  dates, so its packages are exempt.

  ```bash
  uv pip compile requirements.in --universal --python-version 3.11 --torch-backend cu126 --generate-hashes --no-header --exclude-newer 2026-02-01 --exclude-newer-package torch=false --exclude-newer-package torchvision=false -o requirements.txt
  ```

- **Model code:** the commit in `adapter.toml`. **Weights:** the revision, sizes and SHA-256s in
  `fetch_model.py`. Hugging Face lists the SHA-256 of large files on their page.
- Installed copies then ask to be reinstalled. Repeat the tests above and update the table.
