#!/usr/bin/env python3
"""Generic post-process adapter for meshbridge.

Takes the mesh from the previous stage, cleans it up (merge vertices, remove degenerate
triangles, recenter, scale) and exports GLB or OBJ. Standard library only; Python 3.9+.
"""
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import meshtools  # noqa: E402


def emit(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def log(msg, level="info"):
    emit({"type": "log", "level": level, "msg": msg})


def main():
    if len(sys.argv) != 3 or sys.argv[1] != "--job":
        print("usage: run_adapter.py --job <job.json>", file=sys.stderr)
        return 2
    with open(sys.argv[2], "r", encoding="utf-8") as f:
        job = json.load(f)
    params = job.get("params", {})
    out_dir = job["output_dir"]

    meshes = [i for i in job.get("inputs", []) if i.get("kind") == "mesh" and i.get("path")]
    model = next((i for i in meshes if i["path"].lower().endswith((".glb", ".obj"))), None)
    if model is None:
        emit({"type": "error", "msg": "No .glb or .obj input to post-process"})
        return 1

    started = time.monotonic()
    emit({"type": "stage", "name": "load", "total": 1})
    try:
        mesh = meshtools.load_mesh(model["path"])
    except meshtools.MeshError as e:
        emit({"type": "error", "msg": "Can't read %s: %s" % (model.get("name") or os.path.basename(model["path"]), e)})
        return 1
    emit({"type": "progress", "step": 1, "message": "%d vertices, %d triangles" % (len(mesh.positions), mesh.triangle_count())})

    emit({"type": "stage", "name": "clean", "total": 3})
    removed = meshtools.weld(mesh, str(params.get("weld", "exact")))
    emit({"type": "progress", "step": 1, "message": "Merged %d vertices" % removed})
    if params.get("remove_degenerate", True):
        dropped = meshtools.remove_degenerate(mesh)
    else:
        dropped = 0
        meshtools.compact(mesh)
    emit({"type": "progress", "step": 2, "message": "Removed %d degenerate triangles" % dropped})
    meshtools.recenter(mesh, str(params.get("center", "bottom")), float(params.get("scale", 1.0)))
    emit({"type": "progress", "step": 3, "message": "Recentred"})
    if not mesh.groups:
        emit({"type": "error", "msg": "Nothing left after cleanup (every triangle was degenerate)"})
        return 1

    fmt = str(params.get("format", "glb")).lower()
    emit({"type": "stage", "name": "export", "total": 1})
    if fmt == "obj":
        files = meshtools.write_obj(mesh, os.path.join(out_dir, "model.obj"))
    else:
        files = meshtools.write_glb(mesh, os.path.join(out_dir, "model.glb"))
    emit({"type": "progress", "step": 1, "message": "%d vertices, %d triangles" % (len(mesh.positions), mesh.triangle_count())})
    for path in files:
        emit({"type": "output", "path": os.path.basename(path)})
    log("done in %.2fs" % (time.monotonic() - started))
    return 0


if __name__ == "__main__":
    sys.exit(main())
