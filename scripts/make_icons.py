"""Draws the two app icons (1024x1024 PNG, stdlib only). Then run `pnpm tauri icon app-icon.png`
in each app folder to produce every size Tauri needs.

    python3 scripts/make_icons.py
"""
import struct
import zlib
from pathlib import Path

SIZE = 1024
SS = 2  # supersampling per axis

ROOT = Path(__file__).resolve().parent.parent
ICONS = {
    ROOT / "apps" / "generator" / "src-tauri" / "app-icon.png": ((22, 150, 120), (12, 92, 84)),  # green: the GPU box
    ROOT / "apps" / "dev" / "src-tauri" / "app-icon.png": ((64, 128, 236), (34, 72, 170)),  # blue: the dev app
}


def inside_rounded(x, y, m, r):
    lo, hi = m, SIZE - m
    if x < lo or x > hi or y < lo or y > hi:
        return False
    cx = min(max(x, lo + r), hi - r)
    cy = min(max(y, lo + r), hi - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r


def inside_poly(x, y, pts):
    n = len(pts)
    ok = False
    j = n - 1
    for i in range(n):
        xi, yi = pts[i]
        xj, yj = pts[j]
        if (yi > y) != (yj > y) and x < (xj - xi) * (y - yi) / (yj - yi) + xi:
            ok = not ok
        j = i
    return ok


def cube_faces():
    c = SIZE / 2
    s = 250  # half width of the cube
    h = s * 0.58
    top = [(c, c - 2 * h - 20), (c + s, c - h - 20), (c, c - 20), (c - s, c - h - 20)]
    left = [(c - s, c - h - 20), (c, c - 20), (c, c + 2 * h - 20 + 30), (c - s, c + h - 20 + 30)]
    right = [(c + s, c - h - 20), (c, c - 20), (c, c + 2 * h - 20 + 30), (c + s, c + h - 20 + 30)]
    return [(top, 1.0), (left, 0.78), (right, 0.6)]


def render(path, light, dark):
    faces = cube_faces()
    margin, radius = 70, 200
    rows = []
    for py in range(SIZE):
        row = bytearray([0])  # filter type 0
        t = py / SIZE
        bg = tuple(round(light[k] * (1 - t) + dark[k] * t) for k in range(3))
        for px in range(SIZE):
            acc = [0.0, 0.0, 0.0, 0.0]
            for sy in range(SS):
                for sx in range(SS):
                    x = px + (sx + 0.5) / SS
                    y = py + (sy + 0.5) / SS
                    if not inside_rounded(x, y, margin, radius):
                        continue
                    col = bg
                    for pts, shade in faces:
                        if inside_poly(x, y, pts):
                            v = round(255 * shade)
                            col = (v, v, v)
                            break
                    acc[0] += col[0]
                    acc[1] += col[1]
                    acc[2] += col[2]
                    acc[3] += 255
            n = SS * SS
            a = acc[3] / n
            if a == 0:
                row += b"\0\0\0\0"
            else:
                row += bytes((round(acc[0] / (acc[3] / 255)), round(acc[1] / (acc[3] / 255)), round(acc[2] / (acc[3] / 255)), round(a)))
        rows.append(bytes(row))
    raw = b"".join(rows)

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
    path.write_bytes(png)
    print("wrote", path)


if __name__ == "__main__":
    for p, (light, dark) in ICONS.items():
        render(p, light, dark)
