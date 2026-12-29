export const W = 16, H = 9;
export function rng(seed) { // mulberry32
  let a = seed >>> 0;
  return () => { a = a + 0x6D2B79F5 | 0; let t = Math.imul(a ^ a >>> 15, 1 | a); t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t; return ((t ^ t >>> 14) >>> 0) / 4294967296; };
}
export const MAPS = [
  { id: 'trakt', name: 'Leśny trakt', info: 'Długa, kręta droga. Dobra na początek.', biome: 'forest', seed: 11, paths: [[[0, 1], [4, 1], [4, 4], [1, 4], [1, 7], [7, 7], [7, 2], [11, 2], [11, 6], [14, 6]]] },
  { id: 'rozstaje', name: 'Rozstaje', info: 'Droga przecina samą siebie.', biome: 'forest', seed: 5, paths: [[[0, 6], [10, 6], [10, 1], [5, 1], [5, 8], [13, 8], [13, 3], [15, 3]]] },
  { id: 'przelecz', name: 'Zimowa przełęcz', info: 'Krótsza trasa, mniej czasu na strzały.', biome: 'snow', seed: 23, paths: [[[0, 4], [3, 4], [3, 1], [8, 1], [8, 7], [12, 7], [12, 3], [15, 3]]] },
  { id: 'popioly', name: 'Popielne pustkowia', info: 'Dwa wejścia. Najtrudniejsza mapa.', biome: 'ash', seed: 42, paths: [[[0, 1], [6, 1], [6, 4], [10, 4], [10, 1], [14, 1], [14, 6]], [[0, 7], [3, 7], [3, 4], [10, 4], [10, 1], [14, 1], [14, 6]]] },
];
export function randomMap(seed) {
  const r = rng(seed), int = (a, b) => a + Math.floor(r() * (b - a + 1));
  for (;;) {
    let x = 0, y = int(1, 7); const p = [[x, y]]; let len = 0;
    while (x < 13) {
      const nx = Math.min(14, x + int(2, 4)); len += nx - x; x = nx; p.push([x, y]);
      if (x >= 14) break;
      let ny; do ny = int(1, 7); while (Math.abs(ny - y) < 3);
      len += Math.abs(ny - y); y = ny; p.push([x, y]);
    }
    if (x < 14) { len += 14 - x; p.push([14, y]); }
    if (len < 30 || len > 38) continue;
    return { id: 'losowa', name: 'Losowa trasa', seed, biome: ['forest', 'snow', 'ash'][int(0, 2)], paths: [p] };
  }
}
/** Zamienia opis mapy na dane do gry: łamane z długościami i siatkę pól. */
export function buildMap(def) {
  const grid = new Uint8Array(W * H); // 0 wolne, 1 droga, 2 przeszkoda
  const paths = def.paths.map(pts => {
    const seg = []; let len = 0;
    for (let i = 1; i < pts.length; i++) {
      const [ax, ay] = pts[i - 1], [bx, by] = pts[i], l = Math.abs(bx - ax) + Math.abs(by - ay), dx = Math.sign(bx - ax), dy = Math.sign(by - ay);
      for (let k = 0; k <= l; k++) grid[(ay + dy * k) * W + ax + dx * k] = 1;
      seg.push({ x: ax + .5, y: ay + .5, dx, dy, s: len, l }); len += l;
    }
    return { seg, len };
  });
  const block = (x, y) => { if (x >= 0 && y >= 0 && x < W && y < H && !grid[y * W + x]) grid[y * W + x] = 3; };
  for (const p of def.paths) { const [sx, sy] = p[0], [ex, ey] = p[p.length - 1]; block(sx, sy - 1); block(ex, ey - 1); block(ex + 1, ey); block(ex + 1, ey - 1); }
  const r = rng(def.seed * 7 + 1), props = [];
  for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) {
    if (grid[y * W + x]) continue;
    let near = 9;
    for (let j = 0; j < H; j++) for (let i = 0; i < W; i++) if (grid[j * W + i] === 1) near = Math.min(near, Math.max(Math.abs(i - x), Math.abs(j - y)));
    const roll = r(), kind = Math.floor(r() * 9), jx = r(), jy = r();
    if (roll < (near < 2 ? 0.09 : 0.42)) { grid[y * W + x] = 2; props.push({ x: x + .5 + (jx - .5) * .2, y: y + .85 + (jy - .5) * .15, kind }); }
  }
  return { ...def, grid, props, path: paths, W, H };
}
export function at(path, d, out) {
  const s = path.seg; let i = 0;
  while (i < s.length - 1 && d >= s[i + 1].s) i++;
  const g = s[i], k = d - g.s; out.x = g.x + g.dx * k; out.y = g.y + g.dy * k; out.dx = g.dx; out.dy = g.dy; return out;
}
