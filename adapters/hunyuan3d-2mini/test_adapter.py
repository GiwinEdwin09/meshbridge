#!/usr/bin/env python3
"""Tests that need no GPU, model or network. The picture and decoder tests need the adapter's
packages, so they only run in its own environment."""
import contextlib
import hashlib
import http.server
import importlib.util
import io
import os
import subprocess
import sys
import tempfile
import threading
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import fetch_model  # noqa: E402

DATA = bytes(range(256)) * 20_000
HAS_TORCH = bool(importlib.util.find_spec("torch"))
HAS_IMAGING = all(importlib.util.find_spec(m) for m in ("PIL", "numpy"))


class Server(http.server.BaseHTTPRequestHandler):
    """Serves DATA with range support, but hangs up after a third of it the first two times."""

    requests = []

    def do_GET(self):
        range_header = self.headers.get("Range")
        start = int(range_header[len("bytes="):-1]) if range_header else 0
        Server.requests.append(start)
        self.send_response(206 if range_header else 200)
        self.send_header("Content-Length", str(len(DATA) - start))
        self.end_headers()
        end = start + len(DATA) // 3 if len(Server.requests) <= 2 else len(DATA)
        self.wfile.write(DATA[start:end])
        self.close_connection = True

    def log_message(self, *_):
        pass


class CancelTests(unittest.TestCase):
    def test_libraries_can_look_at_stdin_while_we_wait_for_a_cancel(self):
        # os.dup stands in for importing NumPy: on Windows both hang while a thread reads stdin.
        code = "import os, time, run_adapter as a; a.watch_for_cancel(); time.sleep(0.5); os.dup(0); a.log('loaded'); time.sleep(60)"
        worker = subprocess.Popen([sys.executable, "-c", code], cwd=HERE, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        stuck = threading.Timer(20, worker.kill)
        stuck.start()
        try:
            self.assertIn("loaded", worker.stdout.readline())
            worker.stdin.write('{"type":"cancel"}\n')
            worker.stdin.flush()
            self.assertEqual(worker.wait(), 130)
        finally:
            stuck.cancel()
            worker.kill()
            worker.communicate()


@unittest.skipUnless(HAS_TORCH, "needs PyTorch")
class DecoderTests(unittest.TestCase):
    def test_same_surface_as_checking_every_point(self):
        # In its own process, because importing run_adapter redirects stdout.
        code = """if True:
            import torch, run_adapter as a
            def shape(queries, latents):  # a ball with a thin wire through it, cut off at -1 and 1
                x, y, z = queries.double().unbind(-1)
                ball = 0.5 - (x * x + y * y + z * z).sqrt()
                wire = 0.02 - (y * y + z * z).sqrt().maximum(x.abs() - 0.9)
                asked.append(queries.shape[1])
                return (ball.maximum(wire) * 20).clamp(-1, 1)[..., None]
            asked = []
            got = a.decode_near_surface(torch.zeros(1, dtype=torch.float64), shape, 64, 5000, 1.01)[0]
            points = sum(asked)
            axis = torch.linspace(-1.01, 1.01, 65, dtype=torch.float64)
            full = shape(torch.cartesian_prod(axis, axis, axis)[None], None).view(65, 65, 65)
            crossing = torch.zeros_like(full, dtype=torch.bool)
            for d in range(3):  # the points marching cubes uses: either side of a sign change
                change = (full.narrow(d, 0, 64) > 0) != (full.narrow(d, 1, 64) > 0)
                crossing.narrow(d, 0, 64).logical_or_(change)
                crossing.narrow(d, 1, 64).logical_or_(change)
            assert ((got > 0) == (full > 0)).all(), "inside and outside differ"
            moved = (got - full)[crossing].abs().max().item()
            assert moved < 1e-5, f"the surface moved by {moved}"
            assert points < full.numel() / 2, f"asked for {points} of {full.numel()} points"
            a.log("same")
        """
        result = subprocess.run([sys.executable, "-c", code], cwd=HERE, capture_output=True, text=True)
        self.assertIn('"same"', result.stdout, result.stderr)


class FetchTests(unittest.TestCase):
    def setUp(self):
        Server.requests = []
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Server)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_port}/model"
        self.dir = tempfile.TemporaryDirectory(prefix="mb tést ")
        self.path = os.path.join(self.dir.name, "sub", "model.bin")

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.dir.cleanup()

    def fetch(self, sha=hashlib.sha256(DATA).hexdigest()):
        with contextlib.redirect_stdout(io.StringIO()) as out:
            fetch_model.fetch(self.path, self.url, len(DATA), sha, wait=0)
        return out.getvalue()

    def test_continues_after_lost_connections(self):
        self.fetch()
        with open(self.path, "rb") as f:
            self.assertEqual(f.read(), DATA)
        self.assertEqual(Server.requests[0], 0)
        self.assertGreater(Server.requests[1], 0)
        self.assertGreater(Server.requests[2], Server.requests[1])
        self.assertFalse(os.path.exists(self.path + ".part"))

    def test_keeps_a_correct_file_and_replaces_a_damaged_one(self):
        self.fetch()
        before = len(Server.requests)
        self.fetch()
        self.assertEqual(len(Server.requests), before)
        with open(self.path, "r+b") as f:
            f.write(b"damaged")
        self.fetch()
        with open(self.path, "rb") as f:
            self.assertEqual(f.read(), DATA)

    def test_refuses_a_file_with_the_wrong_checksum(self):
        with self.assertRaisesRegex(fetch_model.InstallError, "damaged"):
            self.fetch(sha="0" * 64)
        self.assertEqual(os.listdir(os.path.dirname(self.path)), [])

    def test_every_file_is_pinned(self):
        for path, url, size, sha in fetch_model.FILES:
            self.assertTrue(url.startswith("https://"), path)
            self.assertGreater(size, 0, path)
            self.assertRegex(sha or "", r"^[0-9a-f]{64}$", path)


@unittest.skipUnless(HAS_IMAGING, "needs Pillow and numpy")
class PictureTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory(prefix="mb tést ")
        self.path = os.path.join(self.dir.name, "picture.png")
        # Importing the worker redirects this process's stdout to stderr, as it does in a job.
        import run_adapter

        self.worker = run_adapter

    def tearDown(self):
        self.dir.cleanup()

    def load(self, image, **save):
        image.save(self.path, **save)
        return self.worker.load_image(self.path, False, self.dir.name)

    def test_keeps_existing_transparency_and_drops_faint_leftovers(self):
        from PIL import Image

        image = Image.new("RGBA", (100, 100), (255, 0, 0, 5))
        image.paste((0, 255, 0, 255), (40, 40, 60, 60))
        self.assertTrue(self.worker.is_cut_out(image))
        self.assertEqual(self.load(image).getchannel("A").getbbox(), (40, 40, 60, 60))

    def test_an_opaque_picture_is_not_cut_out(self):
        from PIL import Image

        self.assertFalse(self.worker.is_cut_out(Image.new("RGB", (50, 50)).convert("RGBA")))

    def test_phone_photos_are_turned_upright_and_shrunk(self):
        from PIL import Image

        exif = Image.Exif()
        exif[0x0112] = 6  # taken with the phone held sideways
        self.assertEqual(self.load(Image.new("RGB", (4000, 3000)), exif=exif).size, (1152, 1536))

    def test_an_empty_picture_is_explained(self):
        from PIL import Image

        with self.assertRaisesRegex(self.worker.JobError, "Couldn't find an object"):
            self.load(Image.new("RGBA", (50, 50), (0, 0, 0, 0)))


if __name__ == "__main__":
    unittest.main()
