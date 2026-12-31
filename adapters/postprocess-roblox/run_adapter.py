"""Gets a model ready for Roblox. The generator runs this inside Blender (see docs/adapter-spec.md):

    blender --background --factory-startup --python run_adapter.py -- --job <job.json>

A model with too many triangles, or with several materials, is rebuilt: a reduced copy gets new UVs,
and the original's colours and surface detail are baked into textures for it. A model that already
fits keeps its own shape and UVs. Either way the result is one mesh with one material, standing on
the origin, with its longest side as long as asked.
"""
import json
import math
import os
import shutil
import sys
import threading
import time
import traceback

import bmesh
import bpy
import numpy as np
from mathutils import Matrix, Vector
from mathutils.bvhtree import BVHTree

ROBLOX_MAX_TRIANGLES = 20000
# Edges sharper than this stay sharp and become UV seams, so that the two line up.
SHARP_ANGLE = math.radians(66)
# Bigger openings are more likely meant to be there than a flaw.
MAX_HOLE_EDGES = 40


class UserError(Exception):
    """A failure the user can understand, shown without a traceback."""


# ---------------------------------------------------------------- talking to the generator

def emit(**msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def log(msg, level="info"):
    emit(type="log", level=level, msg=msg)


def stop_on_cancel():
    """Quits as soon as the generator writes a cancel line. There is nothing to clean up but
    Blender's temporary folder: the job's own folder belongs to the generator."""
    commands = os.fdopen(os.dup(0), encoding="utf-8")
    empty = os.open(os.devnull, os.O_RDONLY)
    os.dup2(empty, 0)
    os.close(empty)
    temp = bpy.app.tempdir

    def wait():
        for line in commands:
            if '"cancel"' in line:
                shutil.rmtree(temp, ignore_errors=True)
                os._exit(130)

    threading.Thread(target=wait, daemon=True).start()


# ---------------------------------------------------------------- loading

def load(path):
    """Everything in the file as one mesh object, with node transforms and poses applied."""
    bpy.ops.wm.read_factory_settings(use_empty=True)
    if path.lower().endswith(".obj"):
        bpy.ops.wm.obj_import(filepath=path)
    else:
        bpy.ops.import_scene.gltf(filepath=path)

    # The glTF importer adds helper shapes for bones, in a collection of their own.
    helpers = {o for c in bpy.data.collections if c.name.startswith("glTF_not_exported") for o in c.objects}
    sources = [o for o in bpy.context.scene.objects if o.type == "MESH" and o not in helpers]
    depsgraph = bpy.context.evaluated_depsgraph_get()
    parts = []
    for o in sources:
        mesh = bpy.data.meshes.new_from_object(o.evaluated_get(depsgraph), preserve_all_data_layers=True, depsgraph=depsgraph)
        mesh.transform(o.matrix_world)
        if o.matrix_world.determinant() < 0:
            mesh.flip_normals()
        if mesh.polygons:
            if mesh.uv_layers:
                mesh.uv_layers.active.name = "UVMap"  # joining matches UV layers by name
            parts.append(bpy.data.objects.new("Original", mesh))
    for o in list(bpy.data.objects):
        if o not in parts:
            bpy.data.objects.remove(o)
    if not parts:
        raise UserError("The model has no triangles")
    for o in parts:
        bpy.context.scene.collection.objects.link(o)
    select(*parts)
    if len(parts) > 1:
        bpy.ops.object.join()
    return bpy.context.view_layer.objects.active


def select(*objects):
    """Selects just these; the last one becomes the active object."""
    for o in bpy.context.scene.objects:
        o.select_set(o in objects)
    bpy.context.view_layer.objects.active = objects[-1]


def triangle_count(mesh):
    return sum(p.loop_total - 2 for p in mesh.polygons)


def diagonal(obj):
    return max(obj.dimensions.length, 1e-9)


# ---------------------------------------------------------------- geometry

def clean(obj, fill_holes):
    """Merges split vertices (UV seams, flat shading), drops leftovers and closes small holes."""
    size = diagonal(obj)
    bm = bmesh.new()
    bm.from_mesh(obj.data)
    bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=size * 1e-6)
    bmesh.ops.dissolve_degenerate(bm, edges=bm.edges, dist=size * 1e-7)
    if fill_holes:
        bmesh.ops.holes_fill(bm, edges=[e for e in bm.edges if e.is_boundary], sides=MAX_HOLE_EDGES)
    bmesh.ops.delete(bm, geom=[v for v in bm.verts if not v.link_faces], context="VERTS")
    bmesh.ops.triangulate(bm, faces=bm.faces)
    bm.to_mesh(obj.data)
    bm.free()


def open_edges(mesh):
    bm = bmesh.new()
    bm.from_mesh(mesh)
    count = sum(1 for e in bm.edges if e.is_boundary)
    bm.free()
    return count


def reduce_triangles(obj, limit):
    """Collapses edges until the mesh fits. One pass can stop a little short of its goal."""
    select(obj)
    for _ in range(8):
        count = triangle_count(obj.data)
        if count <= limit:
            return
        modifier = obj.modifiers.new("Reduce", "DECIMATE")
        modifier.ratio = limit / count * 0.995
        bpy.ops.object.modifier_apply(modifier=modifier.name)
        if triangle_count(obj.data) == count:
            break
    count = triangle_count(obj.data)
    if count > ROBLOX_MAX_TRIANGLES:
        raise UserError("Couldn't get below %d triangles, and Roblox allows %d. The model may be made of too many "
                        "separate pieces." % (count, ROBLOX_MAX_TRIANGLES))
    if count > limit:
        log("Stopped at %d triangles: it can't be reduced further without losing pieces" % count, "warn")


def shade_and_unwrap(obj, texture_size):
    select(obj)
    mesh = obj.data
    if mesh.has_custom_normals:
        bpy.ops.mesh.customdata_custom_splitnormals_clear()
    bpy.ops.object.shade_smooth_by_angle(angle=SHARP_ANGLE)
    while mesh.uv_layers:
        mesh.uv_layers.remove(mesh.uv_layers[0])
    mesh.uv_layers.new(name="UVMap")
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.select_all(action="SELECT")
    # A gap keeps the pieces' colours apart. Many small pieces and wide gaps would leave little of a
    # small texture for the model itself: 4 pixels of 256 left a tenth of it, this leaves about half.
    gap = max(3 / 1024, 1.5 / texture_size)
    bpy.ops.uv.smart_project(angle_limit=SHARP_ANGLE, margin_method="FRACTION", island_margin=gap)
    bpy.ops.object.mode_set(mode="OBJECT")


def place(obj, size_studs):
    """Centres the model over the origin, on the ground, and scales its longest side."""
    points = np.empty(len(obj.data.vertices) * 3, np.float32)
    obj.data.vertices.foreach_get("co", points)
    points = points.reshape(-1, 3)
    low, high = points.min(axis=0), points.max(axis=0)
    longest = float((high - low).max())
    scale = size_studs / longest if size_studs > 0 and longest > 0 else 1.0
    middle = (low + high) / 2
    ground = Vector((-float(middle[0]), -float(middle[1]), -float(low[2])))  # Blender's up is Z
    obj.data.transform(Matrix.Scale(scale, 4) @ Matrix.Translation(ground))
    return [float(v) * scale for v in (high - low)]


# ---------------------------------------------------------------- materials

def new_material(name):
    material = bpy.data.materials.new(name)
    if bpy.app.version < (5, 0):
        material.use_nodes = True  # always on since 5.0, and deprecated
    return material


def principled(material):
    if material is None or material.node_tree is None:
        return None
    return next((n for n in material.node_tree.nodes if n.type == "BSDF_PRINCIPLED"), None)


def socket_state(material, name, default):
    """`None` if a texture drives this input, else its plain value."""
    shader = principled(material)
    if shader is None:
        images = material is not None and material.node_tree and any(n.type == "TEX_IMAGE" for n in material.node_tree.nodes)
        return None if images and name == "Base Color" else default
    socket = shader.inputs[name]
    if socket.is_linked:
        return None
    value = socket.default_value
    return tuple(round(v, 4) for v in value[:3]) if hasattr(value, "__len__") else round(value, 4)


def used_materials(mesh):
    slots = np.empty(len(mesh.polygons), np.int32)
    mesh.polygons.foreach_get("material_index", slots)
    count = len(mesh.materials)
    return [mesh.materials[i] if i < count else None for i in sorted(set(slots.tolist()))]


class Source:
    """What the original looks like, and so which textures the result needs."""

    def __init__(self, obj):
        self.mesh = obj.data
        self.materials = used_materials(obj.data)
        # Vertex colours count unless they are all white, as some exporters write.
        self.vertex_colors = None
        layer = self.mesh.color_attributes.active_color
        if layer is not None:
            colors = np.empty(len(layer.data) * 4, np.float32)
            layer.data.foreach_get("color", colors)
            if colors.reshape(-1, 4)[:, :3].min(initial=1.0) < 0.999:
                self.vertex_colors = layer.name
        self.color = self.shared("Base Color", (0.8, 0.8, 0.8))
        if self.vertex_colors:
            self.color = None
        self.roughness = self.shared("Roughness", 0.5)
        self.metallic = self.shared("Metallic", 0.0)

    def shared(self, name, default):
        """The value every material has for this input, or `None` when it takes a texture."""
        values = {socket_state(m, name, default) for m in self.materials}
        return values.pop() if len(values) == 1 else None

    def transparent(self):
        return any(socket_state(m, "Alpha", 1.0) != 1.0 for m in self.materials)

    def fill_empty_slots(self):
        """Baking needs a material on every face."""
        if not self.mesh.materials:
            self.mesh.materials.append(None)
        for i, material in enumerate(self.mesh.materials):
            if principled(material) is None and (material is None or socket_state(material, "Base Color", 0) is not None):
                self.mesh.materials[i] = new_material("Plain")

    def show(self, connect):
        """Makes every material glow with whatever `connect(material)` returns, ready for baking."""
        for material in {m for m in self.mesh.materials if m}:
            tree = material.node_tree
            output = next((n for n in tree.nodes if n.type == "OUTPUT_MATERIAL" and n.is_active_output), None)
            output = output or tree.nodes.new("ShaderNodeOutputMaterial")
            glow = tree.nodes.new("ShaderNodeEmission")
            value = connect(material, tree)
            if hasattr(value, "links"):
                tree.links.new(value, glow.inputs["Color"])
            else:
                glow.inputs["Color"].default_value = value
            tree.links.new(glow.outputs["Emission"], output.inputs["Surface"])

    def base_color(self, material, tree):
        shader = principled(material)
        if shader is not None:
            socket = shader.inputs["Base Color"]
            value = socket.links[0].from_socket if socket.is_linked else tuple(socket.default_value)
        else:  # e.g. unlit materials
            value = next(n for n in tree.nodes if n.type == "TEX_IMAGE").outputs["Color"]
        if not self.vertex_colors or any(n.type in ("VERTEX_COLOR", "ATTRIBUTE") for n in tree.nodes):
            return value
        layer = tree.nodes.new("ShaderNodeVertexColor")
        layer.layer_name = self.vertex_colors
        both = tree.nodes.new("ShaderNodeVectorMath")
        both.operation = "MULTIPLY"
        tree.links.new(layer.outputs["Color"], both.inputs[0])
        if hasattr(value, "links"):
            tree.links.new(value, both.inputs[1])
        else:
            both.inputs[1].default_value = value[:3]
        return both.outputs["Vector"]

    def surface(self, material, tree):
        """Roughness in green and metalness in blue, where glTF expects them."""
        shader = principled(material)
        pack = tree.nodes.new("ShaderNodeCombineColor")
        pack.inputs["Red"].default_value = 1.0
        for name, channel, default in (("Roughness", "Green", 0.5), ("Metallic", "Blue", 0.0)):
            socket = shader.inputs[name] if shader is not None else None
            if socket is not None and socket.is_linked:
                tree.links.new(socket.links[0].from_socket, pack.inputs[channel])
            else:
                pack.inputs[channel].default_value = socket.default_value if socket is not None else default
        return pack.outputs["Color"]


# ---------------------------------------------------------------- baking

def fill_gaps(pixels, known):
    """Fills pixels no surface reached with the colours around them (averages of ever larger areas),
    so nothing dark shows at the seams, up close or from far away."""
    size = pixels.shape[0]
    if known.all() or not known.any():
        return pixels
    weight = known.astype(np.float32)[..., None]
    levels = [(pixels * weight, weight)]
    while size > 1:
        size //= 2
        color, weight = (a.reshape(size, 2, size, 2, -1).sum(axis=(1, 3)) for a in levels[-1])
        levels.append((color, weight))
    filled = levels[-1][0] / levels[-1][1]
    for color, weight in reversed(levels[:-1]):
        filled = filled.repeat(2, axis=0).repeat(2, axis=1)
        filled = np.where(weight > 0, color / np.maximum(weight, 1e-6), filled)
    return filled


class Baker:
    """Copies what the original looks like onto the reduced model's textures."""

    def __init__(self, original, model, size):
        self.original, self.model, self.size = original, model, size
        scene = bpy.context.scene
        scene.render.engine = "CYCLES"
        scene.cycles.device = "CPU"
        scene.cycles.samples = 8
        self.distance = self.widest_gap() * 1.5 + diagonal(original) * 2e-4
        self.known = None

    def widest_gap(self):
        """How far the reduced surface strays from the original. Baking has to start from just
        outside that: from further away, it would pick up neighbouring parts instead."""
        tree = BVHTree.FromObject(self.original, bpy.context.evaluated_depsgraph_get())
        mesh = self.model.data
        points = [v.co for v in mesh.vertices] + [p.center for p in mesh.polygons]
        gaps = [found[3] for found in map(tree.find_nearest, points) if found[3] is not None]
        return float(np.percentile(gaps, 99.5)) if gaps else 0.0

    def bake(self, name, kind, is_color=False):
        image = bpy.data.images.new(name, self.size, self.size, alpha=False)
        image.colorspace_settings.name = "sRGB" if is_color else "Non-Color"
        tree = self.model.data.materials[0].node_tree
        node = tree.nodes.new("ShaderNodeTexImage")
        node.image = image
        tree.nodes.active = node  # Blender bakes into the active image node
        select(self.original, self.model)
        bpy.ops.object.bake(
            type=kind, use_selected_to_active=True, cage_extrusion=self.distance, max_ray_distance=self.distance * 3,
            margin=max(1, self.size // 256), margin_type="EXTEND")
        return node

    def find_known(self, source):
        """Which pixels show a part of the original at all."""
        source.show(lambda material, tree: (1, 1, 1, 1))
        node = self.bake("Known", "EMIT")
        self.known = pixels_of(node.image)[..., 0] > 0.5
        remove_image(self.model.data.materials[0], node)

    def finish(self, node):
        image = node.image
        pixels = pixels_of(image)
        pixels[..., :3] = fill_gaps(pixels[..., :3], self.known)
        pixels[..., 3] = 1.0
        image.pixels.foreach_set(pixels.ravel())
        image.update()
        image.pack()
        return node


def pixels_of(image):
    pixels = np.empty(image.size[0] * image.size[1] * 4, np.float32)
    image.pixels.foreach_get(pixels)
    return pixels.reshape(image.size[1], image.size[0], 4)


def remove_image(material, node):
    image = node.image
    material.node_tree.nodes.remove(node)
    bpy.data.images.remove(image)


def bake_textures(original, source, model, size, bake_detail):
    if source.transparent():
        log("Transparent parts will be solid", "warn")
    source.fill_empty_slots()

    material = new_material("Model")
    model.data.materials.clear()
    model.data.materials.append(material)
    tree, shader = material.node_tree, principled(material)

    needs_surface = source.roughness is None or source.metallic is None
    wanted = [("detail", bake_detail), ("colours", source.color is None), ("shine", needs_surface)]
    wanted = [name for name, on in wanted if on]
    emit(type="stage", name="textures", total=len(wanted) + 1)
    if not wanted:
        emit(type="progress", step=1, message="No textures needed")
    else:
        baker = Baker(original, model, size)
        nodes = {}
        # The surface detail first: it uses the original's own materials, which the others replace.
        if "detail" in wanted:
            nodes["detail"] = baker.bake("Normal", "NORMAL")
            emit(type="progress", step=1, message="Baked the detail")
        baker.find_known(source)
        if "colours" in wanted:
            source.show(source.base_color)
            nodes["colours"] = baker.bake("Color", "EMIT", is_color=True)
        if "shine" in wanted:
            source.show(source.surface)
            nodes["shine"] = baker.bake("Surface", "EMIT")
        for node in nodes.values():
            baker.finish(node)

        if "detail" in nodes:
            normal = tree.nodes.new("ShaderNodeNormalMap")
            tree.links.new(nodes["detail"].outputs["Color"], normal.inputs["Color"])
            tree.links.new(normal.outputs["Normal"], shader.inputs["Normal"])
        if "colours" in nodes:
            tree.links.new(nodes["colours"].outputs["Color"], shader.inputs["Base Color"])
        if "shine" in nodes:
            split = tree.nodes.new("ShaderNodeSeparateColor")
            tree.links.new(nodes["shine"].outputs["Color"], split.inputs["Color"])
            tree.links.new(split.outputs["Green"], shader.inputs["Roughness"])
            tree.links.new(split.outputs["Blue"], shader.inputs["Metallic"])
        emit(type="progress", step=len(wanted) + 1, message="Baked " + ", ".join(wanted))
    if source.color is not None:
        shader.inputs["Base Color"].default_value = (*source.color, 1.0)
    if not needs_surface:
        shader.inputs["Roughness"].default_value = source.roughness
        shader.inputs["Metallic"].default_value = source.metallic


def shrink_images(size):
    for image in bpy.data.images:
        longest = max(image.size)
        if longest > size:
            image.scale(max(1, image.size[0] * size // longest), max(1, image.size[1] * size // longest))
            image.pack()


# ---------------------------------------------------------------- the job

def run(job):
    params, started = job["params"], time.monotonic()
    model_input = next((i for i in job["inputs"] if (i.get("path") or "").lower().endswith((".glb", ".gltf", ".obj"))), None)
    if model_input is None:
        raise UserError("There is no .glb, .gltf or .obj model to work on")
    limit = min(int(params["max_triangles"]), ROBLOX_MAX_TRIANGLES)
    texture_size = int(params["texture_size"])

    emit(type="stage", name="load", total=1)
    try:
        original = load(model_input["path"])
    except RuntimeError as e:
        raise UserError("Can't read %s: %s" % (model_input.get("name") or "the model", str(e).strip()))
    before = triangle_count(original.data)
    emit(type="progress", step=1, message="%d triangles" % before)

    look = Source(original)
    if before <= limit and len(look.materials) == 1 and not look.vertex_colors:
        log("It already fits, so its shape stays as it is")
        model = original
        shrink_images(texture_size)
    else:
        emit(type="stage", name="reduce", total=1)
        model = original.copy()
        model.data = original.data.copy()
        bpy.context.scene.collection.objects.link(model)
        clean(model, bool(params["fill_holes"]))
        reduce_triangles(model, limit)
        shade_and_unwrap(model, texture_size)
        emit(type="progress", step=1, message="%d to %d triangles" % (before, triangle_count(model.data)))
        bake_textures(original, look, model, texture_size, bool(params["bake_detail"]))
        while model.data.color_attributes:  # now part of the texture
            model.data.color_attributes.remove(model.data.color_attributes[0])

    emit(type="stage", name="export", total=1)
    size = place(model, float(params["size_studs"]))
    holes = open_edges(model.data) if model is not original else 0
    if holes:
        log("The surface has openings (%d open edges). Roblox shows them as see-through from behind; turn on "
            "DoubleSided on the MeshPart if that's a problem." % holes, "warn")
    model.name = model.data.name = "Model"
    select(model)
    bpy.ops.export_scene.gltf(
        filepath=os.path.join(job["output_dir"], "model.glb"), export_format="GLB", use_selection=True,
        export_animations=False, export_skins=False, export_morph=False, export_extras=False)
    summary = "%d triangles, %.1f x %.1f x %.1f studs" % (triangle_count(model.data), size[0], size[2], size[1])
    emit(type="progress", step=1, message=summary)
    emit(type="output", path="model.glb")
    log("%s, done in %.1fs" % (summary, time.monotonic() - started))


def main():
    stop_on_cancel()
    try:
        with open(sys.argv[sys.argv.index("--job") + 1], encoding="utf-8") as f:
            job = json.load(f)
        run(job)
        return 0
    except UserError as e:
        emit(type="error", msg=str(e))
    except Exception as e:
        emit(type="error", msg="%s: %s" % (type(e).__name__, e))
        traceback.print_exc()
    return 1


if __name__ == "__main__":
    sys.exit(main())
