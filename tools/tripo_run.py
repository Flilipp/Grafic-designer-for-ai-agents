"""Obraz RGBA (obiekt na przezroczystym tle) -> siatka 3D (GLB + OBJ) przez TripoSR (MIT).

Uruchamiany przez truchan-worker w venv z CUDA. Bez torchmcubes i rembg: marching cubes z scikit-image,
tło usuwa aplikacja (kanał alfa w wejściu). Ostatnia linia stdout: `RESULT {json}`.
"""
import argparse, json, os, sys, time, types

import numpy as np
import torch
from PIL import Image

# --- zaślepki zależności, których nie potrzebujemy (kompilacja CUDA / pobieranie modelu segmentacji) ---
sys.modules["rembg"] = types.ModuleType("rembg")
_tm = types.ModuleType("torchmcubes")


def _marching_cubes(vol, thresh):
    from skimage import measure

    v, f, _, _ = measure.marching_cubes(vol.cpu().numpy(), thresh)
    # torchmcubes zwraca współrzędne w odwróconej kolejności osi; MarchingCubeHelper odwraca je z powrotem
    return torch.from_numpy(v[:, ::-1].copy()).float(), torch.from_numpy(f.astype(np.int64))


_tm.marching_cubes = _marching_cubes
sys.modules["torchmcubes"] = _tm

ap = argparse.ArgumentParser()
ap.add_argument("--input", required=True, help="PNG RGBA")
ap.add_argument("--out-dir", required=True)
ap.add_argument("--repo", required=True, help="katalog z klonem TripoSR")
ap.add_argument("--mc-resolution", type=int, default=256)
ap.add_argument("--faces", type=int, default=0, help="docelowa liczba trójkątów (0 = bez redukcji)")
ap.add_argument("--foreground-ratio", type=float, default=0.85)
a = ap.parse_args()

sys.path.insert(0, a.repo)
from tsr.system import TSR  # noqa: E402

t0 = time.time()
device = "cuda:0" if torch.cuda.is_available() else "cpu"

img = Image.open(a.input).convert("RGBA")
alpha = np.array(img)[:, :, 3]
ys, xs = np.nonzero(alpha > 8)
if len(xs) == 0:
    sys.exit("ERROR: obraz wejściowy nie zawiera obiektu (alfa=0 wszędzie)")
img = img.crop((xs.min(), ys.min(), xs.max() + 1, ys.max() + 1))
side = int(max(img.size) / a.foreground_ratio)
canvas = Image.new("RGBA", (side, side), (0, 0, 0, 0))
canvas.paste(img, ((side - img.width) // 2, (side - img.height) // 2))
arr = np.array(canvas).astype(np.float32) / 255.0
rgb = arr[:, :, :3] * arr[:, :, 3:4] + (1 - arr[:, :, 3:4]) * 0.5  # szare tło 0.5, jak w oryginale TripoSR
image = Image.fromarray((rgb * 255).astype(np.uint8)).resize((512, 512))

model = TSR.from_pretrained("stabilityai/TripoSR", config_name="config.yaml", weight_name="model.ckpt")
model.renderer.set_chunk_size(8192)
model.to(device)
with torch.no_grad():
    codes = model([image], device=device)
    mesh = model.extract_mesh(codes, True, resolution=a.mc_resolution)[0]

# TripoSR zwraca Z jako górę; glTF/OBJ w silnikach gier oczekują Y w górę
import trimesh  # noqa: E402

mesh.apply_transform(trimesh.transformations.rotation_matrix(-np.pi / 2, [1, 0, 0]))

if mesh.volume < 0:  # odwrócone ściany po zmianie marching cubes
    mesh.invert()

if a.faces and len(mesh.faces) > a.faces:
    from scipy.spatial import cKDTree

    orig = mesh
    mesh = orig.simplify_quadric_decimation(face_count=a.faces)
    _, idx = cKDTree(orig.vertices).query(mesh.vertices)  # kolory wierzchołków z najbliższych punktów oryginału
    mesh.visual.vertex_colors = orig.visual.vertex_colors[idx]

os.makedirs(a.out_dir, exist_ok=True)
mesh.export(os.path.join(a.out_dir, "model.glb"))
mesh.export(os.path.join(a.out_dir, "model.obj"))
print("RESULT " + json.dumps({
    "vertices": int(len(mesh.vertices)),
    "faces": int(len(mesh.faces)),
    "watertight": bool(mesh.is_watertight),
    "bounds": mesh.bounds.round(3).tolist(),
    "secs": round(time.time() - t0, 1),
    "device": device,
}))
