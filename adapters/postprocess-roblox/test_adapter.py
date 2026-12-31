"""Tests for the Roblox post-process adapter. Run: python test_adapter.py

They need Blender: `MESHBRIDGE_BLENDER`, on PATH or in its usual folder. Without it they are skipped.
"""
import glob
import json
import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import unittest
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "postprocess-generic"))
import meshtools  # noqa: E402

ADAPTER = os.path.join(HERE, "run_adapter.py")
DEFAULTS = {"max_triangles": 10000, "texture_size": 256, "bake_detail": True, "fill_holes": True, "size_studs": 10.0}
RED, BLUE = (255, 0, 0), (0, 0, 255)


def find_blender():
    usual = ["/Applications/Blender.app/Contents/MacOS/Blender"]
    usual += sorted(glob.glob(r"C:\Program Files\Blender Foundation\Blender *\blender.exe"), reverse=True)
    for path in [os.environ.get("MESHBRIDGE_BLENDER"), shutil.which("blender")] + usual:
        if path and os.path.isfile(path):
            return path
    return None


BLENDER = find_blender()


# ---------------------------------------------------------------- pictures

def write_png(width, height, pixel):
    rows = b"".join(b"\x00" + b"".join(bytes(pixel(x, y)) for x in range(width)) for y in range(height))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


class Png:
    """Just enough of a PNG reader for what Blender writes: 8 bits, not interlaced."""

    def __init__(self, data):
        at, packed = 8, b""
        while at < len(data):
            length, kind = struct.unpack(">I4s", data[at:at + 8])
            body = data[at + 8:at + 8 + length]
            if kind == b"IHDR":
                self.width, self.height, depth, color = struct.unpack(">IIBB", body[:10])
                assert depth == 8 and color in (2, 6), (depth, color)
                self.channels = 3 if color == 2 else 4
            elif kind == b"IDAT":
                packed += body
            at += 12 + length
        raw, stride, n = zlib.decompress(packed), self.width * self.channels, self.channels
        self.rows, last = [], bytearray(stride)
        for y in range(self.height):
            start = y * (stride + 1)
            method, row = raw[start], bytearray(raw[start + 1:start + 1 + stride])
            for i in range(stride):
                a = row[i - n] if i >= n else 0
                b, c = last[i], last[i - n] if i >= n else 0
                if method == 1:
                    row[i] = (row[i] + a) & 255
                elif method == 2:
                    row[i] = (row[i] + b) & 255
                elif method == 3:
                    row[i] = (row[i] + (a + b) // 2) & 255
                elif method == 4:
                    p = a + b - c
                    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                    row[i] = (row[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
            self.rows.append(row)
            last = row

    def at(self, u, v):
        x = min(self.width - 1, max(0, int(u * self.width)))
        y = min(self.height - 1, max(0, int(v * self.height)))
        return tuple(self.rows[y][x * self.channels:x * self.channels + 3])


# ---------------------------------------------------------------- models

def sphere(rings=100, around=200, skip=()):
    """A closed ball of radius 1 (with a UV seam), away from the origin. Two triangles per patch."""
    mesh = meshtools.Mesh()
    mesh.uvs, triangles = [], []
    for r in range(rings + 1):
        for a in range(around + 1):
            up, turn = math.pi * r / rings, 2 * math.pi * (a % around) / around
            mesh.positions.append((3 + math.sin(up) * math.cos(turn), 5 + math.cos(up), math.sin(up) * math.sin(turn)))
            mesh.uvs.append((a / around, r / rings))
    for r in range(rings):
        for a in range(around):
            i, below = r * (around + 1) + a, (r + 1) * (around + 1) + a
            if (r, a) in skip:
                continue
            if r > 0:
                triangles.append((i, i + 1, below))
            if r < rings - 1:
                triangles.append((i + 1, below + 1, below))
    mesh.groups = [(None, [i for t in triangles for i in t])]
    return mesh


def split_by_height(mesh, top, bottom):
    """The upper half gets one material, the lower half another."""
    idx, halves = mesh.groups[0][1], ([], [])
    for t in range(0, len(idx), 3):
        height = sum(mesh.positions[i][1] for i in idx[t:t + 3]) / 3
        halves[0 if height > 5 else 1].extend(idx[t:t + 3])
    mesh.materials = [top, bottom]
    mesh.groups = [(0, halves[0]), (1, halves[1])]
    return mesh


def material(color=(1, 1, 1), roughness=0.5, metallic=0.0, **more):
    return dict({"pbrMetallicRoughness": {"baseColorFactor": [*color, 1], "roughnessFactor": roughness, "metallicFactor": metallic}}, **more)


def open_edges(mesh):
    """Edges with a triangle on one side only, once vertices in the same place count as one."""
    key = [tuple(round(c, 4) for c in p) for p in mesh.positions]
    sides = {}
    for _, idx in mesh.groups:
        for t in range(0, len(idx), 3):
            for a, b in ((0, 1), (1, 2), (2, 0)):
                edge = frozenset((key[idx[t + a]], key[idx[t + b]]))
                sides[edge] = sides.get(edge, 0) + 1
    return sum(1 for edge, n in sides.items() if n == 1 and len(edge) == 2)


@unittest.skipUnless(BLENDER, "needs Blender")
class RobloxTests(unittest.TestCase):
    def setUp(self):
        # Spaces and non-ASCII on purpose: paths like these must work on every OS.
        self.tmp = tempfile.mkdtemp(prefix="mesh bridge ü ")
        self.out = os.path.join(self.tmp, "out")
        os.makedirs(self.out)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def start(self, path, **params):
        """The same command the generator uses (`worker_spec` in engine.rs)."""
        job = {"job_id": "t", "stage": "postprocess", "output_dir": self.out, "work_dir": self.tmp, "params": dict(DEFAULTS, **params),
               "inputs": [{"kind": "mesh", "name": os.path.basename(path), "path": path, "text": None}]}
        job_path = os.path.join(self.tmp, "job.json")
        with open(job_path, "w", encoding="utf-8") as f:
            json.dump(job, f)
        command = [BLENDER, "--background", "--factory-startup", "--python-exit-code", "1", "--python", ADAPTER, "--", "--job", job_path]
        return subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def finish(self, process):
        out, err = process.communicate(timeout=180)
        self.stderr = err.decode("utf-8", "replace")
        events = [json.loads(line) for line in out.decode("utf-8", "replace").splitlines() if line.startswith("{")]
        return process.returncode, events

    def save(self, mesh):
        path = os.path.join(self.tmp, "Modell ü.glb")
        meshtools.write_glb(mesh, path)
        return path

    def convert(self, mesh, **params):
        """Runs the adapter and returns the resulting mesh, which has to be fit for Roblox."""
        path = mesh if isinstance(mesh, str) else self.save(mesh)
        code, self.events = self.finish(self.start(path, **params))
        self.assertEqual(code, 0, self.stderr + str(self.events))
        self.assertEqual([e["path"] for e in self.events if e["type"] == "output"], ["model.glb"])
        self.assertNotIn("Traceback", self.stderr)
        result = meshtools.load_glb(os.path.join(self.out, "model.glb"))
        self.assertLessEqual(result.triangle_count(), 20000)
        self.assertEqual(len(result.groups), 1, "one material only")
        return result

    def picture(self, mesh, *where):
        """The texture a material uses, or None."""
        found = mesh.materials[mesh.groups[0][0]]
        for key in where:
            found = found.get(key)
            if found is None:
                return None
        return Png(mesh.images[mesh.textures[found["index"]]["source"]]["data"])

    def base_color(self, mesh):
        return self.picture(mesh, "pbrMetallicRoughness", "baseColorTexture")

    def assert_colors(self, mesh, expected, margin=0.06):
        """Checks the texture at the middle of every triangle. `expected` gets a point on a ball of radius 1."""
        picture, wrong, checked = self.base_color(mesh), 0, 0
        self.assertIsNotNone(picture, "no colour texture")
        idx = mesh.groups[0][1]
        for t in range(0, len(idx), 3):
            corners = idx[t:t + 3]
            x, y, z = (sum(mesh.positions[i][k] for i in corners) / 3 for k in range(3))
            u, v = (sum(mesh.uvs[i][k] for i in corners) / 3 for k in range(2))
            want = expected(x / 5, y / 5 - 1, z / 5, margin)
            if want is None:  # too close to where two colours meet
                continue
            checked += 1
            wrong += any(abs(a - b) > 25 for a, b in zip(picture.at(u, v), want))
        self.assertGreater(checked, 500)
        self.assertLessEqual(wrong / checked, 0.005, "%d of %d triangles have the wrong colour" % (wrong, checked))

    @staticmethod
    def red_above_blue(x, y, z, margin):
        return None if abs(y) < margin else RED if y > 0 else BLUE

    def test_dense_model_gets_small_and_placed(self):
        source = sphere()
        source.materials, source.groups = [material((0.2, 0.4, 0.6), 0.3)], [(0, source.groups[0][1])]
        self.assertEqual(source.triangle_count(), 39600)
        mesh = self.convert(source, max_triangles=2000, size_studs=12)
        self.assertLessEqual(mesh.triangle_count(), 2000)
        self.assertGreater(mesh.triangle_count(), 1900)
        self.assertEqual(open_edges(mesh), 0)
        (x0, y0, z0), (x1, y1, z1) = mesh.bounds()
        self.assertAlmostEqual(max(x1 - x0, y1 - y0, z1 - z0), 12, places=3)
        self.assertAlmostEqual(y0, 0, places=4)
        self.assertAlmostEqual((x0 + x1) / 2, 0, places=4)
        self.assertAlmostEqual((z0 + z1) / 2, 0, places=4)
        self.assertTrue(all(-1e-4 <= c <= 1 + 1e-4 for uv in mesh.uvs for c in uv))
        # One plain colour needs no texture, but the lost roundness goes into a normal map.
        look = mesh.materials[0]["pbrMetallicRoughness"]
        for got, want in zip(look["baseColorFactor"], (0.2, 0.4, 0.6)):
            self.assertAlmostEqual(got, want, places=3)
        self.assertAlmostEqual(look["roughnessFactor"], 0.3, places=3)
        self.assertIsNone(self.base_color(mesh))
        normals = self.picture(mesh, "normalTexture")
        self.assertEqual((normals.width, normals.height), (256, 256))
        blue = [row[i + 2] for row in normals.rows for i in range(0, len(row), normals.channels)]
        self.assertGreater(min(blue), 150, "the detail of a ball never points far off its surface")

    def test_several_materials_become_one_texture(self):
        mesh = self.convert(split_by_height(sphere(), material((1, 0, 0)), material((0, 0, 1))), max_triangles=3000)
        self.assert_colors(mesh, self.red_above_blue)

    def test_texture_survives(self):
        source = sphere()
        source.images = [{"data": write_png(64, 64, lambda x, y: RED if y < 32 else BLUE), "mimeType": "image/png"}]
        source.textures = [{"source": 0}]
        source.materials = [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 0}}]
        source.groups = [(0, source.groups[0][1])]
        mesh = self.convert(source, max_triangles=3000, bake_detail=False)
        self.assert_colors(mesh, self.red_above_blue)
        self.assertIsNone(self.picture(mesh, "normalTexture"))

    def test_vertex_colors_become_a_texture(self):
        path = self.save(sphere())
        with open(path, "rb") as f:
            gltf, binary = meshtools.read_glb_container(f.read())
        heights = [p[1] for p in meshtools.load_glb(path).positions]
        colors = b"".join(bytes((*(RED if y > 5 else BLUE), 255)) for y in heights)
        gltf["bufferViews"].append({"buffer": 0, "byteOffset": len(binary), "byteLength": len(colors)})
        gltf["accessors"].append({"bufferView": len(gltf["bufferViews"]) - 1, "componentType": 5121, "normalized": True,
                                  "count": len(heights), "type": "VEC4"})
        gltf["meshes"][0]["primitives"][0]["attributes"]["COLOR_0"] = len(gltf["accessors"]) - 1
        binary = bytes(binary) + colors
        gltf["buffers"][0]["byteLength"] = len(binary)
        text = json.dumps(gltf).encode()
        text += b" " * (-len(text) % 4)
        with open(path, "wb") as f:
            f.write(struct.pack("<III", 0x46546C67, 2, 28 + len(text) + len(binary)))
            f.write(struct.pack("<II", len(text), 0x4E4F534A) + text + struct.pack("<II", len(binary), 0x004E4942) + binary)
        self.assert_colors(self.convert(path, max_triangles=3000), self.red_above_blue)

    def test_metal_and_roughness_survive(self):
        source = split_by_height(sphere(), material(roughness=0.2, metallic=1.0), material(roughness=0.8, metallic=0.0))
        mesh = self.convert(source, max_triangles=2000)
        self.assertIsNone(self.base_color(mesh), "both halves have the same colour")
        shine = self.picture(mesh, "pbrMetallicRoughness", "metallicRoughnessTexture")
        seen = {(round(row[i + 1] / 255, 1), round(row[i + 2] / 255, 1)) for row in shine.rows for i in range(0, len(row), shine.channels)}
        self.assertTrue({(0.2, 1.0), (0.8, 0.0)} <= seen, seen)

    def test_small_model_keeps_its_shape(self):
        source = sphere(10, 20)
        source.images = [{"data": write_png(512, 512, lambda x, y: RED if y < 256 else BLUE), "mimeType": "image/png"}]
        source.textures = [{"source": 0}]
        source.materials = [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 0}}]
        source.groups = [(0, source.groups[0][1])]
        mesh = self.convert(source, size_studs=0)
        self.assertEqual(mesh.triangle_count(), source.triangle_count())
        used = {tuple(round(c, 4) for c in source.uvs[i]) for i in source.groups[0][1]}
        self.assertEqual({tuple(round(c, 4) for c in uv) for uv in mesh.uvs}, used)
        self.assertEqual(self.base_color(mesh).width, 256)
        (_, y0, _), (_, y1, _) = mesh.bounds()
        self.assertAlmostEqual(y1 - y0, 2, places=4)  # 0 studs: the size it had

    def test_small_holes_are_filled(self):
        holes = {(50, 10), (50, 11), (30, 100)}
        self.assertEqual(open_edges(self.convert(sphere(skip=holes), max_triangles=2000)), 0)
        self.assertGreater(open_edges(self.convert(sphere(skip=holes), max_triangles=2000, fill_holes=False)), 0)
        self.assertTrue(any("openings" in e.get("msg", "") for e in self.events))

    def test_unreadable_model_is_a_clear_failure(self):
        path = os.path.join(self.tmp, "broken.glb")
        with open(path, "wb") as f:
            f.write(b"not a model")
        code, events = self.finish(self.start(path))
        self.assertEqual(code, 1)
        errors = [e["msg"] for e in events if e["type"] == "error"]
        self.assertEqual(len(errors), 1)
        self.assertIn("Can't read broken.glb", errors[0])
        self.assertFalse(any(e["type"] == "output" for e in events))

    def test_cancel_stops_it(self):
        process = self.start(self.save(sphere(400, 800)))
        while b'"load"' not in process.stdout.readline():
            self.assertIsNone(process.poll())
        started = time.monotonic()
        process.stdin.write(b'{"type":"cancel"}\n')
        process.stdin.flush()
        self.assertEqual(process.wait(timeout=30), 130)
        self.assertLess(time.monotonic() - started, 5)
        for pipe in (process.stdin, process.stdout, process.stderr):
            pipe.close()
        self.assertEqual(os.listdir(self.out), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
