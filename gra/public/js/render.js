import ATLAS from './atlas.js';
import { TOWERS } from './data.js';
import { at, W, H } from './maps.js';
import { DT } from './engine.js';

export const PAD = .5; // zapas nad planszą na wysokie wieże w górnym rzędzie
const img = {};
const load = n => new Promise((ok, no) => { const i = new Image(); i.onload = () => { img[n] = i; ok(); }; i.onerror = () => no(new Error('Nie wczytano grafiki: ' + n)); i.src = `assets/${n}.webp`; });
export const loadAssets = () => Promise.all(['atlas', 'forest-g', 'forest-r', 'snow-g', 'snow-r', 'ash-g', 'ash-r'].map(load));
export const spriteOf = (type, lvl) => type + (lvl === 2 ? 3 : type === 'archer' ? lvl + 1 : 1);

const mk = (w, h) => { const c = document.createElement('canvas'); c.width = Math.max(1, Math.round(w)); c.height = Math.max(1, Math.round(h)); return c; };
let cache = new Map();
/** Sprite przeskalowany raz do docelowej wielkości; potem rysuje się 1:1, więc jest ostry i szybki. */
function spr(name, h, flip) {
  h = Math.round(h); const key = name + h + (flip ? 'f' : ''); let c = cache.get(key);
  if (!c) {
    const [x, y, w, hh] = ATLAS[name], k = h / hh; c = mk(w * k, h); const g = c.getContext('2d'); g.imageSmoothingQuality = 'high';
    if (flip) { g.translate(c.width, 0); g.scale(-1, 1); } g.drawImage(img.atlas, x, y, w, hh, 0, 0, c.width, c.height); cache.set(key, c);
  }
  return c;
}
export function icon(canvas, name, px) { // ikona do interfejsu
  const d = Math.min(2, devicePixelRatio || 1), [, , w, h] = ATLAS[name], k = Math.min(px / w, px / h) * d; canvas.width = canvas.height = Math.round(px * d); canvas.style.width = canvas.style.height = px + 'px';
  const s = spr(name, h * k); canvas.getContext('2d').drawImage(s, (canvas.width - s.width) / 2, canvas.height - s.height);
}
const EDGE = { forest: ['rgba(38,60,20,.55)', '#6d5233'], snow: ['rgba(120,150,180,.5)', '#5f7385'], ash: ['rgba(0,0,0,.45)', '#4a2a1c'] };
const PROP = { forest: [1.35, 1.35, 1, .75, .7, .85, .7, .5, .75], snow: [1.4, 1.4, 1.25, .85, .75, .75, .75, .85, .8], ash: [1.3, 1.3, 1, .75, .65, .7, .8, .85, 1.05] };
const propH = (m, p) => PROP[m.biome][p.kind];

function trace(g, seg, T) {
  g.beginPath(); const a = seg[0]; g.moveTo(a.x * T, a.y * T);
  for (let i = 0; i < seg.length; i++) { const s = seg[i], n = seg[i + 1], ex = s.x + s.dx * s.l, ey = s.y + s.dy * s.l; if (n) g.arcTo(ex * T, ey * T, (ex + n.dx) * T, (ey + n.dy) * T, .5 * T); else g.lineTo(ex * T, ey * T); }
}
export function drawGround(map, T, withProps) {
  const c = mk(W * T, (H + PAD) * T), g = c.getContext('2d'); g.imageSmoothingQuality = 'high';
  const pat = (n, cells) => { const p = g.createPattern(img[n], 'repeat'), k = cells * T / 512; p.setTransform(new DOMMatrix().scale(k)); return p; };
  g.fillStyle = pat(map.biome + '-g', 5); g.fillRect(0, 0, c.width, c.height); g.translate(0, PAD * T);
  g.lineCap = 'round'; const [soft, edge] = EDGE[map.biome];
  for (const [w, st] of [[1.12, soft], [.94, edge], [.82, pat(map.biome + '-r', 2.6)]]) for (const p of map.path) { trace(g, p.seg, T); g.lineWidth = w * T; g.strokeStyle = st; g.stroke(); }
  const v = g.createRadialGradient(c.width / 2, c.height / 2, c.height * .5, c.width / 2, c.height / 2, c.width * .62); v.addColorStop(0, 'rgba(0,0,0,0)'); v.addColorStop(1, 'rgba(0,10,20,.28)'); g.fillStyle = v; g.fillRect(0, -PAD * T, c.width, c.height);
  if (withProps) {
    for (const p of [...map.props].sort((a, b) => a.y - b.y)) { const s = spr(map.biome + p.kind, propH(map, p) * T); g.drawImage(s, p.x * T - s.width / 2, p.y * T - s.height); }
    for (const e of ends(map)) { const s = spr(e.n, e.h * T); g.drawImage(s, e.x * T - s.width / 2, e.y * T - s.height); }
  }
  return c;
}
function ends(map) {
  const o = map.path.map(p => ({ n: 'cave', h: 1.35, x: Math.max(.75, p.seg[0].x), y: p.seg[0].y + .42 })), s = map.path[0].seg.at(-1);
  o.push({ n: 'castle', h: 2, x: Math.min(W - .85, s.x + s.dx * s.l + .2), y: s.y + s.dy * s.l + .5, castle: true }); return o;
}

export class Renderer {
  constructor(canvas) { this.c = canvas; this.g = canvas.getContext('2d', { alpha: false }); this.fx = []; this.shake = 0; this.o = {}; }
  setMap(map) { this.map = map; this.ends = ends(map); this.fx.length = 0; this.bg = null; this.shake = 0; }
  resize(cssW, cssH) {
    const d = Math.min(2, devicePixelRatio || 1), t = Math.min(cssW / W, cssH / (H + PAD)), T = Math.max(8, Math.floor(t * d));
    this.c.style.width = T * W / d + 'px'; this.c.style.height = T * (H + PAD) / d + 'px';
    if (T !== this.T) { this.T = T; this.c.width = T * W; this.c.height = T * (H + PAD); cache = new Map(); this.bg = null; }
  }
  event(e) {
    const f = this.fx, r = Math.random, t = 0;
    if (f.length > 260 && e.e !== 'zap') return;
    switch (e.e) {
      case 'kill': f.push({ k: 'text', x: e.x, y: e.y - .5, s: '+' + e.gold, c: '#ffd95a', t, T: .8 }); for (let i = 0; i < 4; i++) f.push({ k: 'puff', x: e.x, y: e.y - .2, vx: (r() - .5) * 1.4, vy: -r() * .9, r: .1 + r() * .1, c: '230,225,205', t, T: .4 }); break;
      case 'boom': f.push({ k: 'ring', x: e.x, y: e.y, r: e.r, c: '255,180,70', t, T: .3, fill: 1 }); for (let i = 0; i < 7; i++) f.push({ k: 'puff', x: e.x, y: e.y, vx: (r() - .5) * 2.6, vy: -r() * 1.6, r: .14 + r() * .16, c: i < 3 ? '255,150,50' : '70,64,60', t, T: .5 + r() * .25 }); break;
      case 'frost': f.push({ k: 'ring', x: e.x, y: e.y, r: e.r, c: '150,225,255', t, T: .32, fill: 1 }); break;
      case 'hit': f.push({ k: 'puff', x: e.x, y: e.y, vx: 0, vy: 0, r: e.kind === 'bolt' ? .24 : .1, c: '255,245,210', t, T: .14 }); break;
      case 'zap': f.push({ k: 'zap', pts: jag(e.pts), t, T: .2 }); break;
      case 'breath': for (let i = 0; i < 16; i++) { const q = i / 16; f.push({ k: 'puff', x: e.x + (e.tx - e.x) * q, y: e.y - .8 + (e.ty - e.y + .4) * q, vx: (r() - .5) * .8, vy: -.4, r: .14 + q * .16, c: e.black ? '170,90,255' : '255,120,30', t: -q * .25, T: .5 }); } break;
      case 'build': case 'upgrade': case 'sell': for (let i = 0; i < 8; i++) f.push({ k: 'puff', x: e.x + (r() - .5) * .8, y: e.y + .35, vx: (r() - .5) * 1.5, vy: -r() * (e.e === 'upgrade' ? 2.4 : .6), r: .1 + r() * .1, c: e.e === 'upgrade' ? '255,215,90' : '215,205,180', t, T: .5 }); break;
      case 'leak': this.shake = .3; f.push({ k: 'text', x: e.x - .3, y: e.y - .9, s: '−' + e.n + ' ♥', c: '#ff6b5e', t, T: 1.2 }); break;
      case 'clear': f.push({ k: 'text', x: W / 2, y: 1.2, s: `Fala ${e.n} odparta  +${e.g}`, c: '#ffe9a8', t, T: 1.8, big: 1 }); break;
      case 'wave': f.push({ k: 'text', x: W / 2, y: H / 2, s: (e.boss ? 'Boss! ' : '') + 'Fala ' + e.n, c: e.boss ? '#ff8a6b' : '#fff', t, T: 1.5, big: 1 }); break;
    }
  }
  draw(G, alpha, dt, ui) {
    const g = this.g, T = this.T, m = this.map; if (!m || !T) return;
    if (!this.bg) this.bg = drawGround(m, T);
    g.setTransform(1, 0, 0, 1, 0, 0);
    if (this.shake > 0) { this.shake -= dt; g.translate(Math.sin(this.shake * 90) * T * .05, 0); }
    g.drawImage(this.bg, 0, 0); g.translate(0, Math.round(PAD * T));
    const adt = alpha * DT, now = G.time + adt, sel = ui.sel;
    if (ui.place) { g.fillStyle = 'rgba(255,255,255,.17)'; for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) if (G.canBuild(x, y)) g.fillRect((x + .06) * T, (y + .06) * T, .88 * T, .88 * T); }
    if (sel) this.range(sel.x, sel.y, sel.range, sel.type === 'banner' ? '255,205,70' : '255,255,255');
    // cienie i znaczniki pod postaciami
    const L = []; const o = this.o;
    for (const p of m.props) L.push({ y: p.y, k: 0, p });
    for (const e of this.ends) L.push({ y: e.y, k: 3, e });
    for (const t of G.towers) { L.push({ y: t.y + .42, k: 1, t }); if (t.buffed) { g.fillStyle = 'rgba(255,205,70,.38)'; this.ell(t.x, t.y + .22, .52, .27); } }
    for (const e of G.enemies) {
      at(e.path, Math.min(e.path.len, e.d + G.speedOf(e) * adt), o);
      const x = o.x + (o.dy ? e.off : 0), y = o.y + .28 + (o.dx ? e.off : 0);
      g.fillStyle = e.slowT > 0 ? 'rgba(120,215,255,.65)' : 'rgba(0,0,0,.28)'; this.ell(x, y, e.def.h * .33, e.def.h * .13);
      L.push({ y, k: 2, e, x });
    }
    L.sort((a, b) => a.y - b.y);
    for (const i of L) {
      if (i.k === 0) { const s = spr(m.biome + i.p.kind, propH(m, i.p) * T); g.drawImage(s, i.p.x * T - s.width / 2 | 0, i.p.y * T - s.height | 0); }
      else if (i.k === 3) { const s = spr(i.e.n, i.e.h * T); g.drawImage(s, i.e.x * T - s.width / 2 | 0, i.e.y * T - s.height | 0); }
      else if (i.k === 1) this.tower(i.t, now); else this.enemy(i.e, i.x, i.y, now);
    }
    for (const i of L) if (i.k === 2) this.bar(i.e, i.x, i.y);
    for (const s of G.shots) this.shot(s, adt);
    this.effects(dt);
    if (ui.place && ui.hover) {
      const { x, y } = ui.hover, ok = G.canBuild(x, y), r = TOWERS[ui.place].lv[0].range; this.range(x + .5, y + .5, r, ok ? '255,255,255' : '255,80,60');
      const s = spr(spriteOf(ui.place, 0), 1.35 * T); g.globalAlpha = ok ? .8 : .35; g.drawImage(s, (x + .5) * T - s.width / 2, (y + .92) * T - s.height); g.globalAlpha = 1;
    }
  }
  ell(x, y, a, b) { const g = this.g, T = this.T; g.beginPath(); g.ellipse(x * T, y * T, a * T, b * T, 0, 0, 7); g.fill(); }
  range(x, y, r, c) { const g = this.g, T = this.T; g.beginPath(); g.arc(x * T, y * T, r * T, 0, 7); g.fillStyle = `rgba(${c},.13)`; g.fill(); g.lineWidth = Math.max(1.5, T * .03); g.strokeStyle = `rgba(${c},.75)`; g.stroke(); }
  tower(t, now) {
    const g = this.g, T = this.T, k = Math.max(0, 1 - (now - t.fired) * 7), s = spr(spriteOf(t.type, t.lvl), (1.32 + t.lvl * .07) * T, t.aim < 0 && t.type !== 'banner' && t.type !== 'frost');
    const x = t.x * T, y = (t.y + .44) * T, h = s.height * (1 - k * .06), w = s.width * (1 + k * .04);
    if (t.stun > 0) g.globalAlpha = .55; g.drawImage(s, x - w / 2, y - h, w, h); g.globalAlpha = 1;
    if (t.stun > 0) for (let i = 0; i < 3; i++) { const a = now * 5 + i * 2.1; g.fillStyle = '#ffde59'; this.ell(t.x + Math.cos(a) * .3, t.y - .75 + Math.sin(a) * .1, .06, .06); }
    if (t.lvl) for (let i = 0; i <= t.lvl; i++) { const px = x + (i - t.lvl / 2) * T * .2; g.fillStyle = '#2b1d0e'; g.beginPath(); g.arc(px, y, T * .095, 0, 7); g.fill(); g.fillStyle = '#ffce3a'; g.beginPath(); g.arc(px, y, T * .062, 0, 7); g.fill(); }
  }
  enemy(e, x, y, now) {
    const g = this.g, T = this.T, d = e.def, ph = e.d * (d.boss ? 5 : 7) + e.id;
    const name = d.frames ? e.type + (Math.floor(e.d * (d.boss ? 5 : 7) + e.id) % 6) : e.type + '0', s = spr(name, d.h * T, e.face < 0);
    g.save();
    if (d.fly) { g.translate(x * T, (y - .45 + Math.sin(now * 5 + e.id) * .06) * T); g.scale(1, .86 + Math.sin(now * 16 + e.id) * .16); g.drawImage(s, -s.width / 2, -s.height * .8); }
    else { g.translate(x * T, y * T); if (!d.frames) { g.translate(0, -Math.abs(Math.sin(ph)) * T * .05); g.rotate(Math.sin(ph) * (e.type === 'wolf' ? .1 : .055)); } g.drawImage(s, -s.width / 2, -s.height); }
    g.restore();
    if (e.healed > 0) { g.fillStyle = '#7dff8a'; const px = (x + .22) * T, py = (y - d.h) * T, a = T * .05; g.fillRect(px - a / 2, py - a * 1.5, a, a * 3); g.fillRect(px - a * 1.5, py - a / 2, a * 3, a); }
  }
  bar(e, x, y) {
    if (e.hp >= e.max) return; const g = this.g, T = this.T, w = (e.def.boss ? 1.1 : .5) * T, h = Math.max(3, T * (e.def.boss ? .1 : .07)), px = x * T - w / 2, py = (y - e.def.h - (e.def.fly ? .3 : .1)) * T, k = Math.max(0, e.hp / e.max);
    g.fillStyle = '#1b120c'; g.fillRect(px - 1, py - 1, w + 2, h + 2); g.fillStyle = k > .5 ? '#6fdc4e' : k > .25 ? '#f5b83a' : '#f0503c'; g.fillRect(px, py, w * k, h);
  }
  shot(s, adt) {
    const g = this.g, T = this.T; let x = s.x, y = s.y;
    if (s.T) { const k = Math.min(1, (s.life + adt) / s.T); x = s.sx + (s.tx - s.sx) * k; y = s.sy + (s.ty - s.sy) * k - Math.sin(k * Math.PI) * .9; g.fillStyle = '#1d1a1a'; this.ell(x, y, .12, .12); g.fillStyle = '#6b6666'; this.ell(x - .03, y - .04, .035, .035); return; }
    const dx = s.tx - x, dy = s.ty - y, q = Math.hypot(dx, dy) || 1, m = Math.min(q, s.v * adt); x += dx / q * m; y += dy / q * m;
    if (s.kind === 'ice') { g.fillStyle = 'rgba(150,225,255,.45)'; this.ell(x, y, .17, .17); g.fillStyle = '#e9fbff'; this.ell(x, y, .08, .08); return; }
    const l = s.kind === 'bolt' ? .5 : .28; g.lineCap = 'round'; g.beginPath(); g.moveTo((x - dx / q * l) * T, (y - dy / q * l) * T); g.lineTo(x * T, y * T);
    g.strokeStyle = '#2a1a0d'; g.lineWidth = T * (s.kind === 'bolt' ? .11 : .075); g.stroke(); g.strokeStyle = s.kind === 'bolt' ? '#dfe8ee' : '#e8c27a'; g.lineWidth = T * (s.kind === 'bolt' ? .055 : .035); g.stroke();
  }
  effects(dt) {
    const g = this.g, T = this.T, F = this.fx; let n = 0;
    for (const f of F) {
      f.t += dt; if (f.t >= f.T) continue; F[n++] = f; if (f.t < 0) continue; const k = f.t / f.T, a = 1 - k;
      if (f.k === 'puff') { f.x += f.vx * dt; f.y += f.vy * dt; g.fillStyle = `rgba(${f.c},${a * .85})`; this.ell(f.x, f.y, f.r * (1 + k), f.r * (1 + k)); }
      else if (f.k === 'ring') { g.beginPath(); g.arc(f.x * T, f.y * T, f.r * (.4 + .6 * k) * T, 0, 7); g.fillStyle = `rgba(${f.c},${a * .3})`; g.fill(); g.strokeStyle = `rgba(${f.c},${a})`; g.lineWidth = T * .06 * a + 1; g.stroke(); }
      else if (f.k === 'zap') { g.beginPath(); f.pts.forEach((p, i) => i ? g.lineTo(p[0] * T, p[1] * T) : g.moveTo(p[0] * T, p[1] * T)); g.lineJoin = 'round'; g.strokeStyle = `rgba(150,80,255,${a * .8})`; g.lineWidth = T * .13; g.stroke(); g.strokeStyle = `rgba(245,235,255,${a})`; g.lineWidth = T * .045; g.stroke(); }
      else { const z = f.big ? .62 : .3; g.globalAlpha = Math.min(1, a * 2); g.font = `${z * T}px Baloo, sans-serif`; g.textAlign = 'center'; const y = (f.y - k * (f.big ? .25 : .6)) * T; g.lineWidth = z * T * .2; g.lineJoin = 'round'; g.strokeStyle = '#1b120c'; g.strokeText(f.s, f.x * T, y); g.fillStyle = f.c; g.fillText(f.s, f.x * T, y); g.globalAlpha = 1; }
    }
    F.length = n;
  }
}
function jag(p) { const o = [p[0]]; for (let i = 1; i < p.length; i++) { const [ax, ay] = p[i - 1], [bx, by] = p[i]; for (let k = 1; k < 5; k++) { const q = k / 5; o.push([ax + (bx - ax) * q + (Math.random() - .5) * .22, ay + (by - ay) * q + (Math.random() - .5) * .22]); } o.push(p[i]); } return o; }
