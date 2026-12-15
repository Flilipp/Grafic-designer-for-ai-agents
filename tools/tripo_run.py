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


def _blur3d(vol, sigma):
    """Rozmycie gaussowskie pola gęstości (osobno po osiach): usuwa szum, zanim marching cubes zamieni go w zmięty relief."""
    import torch.nn.functional as F

    r = max(1, int(round(sigma * 3)))
    x = torch.arange(-r, r + 1, device=vol.device, dtype=vol.dtype)
    k = torch.exp(-(x ** 2) / (2 * sigma ** 2))
    k = k / k.sum()
    v = vol[None, None]
    v = F.conv3d(F.pad(v, (0, 0, 0, 0, r, r), mode="replicate"), k.view(1, 1, -1, 1, 1))
    v = F.conv3d(F.pad(v, (0, 0, r, r, 0, 0), mode="replicate"), k.view(1, 1, 1, -1, 1))
    v = F.conv3d(F.pad(v, (r, r, 0, 0, 0, 0), mode="replicate"), k.view(1, 1, 1, 1, -1))
    return v[0, 0]


def _marching_cubes(vol, thresh):
    from skimage import measure
    import torch.nn.functional as F

    if SIGMA > 0:
        vol = _blur3d(vol, SIGMA)
    if CLOSE_R > 0:
        # domknięcie morfologiczne (dylatacja + erozja) na już wygładzonym polu: zamyka wąskie szczeliny (np. między pokrywą
        # a korpusem skrzyni), które TripoSR odczytuje z linii na obrazie. Dopełnione voxele dostają dodatnią gęstość tuż
        # nad progiem (duża stała robiła grudki), a całość jest wygładzana jeszcze raz.
        solid = (vol > thresh)[None, None].float()
        closed = solid
        for _ in range(CLOSE_R):
            closed = F.max_pool3d(closed, 3, 1, 1)
        for _ in range(CLOSE_R):
            closed = -F.max_pool3d(-closed, 3, 1, 1)
        added = (closed[0, 0] > 0) & (solid[0, 0] == 0)
        vol = torch.where(added, torch.full_like(vol, thresh + 1.0), vol)
        vol = _blur3d(vol, max(SIGMA * 0.7, 0.8))
    if OPEN_R > 0:
        # otwarcie morfologiczne (erozja + dylatacja): znikają płetwy cieńsze niż ~2r+1 voxeli. Uwaga: przy zbyt dużym r
        # potrafi odciąć cienkie połączenia (np. pokrywę od korpusu), więc domyślnie wyłączone.
        inside = (vol > thresh)[None, None].float()
        opened = inside
        for _ in range(OPEN_R):
            opened = -F.max_pool3d(-opened, 3, 1, 1)
        for _ in range(OPEN_R):
            opened = F.max_pool3d(opened, 3, 1, 1)
        vol = torch.where((inside[0, 0] > 0) & (opened[0, 0] == 0), torch.full_like(vol, thresh - 1.0), vol)
    v, f, _, _ = measure.marching_cubes(vol.cpu().numpy(), thresh)
    # torchmcubes zwraca współrzędne w odwróconej kolejności osi; MarchingCubeHelper odwraca je z powrotem
    return torch.from_numpy(v[:, ::-1].copy()).float(), torch.from_numpy(f.astype(np.int64))


_tm.marching_cubes = _marching_cubes
sys.modules["torchmcubes"] = _tm

ap = argparse.ArgumentParser()
ap.add_argument("--input", required=True, help="PNG RGBA")
ap.add_argument("--out-dir", required=True)
ap.add_argument("--repo", required=True, help="katalog z klonem TripoSR")
ap.add_argument("--mc-resolution", type=int, default=384, help="siatka marching cubes: wyżej = więcej detalu i dłuższy czas")
ap.add_argument("--smooth-sigma", type=float, default=1.5, help="rozmycie pola gęstości w voxelach (0 = wyłączone)")
ap.add_argument("--taubin", type=int, default=15, help="iteracje wygładzania Taubina (bez kurczenia bryły; 0 = wyłączone)")
ap.add_argument("--close-radius", type=int, default=3, help="domknięcie morfologiczne pola w voxelach: zamyka szczeliny (0 = wyłączone)")
ap.add_argument("--open-radius", type=int, default=0, help="otwarcie morfologiczne pola w voxelach (0 = wyłączone)")
ap.add_argument("--faces", type=int, default=0, help="docelowa liczba trójkątów (0 = bez redukcji)")
ap.add_argument("--texture-res", type=int, default=0, help="rozdzielczość tekstury (0 = kolory wierzchołków)")
ap.add_argument("--foreground-ratio", type=float, default=0.85)
a = ap.parse_args()
SIGMA, OPEN_R, CLOSE_R = a.smooth_sigma, a.open_radius, a.close_radius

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
textured = a.texture_res > 0


def bake_texture(mesh, model, scene_code, res, raw_verts=None):
    """UV przez xatlas, pozycje powierzchni rastrowane do atlasu (numpy), kolor z pola TripoSR odpytany na GPU."""
    import xatlas
    from scipy import ndimage

    atlas = xatlas.Atlas()
    atlas.add_mesh(mesh.vertices, mesh.faces)
    opt = xatlas.PackOptions()
    opt.resolution, opt.padding, opt.bilinear = res, max(2, res // 256), True
    co = xatlas.ChartOptions()
    co.max_cost = 12.0  # mniej, większych wysp (siatka z marching cubes jest chropowata); więcej zniekształceń, mniej szwów
    co.normal_seam_weight = 0.0
    atlas.generate(chart_options=co, pack_options=opt)
    vmap, faces, uvs = atlas[0]
    verts = mesh.vertices[vmap].astype(np.float32)

    pos = np.zeros((res, res, 3), np.float32)
    mask = np.zeros((res, res), bool)
    px = uvs.astype(np.float64) * res  # kolumna = u, wiersz = v (obrót pionowy przy zapisie)
    for f in faces:
        t = px[f]
        x0, y0 = np.maximum(np.floor(t.min(axis=0)).astype(int), 0)
        x1, y1 = np.minimum(np.ceil(t.max(axis=0)).astype(int) + 1, res)
        if x1 <= x0 or y1 <= y0:
            continue
        gx, gy = np.meshgrid(np.arange(x0, x1) + 0.5, np.arange(y0, y1) + 0.5)
        a_, b_, c_ = t
        den = (b_[1] - c_[1]) * (a_[0] - c_[0]) + (c_[0] - b_[0]) * (a_[1] - c_[1])
        if abs(den) < 1e-12:
            continue
        w0 = ((b_[1] - c_[1]) * (gx - c_[0]) + (c_[0] - b_[0]) * (gy - c_[1])) / den
        w1 = ((c_[1] - a_[1]) * (gx - c_[0]) + (a_[0] - c_[0]) * (gy - c_[1])) / den
        w2 = 1 - w0 - w1
        ins = (w0 >= -1e-4) & (w1 >= -1e-4) & (w2 >= -1e-4)
        if not ins.any():
            continue
        p = w0[..., None] * verts[f[0]] + w1[..., None] * verts[f[1]] + w2[..., None] * verts[f[2]]
        pos[y0:y1, x0:x1][ins] = p[ins]
        mask[y0:y1, x0:x1] |= ins

    pts = pos[mask]
    if raw_verts is not None:
        # Pole kolorów jest wiarygodne tylko przy oryginalnej powierzchni pola. Siatka jest wygładzona (przesunięta o ~1 voxel),
        # więc kolor odpytujemy w najbliższym punkcie SUROWEJ powierzchni, inaczej wychodzą ciemne plamy.
        from scipy.spatial import cKDTree

        _, nn = cKDTree(raw_verts).query(pts)
        pts = raw_verts[nn].astype(np.float32)
    pts = torch.from_numpy(pts)
    cols = []
    with torch.no_grad():
        for k in range(0, len(pts), 262144):
            q = model.renderer.query_triplane(model.decoder, pts[k:k + 262144].to(device), scene_code)["color"]
            cols.append(q.clamp(0, 1).cpu().numpy())
    tex = np.zeros((res, res, 3), np.float32)
    tex[mask] = np.concatenate(cols)
    # pady poza wyspami: najbliższy pokryty piksel (bez szwów przy mipmapach i filtrowaniu)
    idx = ndimage.distance_transform_edt(~mask, return_distances=False, return_indices=True)
    tex = tex[idx[0], idx[1]]
    return vmap, faces, uvs, (tex * 255).astype(np.uint8)


raw_verts = None
with torch.no_grad():
    codes = model([image], device=device)
    if textured:
        # surowa siatka (bez wygładzania i domykania) służy wyłącznie jako źródło pozycji do odpytania kolorów
        SIGMA, OPEN_R, CLOSE_R = 0.0, 0, 0
        raw_verts = np.asarray(model.extract_mesh(codes, False, resolution=a.mc_resolution)[0].vertices, dtype=np.float32)
        SIGMA, OPEN_R, CLOSE_R = a.smooth_sigma, a.open_radius, a.close_radius
    mesh = model.extract_mesh(codes, not textured, resolution=a.mc_resolution)[0]

# Wygładzanie Taubina na gęstej siatce (przed redukcją): usuwa chropowatość, a nie zmniejsza bryły jak zwykły Laplace
if a.taubin > 0:
    import trimesh.smoothing

    trimesh.smoothing.filter_taubin(mesh, lamb=0.5, nu=-0.53, iterations=a.taubin)

# oderwane fragmenty (artefakty marching cubes, np. resztki cienia) odpadają; zostają kawałki >= 5% największego
dropped = 0
parts = mesh.split(only_watertight=False)
if len(parts) > 1:
    biggest = max(len(p.faces) for p in parts)
    keep = [p for p in parts if len(p.faces) >= 0.05 * biggest]
    dropped = len(parts) - len(keep)
    if dropped:
        import trimesh as _tm_

        mesh = _tm_.util.concatenate(keep)
print("komponenty:", len(parts), "odrzucone:", dropped, file=sys.stderr)

if a.faces and len(mesh.faces) > a.faces:
    orig = mesh
    mesh = orig.simplify_quadric_decimation(face_count=a.faces)
    if not textured:
        from scipy.spatial import cKDTree

        _, idx = cKDTree(orig.vertices).query(mesh.vertices)  # kolory wierzchołków z najbliższych punktów oryginału
        mesh.visual.vertex_colors = orig.visual.vertex_colors[idx]

# Gładkie normalne z siatki scalonej po pozycji (przed rozcięciem szwów UV). Bez nich Blender i silniki gier liczą normalne
# płasko, per trójkąt, i nawet gładka siatka wygląda jak zbiór fasetek.
normals_src = np.asarray(mesh.vertex_normals).copy()

tex_img = None
if textured:  # bake w układzie pola (przed obrotem do Y-up)
    import trimesh

    vmap, faces, uvs, tex = bake_texture(mesh, model, codes[0], a.texture_res, raw_verts)
    normals_src = normals_src[vmap]
    tex_img = Image.fromarray(tex).transpose(Image.FLIP_TOP_BOTTOM)  # wiersz 0 = góra obrazu
    mesh = trimesh.Trimesh(
        vertices=mesh.vertices[vmap], faces=faces,
        visual=trimesh.visual.TextureVisuals(uv=uvs, image=tex_img), process=False,
    )

# TripoSR zwraca Z jako górę; glTF/OBJ w silnikach gier oczekują Y w górę
import trimesh  # noqa: E402

rot = trimesh.transformations.rotation_matrix(-np.pi / 2, [1, 0, 0])
mesh.apply_transform(rot)

flipped = mesh.volume < 0
if flipped:  # odwrócone ściany po zmianie marching cubes
    mesh.invert()
mesh.vertex_normals = (normals_src @ rot[:3, :3].T) * (-1.0 if flipped else 1.0)

os.makedirs(a.out_dir, exist_ok=True)
mesh.export(os.path.join(a.out_dir, "model.glb"), include_normals=True)
mesh.export(os.path.join(a.out_dir, "model.obj"), include_normals=True)
if tex_img is not None:
    tex_img.save(os.path.join(a.out_dir, "texture.png"))
print("RESULT " + json.dumps({
    "vertices": int(len(mesh.vertices)),
    "faces": int(len(mesh.faces)),
    "watertight": bool(mesh.is_watertight),
    "bounds": mesh.bounds.round(3).tolist(),
    "secs": round(time.time() - t0, 1),
    "device": device,
    "components_dropped": dropped,
    "textured": textured,
    "mc_resolution": a.mc_resolution,
    "smooth_sigma": a.smooth_sigma,
    "taubin": a.taubin,
    "close_radius": a.close_radius,
    "has_normals": True,
    "texture_res": a.texture_res,
}))
