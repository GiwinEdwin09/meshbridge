#!/usr/bin/env python3
"""Hunyuan3D-2mini worker: one photo in, an untextured GLB out.

Three things differ from the upstream example, all needed for ordinary photos on a PC with 8 GB of
VRAM and 16 GB of RAM:

- The background is removed unless the picture already has a transparent one.
- The fp16 weights go straight from the file to the GPU. The upstream loader first builds the
  whole model in 32-bit in RAM.
- The mesh is worked out only near its surface; see decode_near_surface.
"""
import json
import os
import random
import sys
import threading
import time
import traceback

# Everything needed is on disk already; fail instead of downloading something by surprise.
os.environ["HF_HUB_OFFLINE"] = "1"

# Libraries print to stdout, so keep the real one for our JSON lines and send the rest to stderr.
OUT = os.fdopen(os.dup(1), "w", encoding="utf-8", newline="\n")
os.dup2(2, 1)

MAX_SIDE = 1536  # the model sees 512 pixels; more only slows down background removal


class JobError(Exception):
    """A problem the user can understand; shown without a traceback."""


def emit(**msg):
    OUT.write(json.dumps(msg) + "\n")
    OUT.flush()


def log(msg):
    emit(type="log", msg=msg)


def watch_for_cancel():
    """Ends the process on {"type":"cancel"}. There's nothing to clean up, and it frees the VRAM.

    Reads from a private copy of stdin and leaves an empty one behind. On Windows, NumPy (and so
    nearly everything else) looks at stdin while it loads, which hangs while another thread reads it.
    """
    commands = os.fdopen(os.dup(0), encoding="utf-8")
    empty = os.open(os.devnull, os.O_RDONLY)
    os.dup2(empty, 0)
    os.close(empty)

    def wait():
        for line in commands:
            if '"cancel"' in line:
                os._exit(130)

    threading.Thread(target=wait, daemon=True).start()


def load_image(path, remove_background, model_dir):
    """The photo as RGBA, with everything but the object transparent."""
    import numpy as np
    from PIL import Image, ImageOps

    try:
        image = ImageOps.exif_transpose(Image.open(path)).convert("RGBA")
    except OSError as e:
        raise JobError(f"Can't read the picture: {e}")
    image.thumbnail((MAX_SIDE, MAX_SIDE))
    if is_cut_out(image):
        log("The picture already has a transparent background")
    elif remove_background:
        os.environ["U2NET_HOME"] = os.path.join(model_dir, "u2net")
        from rembg import new_session, remove

        session = new_session("u2net", providers=["CPUExecutionProvider"])
        image = remove(image.convert("RGB"), session=session).convert("RGBA")
    # Upstream frames the object by every pixel that isn't fully transparent, so faint leftovers
    # would shrink it.
    alpha = np.array(image.getchannel("A"))
    alpha[alpha < 16] = 0
    if (alpha > 0).mean() < 0.002:
        raise JobError("Couldn't find an object in the picture. Use a photo of one clear object, or turn off \"Remove background\".")
    image.putalpha(Image.fromarray(alpha))
    return image


def is_cut_out(image):
    """True if at least 1% of the picture is transparent."""
    histogram = image.getchannel("A").histogram()
    return sum(histogram[:16]) > 0.01 * image.width * image.height


def load_pipeline(model_dir):
    import torch
    import yaml
    from accelerate import init_empty_weights
    from hy3dgen.shapegen.pipelines import Hunyuan3DDiTFlowMatchingPipeline, instantiate_from_config
    from safetensors import safe_open

    with open(os.path.join(model_dir, "config.yaml"), encoding="utf-8") as f:
        config = yaml.safe_load(f)
    parts = {}
    with safe_open(os.path.join(model_dir, "model.fp16.safetensors"), framework="pt", device="cuda") as weights:
        for name in ("model", "vae", "conditioner"):
            with init_empty_weights():
                part = instantiate_from_config(config[name])
            if name == "vae":
                # Only for turning meshes into latents, so the published weights leave them out.
                del part.encoder, part.pre_kl
            prefix = name + "."
            tensors = {key[len(prefix):]: weights.get_tensor(key) for key in weights.keys() if key.startswith(prefix)}
            part.load_state_dict(tensors, assign=True)
            parts[name] = part.eval()
            emit(type="progress", step=len(parts))
    return Hunyuan3DDiTFlowMatchingPipeline(
        **parts,
        scheduler=instantiate_from_config(config["scheduler"]),
        image_processor=instantiate_from_config(config["image_processor"]),
        device="cuda",
        dtype=torch.float16,
    )


def decode_near_surface(latents, geo_decoder, octree_resolution, num_chunks, bounds, **_):
    """The model's inside/outside values on a grid of octree_resolution cells per side.

    Replaces upstream's decoder, which asks the model about every point of the grid. This one starts
    with a coarse grid and refines it only near the surface: the same mesh for a fifth of the work.
    That matters on a laptop, where the full version overheats the GPU until it slows to a crawl.
    """
    import torch
    import torch.nn.functional as F

    emit(type="stage", name="mesh", total=100)
    sent = time.monotonic()

    def evaluate(points, cells, start, end):
        nonlocal sent
        points = (points * (2 * bounds / cells) - bounds).to(latents.dtype)
        values, chunks = [], points.split(num_chunks)
        for i, chunk in enumerate(chunks):
            values.append(geo_decoder(queries=chunk[None], latents=latents)[0, :, 0].float())
            if time.monotonic() - sent > 0.25:
                values[-1].sum().item()  # waits for the GPU, so the progress is real
                emit(type="progress", step=int(start + (end - start) * (i + 1) / len(chunks)))
                sent = time.monotonic()
        return torch.cat(values)

    cells = octree_resolution // 4
    axis = torch.arange(cells + 1, device=latents.device)
    grid = evaluate(torch.cartesian_prod(axis, axis, axis), cells, 0, 10).view(1, 1, *[cells + 1] * 3)
    for cells, start, end in ((octree_resolution // 2, 10, 30), (octree_resolution, 30, 100)):
        # Near the surface the sign changes, or the value is below its usual 1 or above its usual -1.
        highest, lowest = F.max_pool3d(grid, 3, 1, 1), -F.max_pool3d(-grid, 3, 1, 1)
        near = ((highest >= 0) & (lowest <= 0)) | (grid.abs() < 0.95)
        near = F.max_pool3d(near.float(), 3, 1, 1)
        size = [cells + 1] * 3
        near = F.interpolate(near, size, mode="trilinear", align_corners=True)[0, 0] > 0
        grid = F.interpolate(grid, size, mode="trilinear", align_corners=True)
        if near.any():
            grid[0, 0][near] = evaluate(near.nonzero(), cells, start, end)
    return grid[0]


def make_mesh(pipeline, image, params):
    import torch

    pipeline.vae.volume_decoder = decode_near_surface
    steps = int(params["steps"])
    seed = int(params["seed"]) or random.randint(1, 2**31 - 1)
    log(f"Seed {seed}")

    def on_step(i, _t, _outputs):
        torch.cuda.synchronize()
        emit(type="progress", step=i + 1)

    emit(type="stage", name="shape", total=steps)
    mesh = pipeline(
        image=image,
        num_inference_steps=steps,
        guidance_scale=float(params["guidance"]),
        octree_resolution=int(params["octree_resolution"]),
        generator=torch.Generator("cuda").manual_seed(seed),
        callback=on_step,
        callback_steps=1,
        enable_pbar=False,
    )[0]
    if mesh is None or len(mesh.faces) == 0:
        raise JobError("The model didn't find a shape in this picture. Try another seed or a clearer photo.")
    return mesh


def save(mesh, path):
    from trimesh.visual import TextureVisuals
    from trimesh.visual.material import PBRMaterial

    # Without a material, viewers fall back to glTF's default: bare metal, which looks black.
    material = PBRMaterial(baseColorFactor=[200, 200, 200, 255], metallicFactor=0.0, roughnessFactor=0.8)
    mesh.visual = TextureVisuals(material=material)
    mesh.export(path, include_normals=True)


def run(job):
    import torch

    params, model_dir = job["params"], os.environ["MESHBRIDGE_MODEL_DIR"]
    image = load_image(job["inputs"][0]["path"], params["remove_background"], model_dir)

    emit(type="stage", name="load", total=3)
    pipeline = load_pipeline(model_dir)
    mesh = make_mesh(pipeline, image, params)

    emit(type="stage", name="export")
    save(mesh, os.path.join(job["output_dir"], "model.glb"))
    log(f"{len(mesh.vertices):,} vertices, {len(mesh.faces):,} triangles; peak VRAM {torch.cuda.max_memory_reserved() / 2**30:.1f} GB")
    emit(type="output", path="model.glb")


def main():
    watch_for_cancel()
    emit(type="stage", name="photo")
    with open(sys.argv[sys.argv.index("--job") + 1], encoding="utf-8") as f:
        job = json.load(f)
    try:
        run(job)
        return 0
    except JobError as e:
        emit(type="error", msg=str(e))
    except Exception as e:
        if type(e).__name__ == "OutOfMemoryError":
            msg = "The graphics card ran out of memory. Lower \"Mesh detail\", or close other programs that use the GPU."
        else:
            msg = f"{type(e).__name__}: {e}"
        emit(type="error", msg=msg)
        traceback.print_exc()
    return 1


if __name__ == "__main__":
    sys.exit(main())
