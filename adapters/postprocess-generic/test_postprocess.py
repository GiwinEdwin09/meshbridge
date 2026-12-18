"""Tests for the mock and generic post-process adapters. Run: python test_postprocess.py"""
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import meshtools  # noqa: E402

MOCK = os.path.join(HERE, "..", "mock", "run_adapter.py")
POST = os.path.join(HERE, "run_adapter.py")
ENV = dict(os.environ, PYTHONUNBUFFERED="1", PYTHONUTF8="1", PYTHONIOENCODING="utf-8")


def run_adapter(script, job, tmp):
    job_path = os.path.join(tmp, "job.json")
    with open(job_path, "w", encoding="utf-8") as f:
        json.dump(job, f)
    proc = subprocess.run([sys.executable, script, "--job", job_path], capture_output=True, text=True,
                          encoding="utf-8", env=ENV, timeout=120)
    events = [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]
    return proc.returncode, events, proc.stderr


class AdapterTests(unittest.TestCase):
    def setUp(self):
        # Spaces and non-ASCII on purpose: paths like these must work on every OS.
        self.tmp = tempfile.mkdtemp(prefix="mesh bridge ü ")
        self.out = os.path.join(self.tmp, "out")
        os.makedirs(self.out)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def make_mock_glb(self, shape="cube"):
        image = os.path.join(self.tmp, "input image.png")
        with open(image, "wb") as f:
            f.write(b"\x89PNG fake bytes")
        job = {"job_id": "t", "stage": "generate", "inputs": [{"kind": "image", "name": "input image.png", "path": image, "text": None}],
               "params": {"steps": 3, "step_ms": 0, "shape": shape, "size": 2.0}, "output_dir": self.out, "work_dir": self.tmp}
        code, events, stderr = run_adapter(MOCK, job, self.tmp)
        self.assertEqual(code, 0, stderr)
        self.assertEqual(events[-1], {"type": "output", "path": "model.glb"})
        stages = [e["name"] for e in events if e["type"] == "stage"]
        self.assertEqual(stages, ["load", "shape", "export"])
        return os.path.join(self.out, "model.glb")

    def test_mock_writes_valid_glb(self):
        path = self.make_mock_glb()
        mesh = meshtools.load_glb(path)
        self.assertEqual(len(mesh.positions), 24)
        self.assertEqual(mesh.triangle_count(), 12)
        mins, maxs = mesh.bounds()
        self.assertAlmostEqual(maxs[0] - mins[0], 2.0, places=5)

    def test_mock_fails_on_request(self):
        job = {"inputs": [{"kind": "text", "name": "prompt", "path": None, "text": "a chair"}],
               "params": {"steps": 5, "step_ms": 0, "fail_at_step": 2}, "output_dir": self.out, "work_dir": self.tmp}
        code, events, _ = run_adapter(MOCK, job, self.tmp)
        self.assertEqual(code, 1)
        self.assertTrue(any(e["type"] == "error" for e in events))

    def test_position_weld_and_bottom_center(self):
        src = self.make_mock_glb("cube")
        mesh = meshtools.load_glb(src)
        self.assertEqual(meshtools.weld(mesh, "position"), 16)  # 24 flat-shaded corners -> 8
        meshtools.remove_degenerate(mesh)
        meshtools.recenter(mesh, "bottom", 1.0)
        mins, maxs = mesh.bounds()
        self.assertAlmostEqual(mins[1], 0.0, places=6)
        self.assertAlmostEqual((mins[0] + maxs[0]) / 2, 0.0, places=6)
        out = os.path.join(self.out, "welded.glb")
        meshtools.write_glb(mesh, out)
        again = meshtools.load_glb(out)
        self.assertEqual(len(again.positions), 8)
        self.assertEqual(again.triangle_count(), 12)

    def test_degenerate_triangles_are_removed(self):
        mesh = meshtools.Mesh()
        mesh.positions = [(0, 0, 0), (1, 0, 0), (0, 1, 0), (2, 0, 0)]
        mesh.groups = [(None, [0, 1, 2, 0, 1, 3, 1, 1, 2])]  # second is zero-area, third repeats an index
        self.assertEqual(meshtools.remove_degenerate(mesh), 2)
        self.assertEqual(mesh.triangle_count(), 1)
        self.assertEqual(len(mesh.positions), 3)

    def test_node_transforms_are_applied(self):
        src = self.make_mock_glb()
        with open(src, "rb") as f:
            gltf, binary = meshtools.read_glb_container(f.read())
        gltf["nodes"][0]["translation"] = [10, 0, 0]
        mesh = meshtools.mesh_from_gltf(gltf, binary, self.tmp)
        mins, _ = mesh.bounds()
        self.assertAlmostEqual(mins[0], 9.0, places=5)

    def test_postprocess_adapter_glb_and_obj(self):
        src = self.make_mock_glb("pyramid")
        for fmt, expected in (("glb", ["model.glb"]), ("obj", ["model.obj", "model.mtl"])):
            out = os.path.join(self.tmp, "pp-" + fmt)
            os.makedirs(out)
            job = {"inputs": [{"kind": "mesh", "name": "model.glb", "path": src, "text": None}],
                   "params": {"weld": "exact", "center": "bottom", "scale": 2.0, "format": fmt, "remove_degenerate": True},
                   "output_dir": out, "work_dir": out}
            code, events, stderr = run_adapter(POST, job, self.tmp)
            self.assertEqual(code, 0, stderr)
            outputs = [e["path"] for e in events if e["type"] == "output"]
            self.assertEqual(outputs, expected)
            mesh = meshtools.load_mesh(os.path.join(out, expected[0]))
            self.assertEqual(mesh.triangle_count(), 6)
            mins, maxs = mesh.bounds()
            self.assertAlmostEqual(mins[1], 0.0, places=5)
            self.assertAlmostEqual(maxs[1], 4.0, places=4)  # size 2 pyramid, scaled x2

    def test_obj_keeps_material_colour(self):
        src = self.make_mock_glb()
        mesh = meshtools.load_glb(src)
        color = mesh.materials[0]["pbrMetallicRoughness"]["baseColorFactor"][:3]
        out = os.path.join(self.out, "m.obj")
        meshtools.write_obj(mesh, out)
        again = meshtools.load_obj(out)
        got = again.materials[0]["pbrMetallicRoughness"]["baseColorFactor"][:3]
        for a, b in zip(color, got):
            self.assertAlmostEqual(a, b, places=5)

    def test_rejects_non_glb(self):
        bad = os.path.join(self.tmp, "bad.glb")
        with open(bad, "wb") as f:
            f.write(struct.pack("<III", 0, 2, 12) + b"\x00" * 16)
        with self.assertRaises(meshtools.MeshError):
            meshtools.load_glb(bad)


if __name__ == "__main__":
    unittest.main(verbosity=2)
