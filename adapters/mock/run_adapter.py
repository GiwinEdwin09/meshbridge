#!/usr/bin/env python3
"""Mock meshbridge adapter: a fake image-to-3D model.

It behaves like a real adapter: it reads job.json, reports stages and progress as JSON lines on
stdout, starts a helper subprocess (like a real model's server process holding VRAM), and writes a
small valid GLB to the output directory. Standard library only; Python 3.9+.

The helper's PID is written to <work_dir>/helper.pid so tests can check that cancelling a job
kills the whole process tree.
"""
import hashlib
import json
import os
import signal
import struct
import subprocess
import sys
import threading
import time

CANCELLED = threading.Event()
HELPER = None


def emit(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def log(msg, level="info"):
    emit({"type": "log", "level": level, "msg": msg})


def stop_helper():
    if HELPER is not None and HELPER.poll() is None:
        HELPER.terminate()
        try:
            HELPER.wait(timeout=5)
        except subprocess.TimeoutExpired:
            HELPER.kill()


def on_signal(signum, _frame):
    CANCELLED.set()


def watch_stdin():
    """The host writes {"type":"cancel"} on stdin to ask nicely."""
    try:
        for line in sys.stdin:
            if '"cancel"' in line:
                CANCELLED.set()
                return
    except Exception:
        pass


def sleep_step(ms):
    """Sleep in small slices so a cancel request is noticed quickly."""
    end = time.monotonic() + ms / 1000.0
    while time.monotonic() < end:
        if CANCELLED.is_set():
            raise KeyboardInterrupt
        time.sleep(min(0.05, max(0.0, end - time.monotonic())))
    if CANCELLED.is_set():
        raise KeyboardInterrupt


# ---------------------------------------------------------------- geometry

def shape_faces(shape, s):
    """Return a list of polygons (lists of xyz points, counter-clockwise from outside)."""
    h = s / 2.0
    if shape == "pyramid":
        a, b, c, d = (-h, 0, -h), (h, 0, -h), (h, 0, h), (-h, 0, h)
        top = (0, s, 0)
        return [[a, b, c, d], [d, c, top], [c, b, top], [b, a, top], [a, d, top]]
    if shape == "octahedron":
        px, nx, py, ny, pz, nz = (h, 0, 0), (-h, 0, 0), (0, h, 0), (0, -h, 0), (0, 0, h), (0, 0, -h)
        return [
            [pz, px, py], [px, nz, py], [nz, nx, py], [nx, pz, py],
            [px, pz, ny], [nz, px, ny], [nx, nz, ny], [pz, nx, ny],
        ]
    # cube
    v = [(-h, -h, -h), (h, -h, -h), (h, h, -h), (-h, h, -h), (-h, -h, h), (h, -h, h), (h, h, h), (-h, h, h)]
    return [
        [v[4], v[5], v[6], v[7]],  # +z
        [v[1], v[0], v[3], v[2]],  # -z
        [v[5], v[1], v[2], v[6]],  # +x
        [v[0], v[4], v[7], v[3]],  # -x
        [v[7], v[6], v[2], v[3]],  # +y
        [v[0], v[1], v[5], v[4]],  # -y
    ]


def sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def normalize(v):
    n = (v[0] ** 2 + v[1] ** 2 + v[2] ** 2) ** 0.5 or 1.0
    return (v[0] / n, v[1] / n, v[2] / n)


def build_glb(faces, color):
    """Flat-shaded mesh in a single-buffer GLB (glTF 2.0)."""
    positions, normals, indices = [], [], []
    for poly in faces:
        n = normalize(cross(sub(poly[1], poly[0]), sub(poly[2], poly[0])))
        base = len(positions)
        for p in poly:
            positions.append(p)
            normals.append(n)
        for i in range(1, len(poly) - 1):
            indices += [base, base + i, base + i + 1]

    pos_bytes = b"".join(struct.pack("<3f", *p) for p in positions)
    nrm_bytes = b"".join(struct.pack("<3f", *n) for n in normals)
    idx_bytes = b"".join(struct.pack("<H", i) for i in indices)
    idx_bytes += b"\x00" * ((4 - len(idx_bytes) % 4) % 4)
    bin_chunk = pos_bytes + nrm_bytes + idx_bytes

    mins = [min(p[k] for p in positions) for k in range(3)]
    maxs = [max(p[k] for p in positions) for k in range(3)]
    gltf = {
        "asset": {"version": "2.0", "generator": "meshbridge mock adapter"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0, "name": "mock"}],
        "meshes": [{"name": "mock", "primitives": [{
            "attributes": {"POSITION": 0, "NORMAL": 1}, "indices": 2, "material": 0, "mode": 4}]}],
        "materials": [{"name": "mock", "pbrMetallicRoughness": {
            "baseColorFactor": [color[0], color[1], color[2], 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.6}}],
        "buffers": [{"byteLength": len(bin_chunk)}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": len(pos_bytes), "target": 34962},
            {"buffer": 0, "byteOffset": len(pos_bytes), "byteLength": len(nrm_bytes), "target": 34962},
            {"buffer": 0, "byteOffset": len(pos_bytes) + len(nrm_bytes), "byteLength": len(indices) * 2, "target": 34963},
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": len(positions), "type": "VEC3", "min": mins, "max": maxs},
            {"bufferView": 1, "componentType": 5126, "count": len(normals), "type": "VEC3"},
            {"bufferView": 2, "componentType": 5123, "count": len(indices), "type": "SCALAR"},
        ],
    }
    json_chunk = json.dumps(gltf, separators=(",", ":")).encode("utf-8")
    json_chunk += b" " * ((4 - len(json_chunk) % 4) % 4)
    total = 12 + 8 + len(json_chunk) + 8 + len(bin_chunk)
    return (
        struct.pack("<III", 0x46546C67, 2, total)
        + struct.pack("<II", len(json_chunk), 0x4E4F534A) + json_chunk
        + struct.pack("<II", len(bin_chunk), 0x004E4942) + bin_chunk
    )


def color_from_inputs(inputs):
    """A stable, pleasant colour derived from the input, so different images look different."""
    h = hashlib.sha256()
    for item in inputs:
        if item.get("path"):
            with open(item["path"], "rb") as f:
                h.update(f.read(1 << 20))
        elif item.get("text"):
            h.update(item["text"].encode("utf-8"))
    hue = h.digest()[0] / 255.0
    # HSV(hue, 0.55, 0.9) -> RGB
    i = int(hue * 6) % 6
    f = hue * 6 - int(hue * 6)
    v, s = 0.9, 0.55
    p, q, t = v * (1 - s), v * (1 - s * f), v * (1 - s * (1 - f))
    return [(v, t, p), (q, v, p), (p, v, t), (p, q, v), (t, p, v), (v, p, q)][i]


# ---------------------------------------------------------------- main

def main():
    global HELPER
    if len(sys.argv) != 3 or sys.argv[1] != "--job":
        print("usage: run_adapter.py --job <job.json>", file=sys.stderr)
        return 2
    with open(sys.argv[2], "r", encoding="utf-8") as f:
        job = json.load(f)

    params = job.get("params", {})
    steps = int(params.get("steps", 20))
    step_ms = int(params.get("step_ms", 150))
    size = float(params.get("size", 1.0))
    shape = str(params.get("shape", "cube"))
    texture = bool(params.get("texture", False))
    fail_at = int(params.get("fail_at_step", 0))
    out_dir = job["output_dir"]
    work_dir = job.get("work_dir") or out_dir

    signal.signal(signal.SIGTERM, on_signal)
    if hasattr(signal, "SIGBREAK"):  # Windows CTRL_BREAK
        signal.signal(signal.SIGBREAK, on_signal)
    threading.Thread(target=watch_stdin, daemon=True).start()

    inputs = job.get("inputs", [])
    log("mock adapter starting: shape=%s steps=%d inputs=%d" % (shape, steps, len(inputs)))

    # A child process standing in for a model server. Killing the job must kill it too.
    HELPER = subprocess.Popen(
        [sys.executable, "-c", "import time\nwhile True: time.sleep(1)"],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    with open(os.path.join(work_dir, "helper.pid"), "w", encoding="utf-8") as f:
        f.write(str(HELPER.pid))

    try:
        emit({"type": "stage", "name": "load", "total": 5})
        for i in range(1, 6):
            sleep_step(step_ms)
            emit({"type": "progress", "step": i, "message": "Loading weights"})

        emit({"type": "stage", "name": "shape", "total": steps})
        for i in range(1, steps + 1):
            sleep_step(step_ms)
            if fail_at and i == fail_at:
                emit({"type": "error", "msg": "Mock failure at step %d (fail_at_step)" % i})
                print("simulated failure: fail_at_step=%d" % i, file=sys.stderr)
                return 1
            emit({"type": "progress", "step": i})

        if texture:
            tsteps = max(1, steps // 2)
            emit({"type": "stage", "name": "texture", "total": tsteps})
            for i in range(1, tsteps + 1):
                sleep_step(step_ms)
                emit({"type": "progress", "step": i})

        emit({"type": "stage", "name": "export", "total": 1})
        glb = build_glb(shape_faces(shape, size), color_from_inputs(inputs))
        path = os.path.join(out_dir, "model.glb")
        with open(path, "wb") as f:
            f.write(glb)
        emit({"type": "progress", "step": 1, "message": "Wrote %d bytes" % len(glb)})
        emit({"type": "output", "path": "model.glb"})
        return 0
    except KeyboardInterrupt:
        log("cancelled", "warn")
        return 130
    finally:
        stop_helper()


if __name__ == "__main__":
    sys.exit(main())
