// Gracz komputerowy: strategia to wagi wież, skłonność do ulepszania i staranność ustawiania.
import { Game, DT } from '../public/js/engine.js';
import { TOWERS, FINAL_WAVE } from '../public/js/data.js';
import { at, W, H, rng } from '../public/js/maps.js';

const cover = new WeakMap();
function coverage(map) { // punkty drogi co 0,25 pola
  if (!cover.has(map)) { const pts = []; for (const p of map.path) for (let d = 0; d < p.len; d += .25) { const o = at(p, d, {}); pts.push([o.x, o.y]); } cover.set(map, pts); }
  return cover.get(map);
}
function place(g, type, r, care) {
  const range = TOWERS[type].lv[0].range, pts = coverage(g.map), c = [];
  for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) if (g.canBuild(x, y)) {
    let v = 0;
    if (type === 'banner') {
      const near = t => (t.cx - x) ** 2 + (t.cy - y) ** 2 <= range ** 2;
      const have = g.towers.filter(t => t.type === 'banner');
      for (const t of g.towers) if (t.type !== 'banner' && near(t) && !have.some(b => (b.cx - t.cx) ** 2 + (b.cy - t.cy) ** 2 <= b.range ** 2)) v += t.paid;
    } else {
      for (const p of pts) if ((p[0] - x - .5) ** 2 + (p[1] - y - .5) ** 2 <= range * range) v++;
      for (const t of g.towers) if (t.type === 'banner' && (t.cx - x) ** 2 + (t.cy - y) ** 2 <= t.range ** 2) v *= 1.25;
    }
    if (v > 0) c.push([v * (1 - (1 - care) * r()), x, y]);
  }
  c.sort((a, b) => b[0] - a[0]); return c[0];
}
export function play(map, diff, strat, seed, maxWave = FINAL_WAVE) {
  const g = new Game(map, diff), r = rng(seed), w = strat.w, types = Object.keys(w);
  const care = strat.care ?? .85, up = strat.up ?? .5, max = strat.max ?? 99; let goal = null, tick = 0; const at0 = { ...{} };
  const choose = () => {
    const cand = g.towers.filter(t => g.upgradeCost(t));
    if (cand.length && (r() < up || g.towers.length >= max)) { const t = cand.sort((a, b) => b.dealt / b.paid - a.dealt / a.paid)[r() < .7 ? 0 : Math.floor(r() * cand.length)]; return { t }; }
    // buduje typ, którego najbardziej brakuje względem zadanych proporcji
    const n = {}; for (const t of g.towers) n[t.type] = (n[t.type] || 0) + 1;
    let best = null, bv = -1;
    for (const k of types) { if (k === 'banner' && g.towers.length < 3) continue; const v = w[k] / ((n[k] || 0) + 1) * (.75 + r() * .5); if (v > bv) { bv = v; best = k; } }
    return { b: best };
  };
  const act = () => {
    for (let i = 0; i < 20; i++) {
      goal ||= choose();
      if (goal.t) { if (!g.towers.includes(goal.t) || !g.upgradeCost(goal.t)) { goal = null; continue; } if (!g.upgrade(goal.t)) return; goal = null; }
      else {
        if (g.gold < TOWERS[goal.b].lv[0].cost) return;
        const c = place(g, goal.b, r, care); if (!c) { goal = null; if (!g.towers.some(t => g.upgradeCost(t))) return; continue; }
        const t = g.build(goal.b, c[1], c[2]); if (t && goal.b === 'ballista') t.prio = 'strong'; goal = null;
      }
    }
  };
  if (maxWave > FINAL_WAVE) g.endless = true;
  const waves = [];
  while (g.status === 'play' && g.wave <= maxWave && g.time < 6000) {
    if (tick++ % 15 === 0) {
      act();
      if (g.canCall && (!g.wave || (!g.enemies.length && g.countdown < 14))) { waves.push(g.lives); g.callWave(); }
    }
    g.step(); g.events.length = 0;
  }
  return { won: g.status === 'won', wave: g.wave, lives: g.lives / g.maxLives, time: g.time, score: g.score, dealt: g.dealt, spent: g.spent, waves, n: g.towers.length, sig: Math.round(g.time / DT) };
}
