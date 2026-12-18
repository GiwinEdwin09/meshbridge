import { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";
import { OBJLoader } from "three/addons/loaders/OBJLoader.js";
import { MTLLoader } from "three/addons/loaders/MTLLoader.js";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { baseName, cssVar, extension, useDarkMode, type ResultFile } from "@meshbridge/shared";
import { api, errorText } from "../api";

export interface MeshStats {
  triangles: number;
  vertices: number;
  meshes: number;
  materials: number;
  /** Bounding box size in model units (usually metres). */
  size: [number, number, number];
}

const MODEL_FORMATS = ["glb", "gltf", "obj"];

/** The file the viewer shows: the first GLB/glTF, else the first OBJ. */
export function primaryModel(files: ResultFile[]): ResultFile | null {
  for (const ext of MODEL_FORMATS) {
    const f = files.find((x) => extension(x.name) === ext);
    if (f) return f;
  }
  return null;
}

function mimeFor(name: string): string {
  const ext = extension(name);
  if (ext === "png") return "image/png";
  if (ext === "jpg" || ext === "jpeg") return "image/jpeg";
  if (ext === "webp") return "image/webp";
  return "application/octet-stream";
}

/** Loads the model plus any side files (.mtl, .bin, textures) it refers to by name. */
async function loadModel(files: ResultFile[], blobUrls: string[]): Promise<THREE.Object3D> {
  const main = primaryModel(files);
  if (!main) throw new Error("No GLB, glTF or OBJ file to preview");
  const urls = new Map<string, string>();
  for (const f of files) {
    if (f === main) continue;
    const bytes = await api.readResultFile(f.path);
    const url = URL.createObjectURL(new Blob([bytes], { type: mimeFor(f.name) }));
    blobUrls.push(url);
    urls.set(f.name.toLowerCase(), url);
  }
  const manager = new THREE.LoadingManager();
  manager.setURLModifier((url) => {
    if (url.startsWith("blob:") || url.startsWith("data:")) return url;
    let name = url;
    try {
      name = decodeURIComponent(url);
    } catch {
      // keep as is
    }
    return urls.get(baseName(name).toLowerCase()) ?? url;
  });

  const data = await api.readResultFile(main.path);
  const ext = extension(main.name);
  if (ext === "glb" || ext === "gltf") {
    const payload = ext === "gltf" ? new TextDecoder().decode(data) : data;
    return new Promise((resolve, reject) => {
      new GLTFLoader(manager).parse(payload, "", (gltf) => resolve(gltf.scene), (e) => reject(e));
    });
  }
  const loader = new OBJLoader(manager);
  const mtl = files.find((f) => extension(f.name) === "mtl");
  if (mtl) {
    const text = new TextDecoder().decode(await api.readResultFile(mtl.path));
    const materials = new MTLLoader(manager).parse(text, "");
    materials.preload();
    loader.setMaterials(materials);
  }
  const obj = loader.parse(new TextDecoder().decode(data));
  // Let textures referenced by blob URL finish loading before the first frame.
  await new Promise<void>((resolve) => {
    if (!mtl) return resolve();
    manager.onLoad = () => resolve();
    window.setTimeout(resolve, 3000);
  });
  return obj;
}

function measure(object: THREE.Object3D): MeshStats {
  let triangles = 0;
  let vertices = 0;
  let meshes = 0;
  const materials = new Set<THREE.Material>();
  object.traverse((o) => {
    const mesh = o as THREE.Mesh;
    if (!mesh.isMesh) return;
    meshes++;
    const g = mesh.geometry as THREE.BufferGeometry;
    const pos = g.getAttribute("position");
    if (pos) vertices += pos.count;
    triangles += g.index ? g.index.count / 3 : pos ? pos.count / 3 : 0;
    (Array.isArray(mesh.material) ? mesh.material : [mesh.material]).forEach((m) => materials.add(m));
  });
  const size = new THREE.Box3().setFromObject(object).getSize(new THREE.Vector3());
  return { triangles: Math.round(triangles), vertices, meshes, materials: materials.size, size: [size.x, size.y, size.z] };
}

function dispose(object: THREE.Object3D) {
  object.traverse((o) => {
    const mesh = o as THREE.Mesh;
    if (!mesh.isMesh) return;
    mesh.geometry?.dispose();
    for (const m of Array.isArray(mesh.material) ? mesh.material : [mesh.material]) {
      for (const value of Object.values(m)) {
        if (value instanceof THREE.Texture) value.dispose();
      }
      m.dispose();
    }
  });
}

/** Orbitable 3D preview of a result (three.js). Renders only when something changes. */
export function ModelViewer({ files, onStats }: { files: ResultFile[]; onStats?: (s: MeshStats | null) => void }) {
  const host = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<{ status: "loading" | "ready" | "error"; error?: string }>({ status: "loading" });
  const dark = useDarkMode();
  const key = files.map((f) => f.path + f.sha256).join("|");
  const statsCb = useRef(onStats);
  statsCb.current = onStats;

  useEffect(() => {
    const el = host.current;
    if (!el) return;
    let disposed = false;
    let model: THREE.Object3D | null = null;
    const blobUrls: string[] = [];
    setState({ status: "loading" });
    statsCb.current?.(null);

    let renderer: THREE.WebGLRenderer;
    try {
      renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
    } catch (e) {
      setState({ status: "error", error: `3D preview needs WebGL: ${errorText(e)}` });
      return;
    }
    renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    renderer.setSize(el.clientWidth || 400, el.clientHeight || 300);
    renderer.outputColorSpace = THREE.SRGBColorSpace;
    el.appendChild(renderer.domElement);

    const scene = new THREE.Scene();
    const camera = new THREE.PerspectiveCamera(40, (el.clientWidth || 400) / (el.clientHeight || 300), 0.01, 1000);
    camera.position.set(2, 1.5, 2.5);
    scene.add(new THREE.HemisphereLight(0xffffff, dark ? 0x30343c : 0x8a8f99, dark ? 1.4 : 1.8));
    const key1 = new THREE.DirectionalLight(0xffffff, 1.6);
    key1.position.set(3, 5, 4);
    scene.add(key1);
    const fill = new THREE.DirectionalLight(0xffffff, 0.5);
    fill.position.set(-4, 2, -3);
    scene.add(fill);
    const gridColor = new THREE.Color(cssVar("--border-strong", "#888"));
    const grid = new THREE.GridHelper(4, 16, gridColor, gridColor);
    scene.add(grid);

    const controls = new OrbitControls(camera, renderer.domElement);
    const render = () => renderer.render(scene, camera);
    controls.addEventListener("change", render);

    const ro = new ResizeObserver(() => {
      const w = el.clientWidth;
      const h = el.clientHeight;
      if (w === 0 || h === 0) return;
      renderer.setSize(w, h);
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
      render();
    });
    ro.observe(el);

    loadModel(files, blobUrls)
      .then((object) => {
        if (disposed) {
          dispose(object);
          return;
        }
        model = object;
        scene.add(object);
        const box = new THREE.Box3().setFromObject(object);
        const size = box.getSize(new THREE.Vector3());
        const center = box.getCenter(new THREE.Vector3());
        const maxDim = Math.max(size.x, size.y, size.z) || 1;
        const dist = (maxDim / (2 * Math.tan((camera.fov * Math.PI) / 360))) * 1.5;
        camera.near = dist / 100;
        camera.far = dist * 100;
        camera.position.set(center.x + dist * 0.6, center.y + dist * 0.45, center.z + dist * 0.8);
        camera.updateProjectionMatrix();
        controls.target.copy(center);
        controls.update();
        grid.scale.setScalar(maxDim / 2);
        grid.position.set(center.x, box.min.y, center.z);
        statsCb.current?.(measure(object));
        setState({ status: "ready" });
        render();
      })
      .catch((e) => {
        if (!disposed) setState({ status: "error", error: errorText(e) });
      });
    render();

    return () => {
      disposed = true;
      ro.disconnect();
      controls.dispose();
      if (model) dispose(model);
      grid.geometry.dispose();
      (grid.material as THREE.Material).dispose();
      renderer.dispose();
      renderer.domElement.remove();
      blobUrls.forEach((u) => URL.revokeObjectURL(u));
    };
    // `key` stands for `files`.
  }, [key, dark]);

  return (
    <div className="viewer" ref={host}>
      {state.status !== "ready" && (
        <div className="overlay">{state.status === "loading" ? "Loading model…" : <span className="error-text">{state.error}</span>}</div>
      )}
      {state.status === "ready" && <div className="hint">Drag to orbit · scroll to zoom · right-drag to pan</div>}
    </div>
  );
}
