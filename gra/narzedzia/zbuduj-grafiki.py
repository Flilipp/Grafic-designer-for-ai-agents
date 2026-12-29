"""Wycina tło z grafik źródłowych i pakuje je do atlasu WebP dla gry.
Użycie: python3 zbuduj-grafiki.py <surowe z API> <rozpakowane grafiki-tower-defense> <public/assets>"""
import json, sys, os
import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageEnhance, ImageChops
RAW, GFX, OUT = sys.argv[1:4]

def cut(path, key=(255, 255, 255), tol=42, holes=False):
    """Zalewa tło od krawędzi: usuwa jasne, bezbarwne piksele (tło i lekki cień)."""
    im = Image.open(path).convert('RGB'); a = np.asarray(im).astype(int)
    bg = np.abs(a - np.array(key)).max(2) < tol
    if key == (255, 255, 255):
        bg |= (a.min(2) > 185) & (a.max(2) - a.min(2) < 9)
    m = Image.fromarray((bg * 255).astype('uint8')); m = ImageChops.lighter(m, Image.new('L', m.size, 0))
    w, h = m.size
    big = Image.new('L', (w + 2, h + 2), 255); big.paste(m, (1, 1))
    ImageDraw.floodfill(big, (0, 0), 128)
    if holes:  # tło zamknięte wewnątrz obiektu
        big = Image.fromarray(np.where(np.pad(np.where(np.asarray(big)[1:-1, 1:-1] == 128, True, (a.min(2) > 246) if key == (255, 255, 255) else bg), 1, constant_values=True), 128, 0).astype('uint8'))
    al = Image.fromarray(((np.asarray(big)[1:-1, 1:-1] != 128) * 255).astype('uint8'))
    al = al.filter(ImageFilter.MinFilter(5)).filter(ImageFilter.GaussianBlur(1))
    im.putalpha(al); return im

def comps(im, minarea=2500):
    """Rozdziela arkusz na osobne obiekty (rozmyta maska w małej skali)."""
    s = 8; al = im.getchannel('A').resize((im.width // s, im.height // s)).point(lambda v: 255 if v > 60 else 0)
    al = np.array(al.filter(ImageFilter.MaxFilter(3))) > 0
    seen = np.zeros_like(al); out = []
    for y, x in zip(*np.nonzero(al)):
        if seen[y, x]: continue
        st = [(y, x)]; seen[y, x] = 1; pts = []
        while st:
            p, q = st.pop(); pts.append((p, q))
            for dy in (-1, 0, 1):
                for dx in (-1, 0, 1):
                    r, c = p + dy, q + dx
                    if 0 <= r < al.shape[0] and 0 <= c < al.shape[1] and al[r, c] and not seen[r, c]:
                        seen[r, c] = 1; st.append((r, c))
        if len(pts) * s * s < minarea * 3: continue
        ys, xs = zip(*pts); mask = np.zeros_like(al, dtype='uint8'); mask[ys, xs] = 255
        m = Image.fromarray(mask).resize(im.size, Image.NEAREST); o = im.copy(); o.putalpha(ImageChops.darker(im.getchannel('A'), m))
        out.append(((min(ys) + max(ys)) // 2, (min(xs) + max(xs)) // 2, o))
    out.sort(key=lambda t: (t[0] * s * 3 // im.height, t[1])); return [o for *_, o in out]

def fit(im, h=None, w=None):
    im = im.crop(im.getchannel('A').point(lambda v: 255 if v > 20 else 0).getbbox())
    k = min((h or 9999) / im.height, (w or 9999) / im.width, 1)
    a = np.asarray(im).astype('float32'); a[..., :3] *= a[..., 3:] / 255
    ch = [Image.fromarray(a[..., i]).resize((max(1, round(im.width * k)), max(1, round(im.height * k))), Image.LANCZOS) for i in range(4)]
    b = np.stack([np.asarray(c) for c in ch], 2); al = np.clip(b[..., 3:], 0, 255)
    b[..., :3] = np.where(al > 1, b[..., :3] * 255 / np.maximum(al, 1), 0); b[..., 3:] = al
    return Image.fromarray(np.clip(b, 0, 255).astype('uint8'), 'RGBA')

S = {}
r = lambda n: os.path.join(RAW, n + '.png'); g = lambda n: Image.open(os.path.join(GFX, n + '.png')).convert('RGBA')
S['archer1'], S['archer2'], S['frost1'] = fit(g('archer_tower'), 180), fit(g('archer_tower_levels_2'), 180), fit(g('mage_tower'), 180)
for n, f in dict(archer3='u_archer', frost3='u_mage', bomb1='t_bomb', bomb3='u_bomb', ballista1='t_ballista2', ballista3='u_ballista',
                 banner1='t_banner', banner3='u_banner', storm1='t_storm', storm3='u_storm').items(): S[n] = fit(cut(r(f), holes=n in ('banner3', 'ballista1', 'ballista3')), 200)
for n, (f, h) in dict(wolf=('e_wolf', 110), armor=('e_armor', 150), shaman=('e_shaman2', 130), troll=('e_troll', 175), bat=('e_bat', 120), chief=('e_chief', 210)).items():
    S[n + '0'] = fit(cut(r(f), holes=n in ('troll', 'armor')), h, 240)
S['orc0'] = fit(g('orc'), 165)
for n, h in (('goblin_walk', 130), ('dragon_walk', 230)):
    fr = [Image.open(f'{GFX}/{n}/frames/frame_{i:03d}.png').convert('RGBA') for i in range(6)]
    bb = [f.getbbox() for f in fr]; box = (min(b[0] for b in bb), min(b[1] for b in bb), max(b[2] for b in bb), max(b[3] for b in bb))
    for i, f in enumerate(fr):
        f = f.crop(box); k = min(1, h / f.height); f = f.resize((round(f.width * k), round(f.height * k)), Image.LANCZOS)
        S[f'{n.split("_")[0]}{i}'] = f
        if n[0] == 'd':  # czarny smok: przefarbowany lokalnie z czerwonego
            a = np.asarray(f).astype('float32'); l = a[..., :3] @ np.array([.5, .35, .15]); o = a.copy()
            o[..., 0], o[..., 1], o[..., 2] = l * .75 + 14, l * .5 + 6, l * 1.05 + 26; S[f'black{i}'] = Image.fromarray(np.clip(o, 0, 255).astype('uint8'), 'RGBA')
S['castle'], S['cave'] = fit(cut(r('castle')), 260), fit(cut(r('cave')), 200)
key = Image.open(r('p_snow')).convert('RGB').getpixel((90, 90))
for n in ('forest', 'snow', 'ash'):
    c = comps(cut(r('p_' + n), *((key, 70, True) if n == 'snow' else ())))
    print(n, len(c))
    for i, o in enumerate(c[:9]): S[f'{n}{i}'] = fit(o, 130, 130)

# pakowanie półkami
W = 2048; x = y = sh = 0; pos = {}
for n in sorted(S, key=lambda n: -S[n].height):
    im = S[n]
    if x + im.width + 2 > W: x, y, sh = 0, y + sh + 2, 0
    pos[n] = [x, y, im.width, im.height]; x += im.width + 2; sh = max(sh, im.height)
A = Image.new('RGBA', (W, y + sh))
for n, (a, b, *_) in pos.items(): A.paste(S[n], (a, b))
A.save(f'{OUT}/atlas.webp', quality=86, alpha_quality=90, method=6)
open(f'{OUT}/../js/atlas.js', 'w').write('// plik generowany przez narzedzia/zbuduj-grafiki.py\nexport default ' + json.dumps(pos, separators=(',', ':')) + ';\n')

def seamless(im, n=512, m=96):
    im = im.resize((n + m, n + m), Image.LANCZOS); a = np.asarray(im).astype('float32'); o = a[:n, :n].copy()
    t = np.linspace(0, 1, m)[None, :, None]; b = a.copy(); b[:, :m] = a[:, :m] * t + a[:, n:n + m] * (1 - t)
    c = b.copy(); t = t.transpose(1, 0, 2); c[:m] = b[:m] * t + b[n:n + m] * (1 - t); return Image.fromarray(c[:n, :n].astype('uint8'))
for n, f, sat, br in (('forest-g', 'g_grass', 1.75, .86), ('snow-g', 'g_snow', 1, .97), ('ash-g', 'g_ash', 1, 1.75), ('forest-r', 'r_dirt', 1.25, 1.05), ('snow-r', 'r_ice', .9, .85), ('ash-r', 'r_lava', 1, .95)):
    im = ImageEnhance.Brightness(ImageEnhance.Color(Image.open(r(f)).convert('RGB')).enhance(sat)).enhance(br)
    seamless(im).save(f'{OUT}/{n}.webp', quality=78, method=6)
Image.open(r('title')).convert('RGB').resize((1344, 768)).save(f'{OUT}/tytul.webp', quality=74, method=6)
