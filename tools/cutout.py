"""Wycinanie tła modelem segmentacji ISNet (isnet-general-use, licencja Apache-2.0) przez ONNX Runtime na CPU.

Wejście: dowolny obraz. Wyjście: PNG RGBA z miękką maską alfa. Kolory pikseli brzegowych są "wylewane" z wnętrza
obiektu, więc na ciemnym tle nie ma jasnej obwódki po starym tle. Ostatnia linia stdout: `RESULT {json}`.
"""
import argparse, json, sys, time

import numpy as np
from PIL import Image
from scipy import ndimage

ap = argparse.ArgumentParser()
ap.add_argument("--input", required=True)
ap.add_argument("--output", required=True)
ap.add_argument("--model", required=True)
a = ap.parse_args()

import onnxruntime as ort  # noqa: E402

t0 = time.time()
img = Image.open(a.input).convert("RGB")
# tylko CPU: bez dostawców sieciowych (w kole onnxruntime jest też AzureExecutionProvider)
sess = ort.InferenceSession(a.model, providers=["CPUExecutionProvider"])

# przygotowanie jak w ISNet/rembg: 1024x1024, skala do [0,1], odjęcie średniej
x = np.asarray(img.resize((1024, 1024), Image.LANCZOS)).astype(np.float32)
x = x / max(float(x.max()), 1e-6)
x = (x - np.array([0.485, 0.456, 0.406], dtype=np.float32)) / np.array([1.0, 1.0, 1.0], dtype=np.float32)
x = x.transpose(2, 0, 1)[None].astype(np.float32)

out = sess.run(None, {sess.get_inputs()[0].name: x})[0][:, 0]
mask = (out - out.min()) / max(float(out.max() - out.min()), 1e-6)
alpha = Image.fromarray((mask[0] * 255).astype(np.uint8)).resize(img.size, Image.LANCZOS)
alpha_np = np.asarray(alpha)

# Porządki w masce: model bywa niepewny przy jasnych obiektach na jasnym tle i zostawia "duchy" cienia.
# - oderwane, słabe fragmenty (< 3% największego kawałka) znikają,
# - małe dziury w obiekcie (< 2% jego powierzchni) są wypełniane, duże (np. ucho kubka, oczko pierścienia) zostają,
# - wnętrze obiektu jest w pełni kryjące, miękka alfa zostaje tylko przy krawędzi.
solid_mask = alpha_np > 100
labels, n = ndimage.label(solid_mask)
if n > 1:
    sizes = ndimage.sum(solid_mask, labels, range(1, n + 1))
    solid_mask = np.isin(labels, np.nonzero(sizes >= 0.03 * sizes.max())[0] + 1)
if solid_mask.any():
    holes = ndimage.binary_fill_holes(solid_mask) & ~solid_mask
    hl, hn = ndimage.label(holes)
    if hn:
        hs = ndimage.sum(holes, hl, range(1, hn + 1))
        solid_mask |= np.isin(hl, np.nonzero(hs < 0.02 * solid_mask.sum())[0] + 1)
    interior = ndimage.binary_erosion(solid_mask, iterations=3)
    edge_band = ndimage.binary_dilation(solid_mask, iterations=2)
    alpha_np = np.where(interior, 255, np.where(edge_band, alpha_np, 0)).astype(np.uint8)

# kolory pikseli niepełnych: najbliższy w pełni kryjący piksel (usuwa obwódkę starego tła)
rgb = np.asarray(img).copy()
solid = alpha_np >= 250
if solid.any() and (~solid).any():
    idx = ndimage.distance_transform_edt(~solid, return_distances=False, return_indices=True)
    bleed = rgb[idx[0], idx[1]]
    rgb = np.where(solid[..., None], rgb, bleed)

rgba = np.dstack([rgb, alpha_np]).astype(np.uint8)
Image.fromarray(rgba, "RGBA").save(a.output)
print("RESULT " + json.dumps({
    "foreground": round(float((alpha_np > 8).mean()), 4),
    "secs": round(time.time() - t0, 2),
    "model": "isnet-general-use",
}))
