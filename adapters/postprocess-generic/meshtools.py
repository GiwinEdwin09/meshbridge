"""Small, dependency-free mesh tools for the generic post-process adapter.

Reads GLB (glTF 2.0 binary) and OBJ, cleans the geometry, and writes GLB or OBJ. Materials and
textures are carried through. Standard library only; Python 3.9+.

The mesh is flattened into one vertex array with one triangle list per material, with node
transforms applied, which is what game engines expect from a single generated asset.
"""
import base64
import json
import math
import os
import struct

GLB_MAGIC = 0x46546C67
CHUNK_JSON = 0x4E4F534A
CHUNK_BIN = 0x004E4942

COMPONENTS = {5120: ("b", 1), 5121: ("B", 1), 5122: ("h", 2), 5123: ("H", 2), 5125: ("I", 4), 5126: ("f", 4)}
NORMALIZE_DIV = {5120: 127.0, 5121: 255.0, 5122: 32767.0, 5123: 65535.0}
TYPE_SIZE = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4, "MAT2": 4, "MAT3": 9, "MAT4": 16}
TEXTURE_SLOTS = ("baseColorTexture", "metallicRoughnessTexture")
MATERIAL_TEXTURE_SLOTS = ("normalTexture", "occlusionTexture", "emissiveTexture")
UNSUPPORTED_EXTENSIONS = ("KHR_draco_mesh_compression", "EXT_meshopt_compression", "KHR_mesh_quantization")


class MeshError(Exception):
    pass


class Mesh:
    def __init__(self):
        self.positions = []  # [(x, y, z)]
        self.normals = None  # [(x, y, z)] or None
        self.uvs = None  # [(u, v)] or None (glTF convention: v down)
        self.groups = []  # [(material_index or None, [i0, i1, i2, ...])]
        self.materials = []  # glTF material dicts
        self.textures = []  # glTF texture dicts
        self.samplers = []  # glTF sampler dicts
        self.images = []  # {"data": bytes, "mimeType": str, "name": str}
        self.extensions_used = []

    def triangle_count(self):
        return sum(len(idx) // 3 for _, idx in self.groups)

    def bounds(self):
        if not self.positions:
            return (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)
        mins = tuple(min(p[k] for p in self.positions) for k in range(3))
        maxs = tuple(max(p[k] for p in self.positions) for k in range(3))
        return mins, maxs

    def diagonal(self):
        mins, maxs = self.bounds()
        return math.sqrt(sum((maxs[k] - mins[k]) ** 2 for k in range(3))) or 1.0


# ------------------------------------------------------------------ math

def mat_identity():
    return [1.0, 0, 0, 0, 0, 1.0, 0, 0, 0, 0, 1.0, 0, 0, 0, 0, 1.0]


def mat_mul(a, b):
    """Column-major 4x4 multiply: a * b."""
    out = [0.0] * 16
    for c in range(4):
        for r in range(4):
            out[c * 4 + r] = sum(a[k * 4 + r] * b[c * 4 + k] for k in range(4))
    return out


def mat_from_trs(t, r, s):
    x, y, z, w = r
    sx, sy, sz = s
    return [
        (1 - 2 * (y * y + z * z)) * sx, (2 * (x * y + z * w)) * sx, (2 * (x * z - y * w)) * sx, 0.0,
        (2 * (x * y - z * w)) * sy, (1 - 2 * (x * x + z * z)) * sy, (2 * (y * z + x * w)) * sy, 0.0,
        (2 * (x * z + y * w)) * sz, (2 * (y * z - x * w)) * sz, (1 - 2 * (x * x + y * y)) * sz, 0.0,
        t[0], t[1], t[2], 1.0,
    ]


def transform_point(m, p):
    x, y, z = p
    return (
        m[0] * x + m[4] * y + m[8] * z + m[12],
        m[1] * x + m[5] * y + m[9] * z + m[13],
        m[2] * x + m[6] * y + m[10] * z + m[14],
    )


def normal_matrix(m):
    """Inverse-transpose of the upper 3x3, row-major 3x3 result."""
    a, b, c = m[0], m[4], m[8]
    d, e, f = m[1], m[5], m[9]
    g, h, i = m[2], m[6], m[10]
    det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)
    if abs(det) < 1e-20:
        return [a, b, c, d, e, f, g, h, i]
    inv = 1.0 / det
    # cofactor matrix / det == inverse transpose
    return [
        (e * i - f * h) * inv, -(d * i - f * g) * inv, (d * h - e * g) * inv,
        -(b * i - c * h) * inv, (a * i - c * g) * inv, -(a * h - b * g) * inv,
        (b * f - c * e) * inv, -(a * f - c * d) * inv, (a * e - b * d) * inv,
    ]


def transform_normal(nm, n):
    x, y, z = n
    return normalize((nm[0] * x + nm[1] * y + nm[2] * z, nm[3] * x + nm[4] * y + nm[5] * z, nm[6] * x + nm[7] * y + nm[8] * z))


def normalize(v):
    length = math.sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])
    if length < 1e-20:
        return (0.0, 1.0, 0.0)
    return (v[0] / length, v[1] / length, v[2] / length)


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


# ------------------------------------------------------------------ GLB reading

def read_glb_container(data):
    if len(data) < 20:
        raise MeshError("file is too small to be a GLB")
    magic, version, length = struct.unpack_from("<III", data, 0)
    if magic != GLB_MAGIC:
        raise MeshError("not a GLB file (bad magic)")
    if version != 2:
        raise MeshError("only glTF 2.0 GLB files are supported (got version %d)" % version)
    offset, gltf, binary = 12, None, b""
    while offset + 8 <= min(length, len(data)):
        chunk_len, chunk_type = struct.unpack_from("<II", data, offset)
        chunk = data[offset + 8: offset + 8 + chunk_len]
        if chunk_type == CHUNK_JSON:
            gltf = json.loads(chunk.decode("utf-8"))
        elif chunk_type == CHUNK_BIN and not binary:
            binary = chunk
        offset += 8 + chunk_len
    if gltf is None:
        raise MeshError("GLB has no JSON chunk")
    return gltf, binary


def _buffer_bytes(gltf, binary, base_dir, index, cache):
    if index in cache:
        return cache[index]
    buf = gltf["buffers"][index]
    uri = buf.get("uri")
    if uri is None:
        data = binary
    elif uri.startswith("data:"):
        data = base64.b64decode(uri.split(",", 1)[1])
    else:
        with open(os.path.join(base_dir, uri), "rb") as f:
            data = f.read()
    cache[index] = data
    return data


def _view_bytes(gltf, binary, base_dir, view_index, cache):
    view = gltf["bufferViews"][view_index]
    data = _buffer_bytes(gltf, binary, base_dir, view.get("buffer", 0), cache)
    start = view.get("byteOffset", 0)
    return data, start, view.get("byteLength", 0), view.get("byteStride")


def read_accessor(gltf, binary, base_dir, index, cache):
    acc = gltf["accessors"][index]
    ctype = acc["componentType"]
    fmt, csize = COMPONENTS[ctype]
    ncomp = TYPE_SIZE[acc["type"]]
    count = acc["count"]
    if "bufferView" in acc:
        data, start, _length, stride = _view_bytes(gltf, binary, base_dir, acc["bufferView"], cache)
        start += acc.get("byteOffset", 0)
        elem = csize * ncomp
        stride = stride or elem
        st = struct.Struct("<" + fmt * ncomp)
        if stride == elem:
            out = list(st.iter_unpack(data[start: start + elem * count]))
        else:
            out = [st.unpack_from(data, start + i * stride) for i in range(count)]
    else:
        out = [(0,) * ncomp] * count
    sparse = acc.get("sparse")
    if sparse:
        out = list(out)
        idx_info, val_info = sparse["indices"], sparse["values"]
        ifmt, isize = COMPONENTS[idx_info["componentType"]]
        idata, istart, _, _ = _view_bytes(gltf, binary, base_dir, idx_info["bufferView"], cache)
        istart += idx_info.get("byteOffset", 0)
        vdata, vstart, _, _ = _view_bytes(gltf, binary, base_dir, val_info["bufferView"], cache)
        vstart += val_info.get("byteOffset", 0)
        vst = struct.Struct("<" + fmt * ncomp)
        for i in range(sparse["count"]):
            target = struct.unpack_from("<" + ifmt, idata, istart + i * isize)[0]
            out[target] = vst.unpack_from(vdata, vstart + i * csize * ncomp)
    if acc.get("normalized") and ctype in NORMALIZE_DIV:
        div = NORMALIZE_DIV[ctype]
        out = [tuple(max(c / div, -1.0) for c in v) for v in out]
    return out


def _node_matrix(node):
    if "matrix" in node:
        return [float(x) for x in node["matrix"]]
    return mat_from_trs(node.get("translation", [0, 0, 0]), node.get("rotation", [0, 0, 0, 1]), node.get("scale", [1, 1, 1]))


def load_glb(path):
    with open(path, "rb") as f:
        data = f.read()
    gltf, binary = read_glb_container(data)
    return mesh_from_gltf(gltf, binary, os.path.dirname(os.path.abspath(path)))


def mesh_from_gltf(gltf, binary, base_dir):
    required = gltf.get("extensionsRequired", [])
    for ext in required:
        if ext in UNSUPPORTED_EXTENSIONS:
            raise MeshError("%s-compressed meshes are not supported; export the model uncompressed" % ext)

    cache = {}
    mesh = Mesh()
    mesh.materials = [dict(m) for m in gltf.get("materials", [])]
    mesh.textures = [dict(t) for t in gltf.get("textures", [])]
    mesh.samplers = [dict(s) for s in gltf.get("samplers", [])]
    mesh.extensions_used = [e for e in gltf.get("extensionsUsed", []) if e not in UNSUPPORTED_EXTENSIONS]
    for img in gltf.get("images", []):
        entry = {"name": img.get("name", ""), "mimeType": img.get("mimeType", "image/png"), "data": b""}
        if "bufferView" in img:
            data, start, length, _ = _view_bytes(gltf, binary, base_dir, img["bufferView"], cache)
            entry["data"] = bytes(data[start: start + length])
        elif img.get("uri", "").startswith("data:"):
            header, payload = img["uri"].split(",", 1)
            entry["data"] = base64.b64decode(payload)
            entry["mimeType"] = header[5:].split(";")[0] or entry["mimeType"]
        elif img.get("uri"):
            try:
                with open(os.path.join(base_dir, img["uri"]), "rb") as f:
                    entry["data"] = f.read()
            except OSError:
                pass
        mesh.images.append(entry)

    prims = []  # (world matrix, primitive)
    scene_index = gltf.get("scene", 0)
    scenes = gltf.get("scenes", [])
    nodes = gltf.get("nodes", [])
    if scenes:
        roots = scenes[min(scene_index, len(scenes) - 1)].get("nodes", [])
    else:
        children = {c for n in nodes for c in n.get("children", [])}
        roots = [i for i in range(len(nodes)) if i not in children]

    def visit(index, parent, depth):
        if depth > 64:
            raise MeshError("node hierarchy is too deep (cycle?)")
        node = nodes[index]
        world = mat_mul(parent, _node_matrix(node))
        if "mesh" in node:
            for prim in gltf["meshes"][node["mesh"]].get("primitives", []):
                prims.append((world, prim))
        for child in node.get("children", []):
            visit(child, world, depth + 1)

    for r in roots:
        visit(r, mat_identity(), 0)
    if not nodes and gltf.get("meshes"):  # meshes without nodes: take them as-is
        for m in gltf["meshes"]:
            for prim in m.get("primitives", []):
                prims.append((mat_identity(), prim))

    all_have_normals = all("NORMAL" in p["attributes"] for _, p in prims if p.get("mode", 4) == 4)
    all_have_uvs = all("TEXCOORD_0" in p["attributes"] for _, p in prims if p.get("mode", 4) == 4)
    mesh.normals = [] if all_have_normals else None
    mesh.uvs = [] if all_have_uvs else None
    groups = {}

    for world, prim in prims:
        if prim.get("mode", 4) != 4:
            continue  # points/lines/strips are not part of a game mesh
        attrs = prim["attributes"]
        if "POSITION" not in attrs:
            continue
        positions = read_accessor(gltf, binary, base_dir, attrs["POSITION"], cache)
        base = len(mesh.positions)
        mesh.positions.extend(transform_point(world, p) for p in positions)
        if mesh.normals is not None:
            nm = normal_matrix(world)
            mesh.normals.extend(transform_normal(nm, n) for n in read_accessor(gltf, binary, base_dir, attrs["NORMAL"], cache))
        if mesh.uvs is not None:
            mesh.uvs.extend((float(u[0]), float(u[1])) for u in read_accessor(gltf, binary, base_dir, attrs["TEXCOORD_0"], cache))
        if "indices" in prim:
            idx = [i[0] + base for i in read_accessor(gltf, binary, base_dir, prim["indices"], cache)]
        else:
            idx = list(range(base, base + len(positions)))
        idx = idx[: len(idx) - len(idx) % 3]
        # mirrored transforms flip winding
        det = world[0] * (world[5] * world[10] - world[9] * world[6]) - world[4] * (world[1] * world[10] - world[9] * world[2]) + world[8] * (world[1] * world[6] - world[5] * world[2])
        if det < 0:
            for t in range(0, len(idx), 3):
                idx[t + 1], idx[t + 2] = idx[t + 2], idx[t + 1]
        groups.setdefault(prim.get("material"), []).extend(idx)

    mesh.groups = list(groups.items())
    if not mesh.positions:
        raise MeshError("the model contains no triangle meshes")
    return mesh


# ------------------------------------------------------------------ OBJ reading

def load_obj(path):
    base_dir = os.path.dirname(os.path.abspath(path))
    vs, vts, vns = [], [], []
    mesh = Mesh()
    key_to_index = {}
    positions, uvs, normals = [], [], []
    has_uv, has_normal = True, True
    groups = {}
    mat_names = {}
    current = None
    mtl_files = []

    def resolve(i, n):
        i = int(i)
        return i - 1 if i > 0 else n + i

    with open(path, "r", encoding="utf-8", errors="replace") as f:
        for raw in f:
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split()
            tag = parts[0]
            if tag == "v":
                vs.append(tuple(float(x) for x in parts[1:4]))
            elif tag == "vt":
                vts.append((float(parts[1]), float(parts[2]) if len(parts) > 2 else 0.0))
            elif tag == "vn":
                vns.append(tuple(float(x) for x in parts[1:4]))
            elif tag == "mtllib":
                mtl_files.append(line[len("mtllib"):].strip())
            elif tag == "usemtl":
                name = line[len("usemtl"):].strip()
                current = mat_names.setdefault(name, len(mat_names))
            elif tag == "f":
                corners = []
                for c in parts[1:]:
                    bits = c.split("/")
                    vi = resolve(bits[0], len(vs))
                    ti = resolve(bits[1], len(vts)) if len(bits) > 1 and bits[1] else None
                    ni = resolve(bits[2], len(vns)) if len(bits) > 2 and bits[2] else None
                    if ti is None:
                        has_uv = False
                    if ni is None:
                        has_normal = False
                    key = (vi, ti, ni)
                    if key not in key_to_index:
                        key_to_index[key] = len(positions)
                        positions.append(vs[vi])
                        uvs.append((vts[ti][0], 1.0 - vts[ti][1]) if ti is not None else (0.0, 0.0))
                        normals.append(vns[ni] if ni is not None else (0.0, 0.0, 0.0))
                    corners.append(key_to_index[key])
                tri = groups.setdefault(current, [])
                for k in range(1, len(corners) - 1):
                    tri += [corners[0], corners[k], corners[k + 1]]

    mesh.positions = positions
    mesh.uvs = uvs if has_uv and positions else None
    mesh.normals = normals if has_normal and positions else None
    mesh.groups = list(groups.items())
    mesh.materials = [{"name": n, "pbrMetallicRoughness": {"baseColorFactor": [0.8, 0.8, 0.8, 1.0]}} for n in sorted(mat_names, key=mat_names.get)]
    for mtl in mtl_files:
        _apply_mtl(mesh, os.path.join(base_dir, mtl), mat_names)
    if not mesh.positions:
        raise MeshError("the OBJ contains no faces")
    return mesh


def _apply_mtl(mesh, path, mat_names):
    if not os.path.isfile(path):
        return
    current = None
    with open(path, "r", encoding="utf-8", errors="replace") as f:
        for raw in f:
            parts = raw.strip().split()
            if not parts:
                continue
            if parts[0] == "newmtl":
                current = mat_names.get(raw.strip()[len("newmtl"):].strip())
            elif current is None:
                continue
            elif parts[0] == "Kd" and len(parts) >= 4:
                pbr = mesh.materials[current].setdefault("pbrMetallicRoughness", {})
                alpha = pbr.get("baseColorFactor", [1, 1, 1, 1])[3]
                pbr["baseColorFactor"] = [float(parts[1]), float(parts[2]), float(parts[3]), alpha]
            elif parts[0] == "map_Kd":
                tex_path = os.path.join(os.path.dirname(path), raw.strip()[len("map_Kd"):].strip())
                if os.path.isfile(tex_path):
                    with open(tex_path, "rb") as tf:
                        data = tf.read()
                    mime = "image/jpeg" if tex_path.lower().endswith((".jpg", ".jpeg")) else "image/png"
                    mesh.images.append({"name": os.path.basename(tex_path), "mimeType": mime, "data": data})
                    mesh.textures.append({"source": len(mesh.images) - 1})
                    mesh.materials[current].setdefault("pbrMetallicRoughness", {})["baseColorTexture"] = {"index": len(mesh.textures) - 1}


def load_mesh(path):
    ext = os.path.splitext(path)[1].lower()
    if ext == ".glb":
        return load_glb(path)
    if ext == ".obj":
        return load_obj(path)
    raise MeshError("unsupported input format %r (expected .glb or .obj)" % ext)


# ------------------------------------------------------------------ cleanup

def weld(mesh, mode):
    """Merge duplicate vertices. mode: "exact" (position+normal+uv) or "position"."""
    if mode == "off":
        return 0
    if mode == "position":
        tol = mesh.diagonal() * 1e-6
        key_of = lambda i: tuple(int(round(c / tol)) for c in mesh.positions[i])
        mesh.uvs = None
        drop_textures(mesh)
    else:
        def key_of(i):
            k = tuple(round(c, 6) for c in mesh.positions[i])
            if mesh.normals is not None:
                k += tuple(round(c, 4) for c in mesh.normals[i])
            if mesh.uvs is not None:
                k += tuple(round(c, 6) for c in mesh.uvs[i])
            return k

    remap, seen = [], {}
    new_pos, new_nrm, new_uv = [], [], []
    for i in range(len(mesh.positions)):
        k = key_of(i)
        j = seen.get(k)
        if j is None:
            j = seen[k] = len(new_pos)
            new_pos.append(mesh.positions[i])
            if mesh.normals is not None:
                new_nrm.append(mesh.normals[i])
            if mesh.uvs is not None:
                new_uv.append(mesh.uvs[i])
        remap.append(j)
    removed = len(mesh.positions) - len(new_pos)
    mesh.positions = new_pos
    mesh.normals = new_nrm if mesh.normals is not None else None
    mesh.uvs = new_uv if mesh.uvs is not None else None
    mesh.groups = [(m, [remap[i] for i in idx]) for m, idx in mesh.groups]
    if mode == "position":
        mesh.normals = None  # recomputed as smooth normals at export
    return removed


def remove_degenerate(mesh):
    eps = (mesh.diagonal() * 1e-7) ** 2
    removed = 0
    groups = []
    for m, idx in mesh.groups:
        keep = []
        for t in range(0, len(idx) - 2, 3):
            a, b, c = idx[t], idx[t + 1], idx[t + 2]
            if a == b or b == c or a == c:
                removed += 1
                continue
            n = cross(sub(mesh.positions[b], mesh.positions[a]), sub(mesh.positions[c], mesh.positions[a]))
            if n[0] * n[0] + n[1] * n[1] + n[2] * n[2] <= eps * eps:
                removed += 1
                continue
            keep += [a, b, c]
        if keep:
            groups.append((m, keep))
    mesh.groups = groups
    compact(mesh)
    return removed


def compact(mesh):
    """Drop vertices no triangle uses."""
    used = sorted({i for _, idx in mesh.groups for i in idx})
    if len(used) == len(mesh.positions):
        return
    remap = {old: new for new, old in enumerate(used)}
    mesh.positions = [mesh.positions[i] for i in used]
    if mesh.normals is not None:
        mesh.normals = [mesh.normals[i] for i in used]
    if mesh.uvs is not None:
        mesh.uvs = [mesh.uvs[i] for i in used]
    mesh.groups = [(m, [remap[i] for i in idx]) for m, idx in mesh.groups]


def recenter(mesh, mode, scale):
    mins, maxs = mesh.bounds()
    cx, cy, cz = ((mins[k] + maxs[k]) / 2.0 for k in range(3))
    if mode == "bottom":
        offset = (cx, mins[1], cz)
    elif mode == "center":
        offset = (cx, cy, cz)
    else:
        offset = (0.0, 0.0, 0.0)
    s = float(scale)
    mesh.positions = [((p[0] - offset[0]) * s, (p[1] - offset[1]) * s, (p[2] - offset[2]) * s) for p in mesh.positions]
    if s < 0 and mesh.normals is not None:
        mesh.normals = [(-n[0], -n[1], -n[2]) for n in mesh.normals]


def smooth_normals(mesh):
    acc = [[0.0, 0.0, 0.0] for _ in mesh.positions]
    for _, idx in mesh.groups:
        for t in range(0, len(idx) - 2, 3):
            a, b, c = idx[t], idx[t + 1], idx[t + 2]
            n = cross(sub(mesh.positions[b], mesh.positions[a]), sub(mesh.positions[c], mesh.positions[a]))
            for v in (a, b, c):
                acc[v][0] += n[0]
                acc[v][1] += n[1]
                acc[v][2] += n[2]
    mesh.normals = [normalize(tuple(n)) for n in acc]


def drop_textures(mesh):
    for mat in mesh.materials:
        pbr = mat.get("pbrMetallicRoughness", {})
        for slot in TEXTURE_SLOTS:
            pbr.pop(slot, None)
        for slot in MATERIAL_TEXTURE_SLOTS:
            mat.pop(slot, None)
    mesh.textures, mesh.images, mesh.samplers = [], [], []


# ------------------------------------------------------------------ writing

def _pad(data, byte=b"\x00"):
    return data + byte * ((4 - len(data) % 4) % 4)


def write_glb(mesh, path):
    if mesh.normals is None:
        smooth_normals(mesh)
    chunks, views, accessors = [], [], []

    def add_view(data, target=None):
        offset = sum(len(c) for c in chunks)
        chunks.append(_pad(data))
        view = {"buffer": 0, "byteOffset": offset, "byteLength": len(data)}
        if target:
            view["target"] = target
        views.append(view)
        return len(views) - 1

    mins, maxs = mesh.bounds()
    pos_view = add_view(b"".join(struct.pack("<3f", *p) for p in mesh.positions), 34962)
    accessors.append({"bufferView": pos_view, "componentType": 5126, "count": len(mesh.positions), "type": "VEC3", "min": list(mins), "max": list(maxs)})
    attributes = {"POSITION": 0}
    nrm_view = add_view(b"".join(struct.pack("<3f", *n) for n in mesh.normals), 34962)
    accessors.append({"bufferView": nrm_view, "componentType": 5126, "count": len(mesh.normals), "type": "VEC3"})
    attributes["NORMAL"] = 1
    if mesh.uvs is not None:
        uv_view = add_view(b"".join(struct.pack("<2f", *uv) for uv in mesh.uvs), 34962)
        accessors.append({"bufferView": uv_view, "componentType": 5126, "count": len(mesh.uvs), "type": "VEC2"})
        attributes["TEXCOORD_0"] = 2

    wide = len(mesh.positions) > 65535
    primitives = []
    for material, idx in mesh.groups:
        fmt = "<%d%s" % (len(idx), "I" if wide else "H")
        view = add_view(struct.pack(fmt, *idx), 34963)
        accessors.append({"bufferView": view, "componentType": 5125 if wide else 5123, "count": len(idx), "type": "SCALAR"})
        prim = {"attributes": dict(attributes), "indices": len(accessors) - 1, "mode": 4}
        if material is not None and material < len(mesh.materials):
            prim["material"] = material
        primitives.append(prim)

    images = []
    for img in mesh.images:
        view = add_view(img["data"])
        entry = {"bufferView": view, "mimeType": img.get("mimeType", "image/png")}
        if img.get("name"):
            entry["name"] = img["name"]
        images.append(entry)

    binary = b"".join(chunks)
    gltf = {
        "asset": {"version": "2.0", "generator": "meshbridge postprocess-generic"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0, "name": "model"}],
        "meshes": [{"name": "model", "primitives": primitives}],
        "buffers": [{"byteLength": len(binary)}],
        "bufferViews": views,
        "accessors": accessors,
    }
    if mesh.materials:
        gltf["materials"] = mesh.materials
    if mesh.textures:
        gltf["textures"] = mesh.textures
    if images:
        gltf["images"] = images
    if mesh.samplers:
        gltf["samplers"] = mesh.samplers
    if mesh.extensions_used:
        gltf["extensionsUsed"] = mesh.extensions_used

    json_bytes = _pad(json.dumps(gltf, separators=(",", ":")).encode("utf-8"), b" ")
    total = 12 + 8 + len(json_bytes) + 8 + len(binary)
    with open(path, "wb") as f:
        f.write(struct.pack("<III", GLB_MAGIC, 2, total))
        f.write(struct.pack("<II", len(json_bytes), CHUNK_JSON))
        f.write(json_bytes)
        f.write(struct.pack("<II", len(binary), CHUNK_BIN))
        f.write(binary)
    return [path]


def write_obj(mesh, path):
    """Writes path (.obj), a .mtl next to it, and base-colour textures. Returns all file paths."""
    if mesh.normals is None:
        smooth_normals(mesh)
    stem = os.path.splitext(os.path.basename(path))[0]
    out_dir = os.path.dirname(path)
    mtl_name = stem + ".mtl"
    written = [path, os.path.join(out_dir, mtl_name)]

    texture_files = {}
    for t_index, tex in enumerate(mesh.textures):
        src = tex.get("source")
        if src is None or src >= len(mesh.images) or not mesh.images[src]["data"]:
            continue
        ext = ".jpg" if "jpeg" in mesh.images[src].get("mimeType", "") else ".png"
        name = "%s_tex%d%s" % (stem, t_index, ext)
        with open(os.path.join(out_dir, name), "wb") as f:
            f.write(mesh.images[src]["data"])
        texture_files[t_index] = name
        written.append(os.path.join(out_dir, name))

    with open(os.path.join(out_dir, mtl_name), "w", encoding="utf-8", newline="\n") as f:
        f.write("# meshbridge postprocess-generic\n")
        for m_index, mat in enumerate(mesh.materials):
            pbr = mat.get("pbrMetallicRoughness", {})
            r, g, b, a = (pbr.get("baseColorFactor") or [0.8, 0.8, 0.8, 1.0])[:4]
            f.write("newmtl mat%d\nKd %.6f %.6f %.6f\nd %.6f\nillum 2\n" % (m_index, r, g, b, a))
            tex = pbr.get("baseColorTexture")
            if tex and tex.get("index") in texture_files:
                f.write("map_Kd %s\n" % texture_files[tex["index"]])
            f.write("\n")

    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write("# meshbridge postprocess-generic\nmtllib %s\no model\n" % mtl_name)
        f.writelines("v %.6f %.6f %.6f\n" % p for p in mesh.positions)
        if mesh.uvs is not None:
            f.writelines("vt %.6f %.6f\n" % (u, 1.0 - v) for u, v in mesh.uvs)
        f.writelines("vn %.6f %.6f %.6f\n" % n for n in mesh.normals)
        for material, idx in mesh.groups:
            if material is not None and material < len(mesh.materials):
                f.write("usemtl mat%d\n" % material)
            for t in range(0, len(idx) - 2, 3):
                a, b, c = idx[t] + 1, idx[t + 1] + 1, idx[t + 2] + 1
                if mesh.uvs is not None:
                    f.write("f %d/%d/%d %d/%d/%d %d/%d/%d\n" % (a, a, a, b, b, b, c, c, c))
                else:
                    f.write("f %d//%d %d//%d %d//%d\n" % (a, a, b, b, c, c))
    return written
