// Logika gry bez grafiki i dźwięku. Tego samego kodu używa przeglądarka i symulator.
import { TOWERS, ENEMIES, DIFFS, RULES, SELL, FINAL_WAVE, hpMul, waveOf } from './data.js';
import { at, W, H } from './maps.js';
export const DT = 1 / 30;
export const PRIOS = { first: 'Pierwszy', last: 'Ostatni', strong: 'Najsilniejszy', near: 'Najbliższy' };

export class Game {
  constructor(map, diff = 'normal') {
    this.map = map; this.diff = DIFFS[diff]; this.diffId = diff;
    this.gold = this.diff.gold; this.lives = this.maxLives = this.diff.lives;
    this.wave = 0; this.time = 0; this.score = 0; this.kills = 0;
    this.enemies = []; this.towers = []; this.shots = []; this.queue = [];
    this.events = []; this.countdown = -1; this.status = 'play'; this.endless = false; this.uid = 1;
    this.byCell = new Map(); this.dealt = {}; this.spent = {};
  }
  canBuild(x, y) { return x >= 0 && y >= 0 && x < W && y < H && !this.map.grid[y * W + x] && !this.byCell.has(y * W + x); }
  build(type, x, y) {
    const c = TOWERS[type].lv[0].cost;
    if (this.status !== 'play' || !this.canBuild(x, y) || this.gold < c) return null;
    const t = { id: this.uid++, type, cx: x, cy: y, x: x + .5, y: y + .5, lvl: 0, cd: 0, prio: 'first', paid: c, stun: 0, dealt: 0, aim: 1, fired: -9 };
    this.gold -= c; this.spent[type] = (this.spent[type] || 0) + c;
    this.towers.push(t); this.byCell.set(y * W + x, t); this.refresh(); this.events.push({ e: 'build', x: t.x, y: t.y });
    return t;
  }
  upgradeCost(t) { const l = TOWERS[t.type].lv[t.lvl + 1]; return l ? l.cost : 0; }
  upgrade(t) {
    const c = this.upgradeCost(t);
    if (this.status !== 'play' || !c || this.gold < c) return false;
    this.gold -= c; t.paid += c; t.lvl++; this.spent[t.type] += c; this.refresh(); this.events.push({ e: 'upgrade', x: t.x, y: t.y });
    return true;
  }
  sellValue(t) { return Math.floor(t.paid * SELL); }
  sell(t) {
    const i = this.towers.indexOf(t); if (i < 0 || this.status !== 'play') return;
    this.gold += this.sellValue(t); this.towers.splice(i, 1); this.byCell.delete(t.cy * W + t.cx); this.refresh(); this.events.push({ e: 'sell', x: t.x, y: t.y });
  }
  /** Przelicza statystyki wież razem z premią od sztandarów (liczy się tylko najlepszy). */
  refresh() {
    const banners = this.towers.filter(t => t.type === 'banner');
    for (const t of this.towers) {
      const l = TOWERS[t.type].lv[t.lvl]; let d = 0, r = 0;
      if (t.type !== 'banner') for (const b of banners) {
        const bl = TOWERS.banner.lv[b.lvl];
        if ((b.x - t.x) ** 2 + (b.y - t.y) ** 2 <= bl.range ** 2 + 1e-6) { d = Math.max(d, bl.buffD); r = Math.max(r, bl.buffR); }
      }
      t.buffed = d > 0; t.range = l.range; t.dmg = (l.dmg || 0) * (1 + d); t.rate = (l.rate || 0) * (1 + r); t.l = l; t.def = TOWERS[t.type];
    }
  }
  get canCall() { return this.status === 'play' && !this.queue.length && (this.endless || this.wave < FINAL_WAVE); }
  callWave() {
    if (!this.canCall) return false;
    if (this.countdown > 0) { const g = Math.ceil(this.countdown * RULES.earlyGold); this.gold += g; this.score += g * 2; }
    this.countdown = -1; const n = ++this.wave, np = this.map.path.length; let k = 0;
    for (const [type, count, gap, delay] of waveOf(n)) for (let i = 0; i < count; i++) this.queue.push({ at: this.time + delay + i * gap, type, path: k++ % np, n });
    this.queue.sort((a, b) => b.at - a.at); // zdejmujemy z końca
    this.events.push({ e: 'wave', n, boss: waveOf(n).some(g => ENEMIES[g[0]].boss) });
    return true;
  }
  spawn(q) {
    const def = ENEMIES[q.type], hp = def.hp * hpMul(q.n) * this.diff.hp;
    const e = { id: this.uid++, type: q.type, def, hp, max: hp, path: this.map.path[q.path], d: 0, slow: 0, slowT: 0, haste: 0, armor: (def.armor || 0) * (1 + RULES.armorGrow * (q.n - 1)), breath: def.breath || 0, off: ((this.uid * 37) % 11 - 5) / 32, x: 0, y: 0, dx: 1, dy: 0, face: 1, healed: 0 };
    at(e.path, 0, e); this.enemies.push(e);
    if (def.boss) this.events.push({ e: 'boss', type: q.type });
  }
  hurt(e, dmg, t) {
    if (e.hp <= 0) return;
    const def = t.def;
    if (e.armor && !def.magic && !def.pierce) dmg = Math.max(dmg * .2, dmg - e.armor);
    const real = Math.min(dmg, e.hp); e.hp -= dmg; t.dealt += real; this.dealt[t.type] = (this.dealt[t.type] || 0) + real;
    if (e.hp <= 0) {
      this.gold += e.def.gold; this.kills++; this.score += Math.round(e.def.gold * 2 * this.diff.score);
      this.events.push({ e: 'kill', x: e.x, y: e.y, type: e.type, gold: e.def.gold });
    }
  }
  chill(e, l) { const s = l.slow * (e.def.boss ? .5 : 1); if (s >= e.slow || e.slowT <= 0) e.slow = s; e.slowT = Math.max(e.slowT, l.slowT); }
  pick(t) {
    let best = null, bv = -Infinity; const r2 = t.range * t.range, p = t.prio, air = t.def.air;
    for (const e of this.enemies) {
      if (e.hp <= 0 || (e.def.fly && !air)) continue;
      const q = (e.x - t.x) ** 2 + (e.y - t.y) ** 2; if (q > r2) continue;
      const v = p === 'first' ? e.d - e.path.len : p === 'last' ? -(e.d - e.path.len) : p === 'strong' ? e.hp : -q;
      if (v > bv) { bv = v; best = e; }
    }
    return best;
  }
  splash(x, y, r, dmg, t) {
    for (const e of this.enemies) {
      if (e.hp <= 0 || (e.def.fly && !t.def.air)) continue;
      const q = Math.hypot(e.x - x, e.y - y); if (q > r) continue;
      this.hurt(e, dmg * (1 - .4 * q / r), t); if (t.l.slow) this.chill(e, t.l);
    }
  }
  fire(t, e) {
    t.aim = e.x < t.x ? -1 : 1; t.fired = this.time;
    if (t.def.kind === 'zap') { // piorun trafia od razu i skacze
      const pts = [[t.x, t.y - .9]], hit = new Set(); let cur = e, dmg = t.dmg;
      for (let i = 0; cur && i < t.l.chain; i++) {
        hit.add(cur); pts.push([cur.x, cur.y - .25]); const { x, y } = cur; this.hurt(cur, dmg, t); dmg *= .8;
        let b = null, bq = 1.5 ** 2;
        for (const o of this.enemies) if (o.hp > 0 && !hit.has(o)) { const q = (o.x - x) ** 2 + (o.y - y) ** 2; if (q < bq) { bq = q; b = o; } }
        cur = b;
      }
      this.events.push({ e: 'zap', pts }); return;
    }
    const s = { t, e, x: t.x, y: t.y - .75, sx: t.x, sy: t.y - .75, tx: e.x, ty: e.y - .2, kind: t.def.kind, v: t.def.speed, dmg: t.dmg, l: t.l, life: 0 };
    if (s.kind === 'ball') { // pocisk nie śledzi celu, więc wyprzedza jego ruch
      const T = Math.max(.25, Math.hypot(e.x - s.x, e.y - s.y) / s.v), o = {};
      at(e.path, Math.min(e.path.len, e.d + this.speedOf(e) * T), o); s.tx = o.x; s.ty = o.y; s.T = T;
    }
    this.shots.push(s); this.events.push({ e: 'shot', kind: s.kind, x: s.x, y: s.y });
  }
  speedOf(e) { return e.def.speed * (1 - (e.slowT > 0 ? e.slow : 0)) * (1 + e.haste); }
  step() {
    if (this.status !== 'play') return;
    this.time += DT; const E = this.enemies;
    while (this.queue.length && this.queue[this.queue.length - 1].at <= this.time) {
      this.spawn(this.queue.pop());
      if (!this.queue.length && (this.endless || this.wave < FINAL_WAVE)) this.countdown = RULES.waveGap;
    }
    for (const e of E) e.haste = 0;
    for (const e of E) { // leczenie i aury wrogów
      const d = e.def;
      if (d.regen && e.hp < e.max) e.hp = Math.min(e.max, e.hp + e.max * d.regen * DT);
      if (d.heal) for (const o of E) if (o !== e && o.hp < o.max && !o.def.boss && (o.x - e.x) ** 2 + (o.y - e.y) ** 2 < d.healR ** 2) { o.hp = Math.min(o.max, o.hp + o.max * d.heal * DT); o.healed = .3; }
      if (d.haste) for (const o of E) if (o !== e && !o.def.boss && (o.x - e.x) ** 2 + (o.y - e.y) ** 2 < d.hasteR ** 2) o.haste = d.haste;
      if (d.breath && (e.breath -= DT) <= 0) {
        let b = null, bq = d.breathR ** 2;
        for (const t of this.towers) { const q = (t.x - e.x) ** 2 + (t.y - e.y) ** 2; if (q < bq && t.stun <= 0) { bq = q; b = t; } }
        if (b) { b.stun = d.stun; e.breath = d.breath; this.events.push({ e: 'breath', x: e.x, y: e.y, tx: b.x, ty: b.y, black: e.type === 'black' }); } else e.breath = .5;
      }
    }
    for (const e of E) {
      e.d += this.speedOf(e) * DT; if (e.slowT > 0) e.slowT -= DT; if (e.healed > 0) e.healed -= DT;
      if (e.d >= e.path.len) {
        e.hp = 0; e.gone = true; this.lives -= e.def.lives; this.events.push({ e: 'leak', x: e.x, y: e.y, n: e.def.lives });
        if (this.lives <= 0) { this.lives = 0; this.status = 'lost'; this.events.push({ e: 'lost' }); return; }
      } else { at(e.path, e.d, e); if (e.dx) e.face = e.dx; }
    }
    for (const t of this.towers) {
      if (t.stun > 0) { t.stun -= DT; continue; }
      if (!t.rate) continue;
      if ((t.cd -= DT) > 0) continue;
      const e = this.pick(t);
      if (e) { this.fire(t, e); t.cd = Math.max(t.cd + 1 / t.rate, 0); } else t.cd = 0;
    }
    let n = 0;
    for (const s of this.shots) {
      s.life += DT;
      if (s.T) {
        const k = Math.min(1, s.life / s.T); s.x = s.sx + (s.tx - s.sx) * k; s.y = s.sy + (s.ty - s.sy) * k;
        if (k >= 1) { this.splash(s.x, s.y, s.l.splash, s.dmg, s.t); this.events.push({ e: 'boom', x: s.x, y: s.y, r: s.l.splash }); continue; }
      } else {
        if (s.e.hp > 0) { s.tx = s.e.x; s.ty = s.e.y - .2; }
        const dx = s.tx - s.x, dy = s.ty - s.y, q = Math.hypot(dx, dy), m = s.v * DT;
        if (q <= m) {
          if (s.l.splash) { this.splash(s.tx, s.ty + .2, s.l.splash, s.dmg, s.t); this.events.push({ e: 'frost', x: s.tx, y: s.ty, r: s.l.splash }); }
          else if (s.e.hp > 0) { this.hurt(s.e, s.dmg, s.t); this.events.push({ e: 'hit', x: s.tx, y: s.ty, kind: s.kind }); }
          continue;
        }
        s.x += dx / q * m; s.y += dy / q * m;
      }
      this.shots[n++] = s;
    }
    this.shots.length = n; n = 0;
    for (const e of E) if (e.hp > 0) E[n++] = e;
    E.length = n;
    if (!this.queue.length && !n && this.wave && this.paidWave !== this.wave) { // fala pokonana
      this.paidWave = this.wave; const g = RULES.waveGold + RULES.waveGoldStep * this.wave; this.gold += g; this.score += Math.round(this.wave * 20 * this.diff.score);
      this.events.push({ e: 'clear', n: this.wave, g });
      if (this.wave === FINAL_WAVE && !this.endless) { this.score += Math.round((1000 + this.lives * 60) * this.diff.score); this.status = 'won'; this.events.push({ e: 'won' }); }
    }
    if (this.status === 'play' && this.countdown > 0 && (this.countdown -= DT) <= 0) { this.countdown = 0; this.callWave(); }
  }
  goEndless() { this.endless = true; this.status = 'play'; this.countdown = RULES.waveGap; }
}
