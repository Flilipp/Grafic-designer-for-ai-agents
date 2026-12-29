// Balans bez grafiki: node sim/symulacja.mjs [partii na komórkę] [normal|easy|hard|all] [plik raportu]
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads';
import { cpus } from 'node:os';
import { writeFileSync } from 'node:fs';
import { MAPS, randomMap, buildMap } from '../public/js/maps.js';
import { TOWERS } from '../public/js/data.js';
import { play } from './bot.mjs';
const T = Object.keys(TOWERS), mix = { archer: 3, frost: 1.5, bomb: 2, ballista: 1.5, storm: 2, banner: 1 };
const without = k => Object.fromEntries(Object.entries(mix).filter(e => e[0] !== k));
const S = { 'mieszana': { w: mix } };
for (const k of T) if (k !== 'banner') S['tylko ' + k] = { w: { [k]: 1 } };
for (const k of T) S['bez ' + k] = { w: without(k) };
Object.assign(S, {
  'duet archer+frost': { w: { archer: 3, frost: 1 } }, 'duet bomb+ballista': { w: { bomb: 1, ballista: 1 } }, 'duet storm+frost': { w: { storm: 2, frost: 1 } }, 'duet archer+bomb': { w: { archer: 1, bomb: 1 } },
  'dużo, bez ulepszeń': { w: mix, up: .05 }, 'mało, ulepszone': { w: mix, up: .9 }, 'losowa': { w: { archer: 1, frost: 1, bomb: 1, ballista: 1, storm: 1, banner: 1 }, care: .1 },
  'nowicjusz': { w: { archer: 3, frost: 1, bomb: 1 }, care: .3, up: .2 },
});
const maps = [...MAPS.map(m => [m.id, () => m]), ['losowa', i => randomMap(1000 + i)]];
if (!isMainThread) {
  const cache = {};
  parentPort.on('message', j => { const m = cache[j.m + j.i * (j.m === 'losowa')] ||= buildMap(maps.find(x => x[0] === j.m)[1](j.i)); parentPort.postMessage({ ...j, r: play(m, j.d, S[j.s], j.i * 7919 + 13) }); });
} else {
  const N = +process.argv[2] || 20, ds = !process.argv[3] || process.argv[3] === 'normal' ? ['normal'] : process.argv[3] === 'all' ? ['easy', 'normal', 'hard'] : [process.argv[3]];
  const jobs = []; for (const d of ds) for (const s in S) for (const [m] of maps) for (let i = 0; i < N; i++) jobs.push({ d, s, m, i });
  const t0 = Date.now(), res = []; let k = 0; const total = jobs.length;
  await Promise.all(Array.from({ length: cpus().length }, () => new Promise(done => {
    const w = new Worker(new URL(import.meta.url)); const next = () => { if (k < total) w.postMessage(jobs[k++]); else { w.terminate(); done(); } };
    w.on('message', r => { res.push(r); next(); }); w.on('error', e => { throw e; }); next();
  })));
  const avg = (a, f) => a.reduce((s, x) => s + f(x), 0) / (a.length || 1), pc = v => (v * 100).toFixed(0) + '%';
  let out = `# Raport symulacji\n\n${total} partii, ${N} na każdą parę strategia + mapa.\n`;
  for (const d of ds) {
    const R = res.filter(r => r.d === d);
    out += `\n## Poziom: ${d}\n\n| Strategia | Wygrane | Śr. fala | Życia na koniec wygranych | ${maps.map(m => m[0]).join(' | ')} |\n|---|---|---|---|${maps.map(() => '---').join('|')}|\n`;
    for (const s in S) { const a = R.filter(r => r.s === s), won = a.filter(r => r.r.won); out += `| ${s} | ${pc(won.length / a.length)} | ${avg(a, r => r.r.wave).toFixed(1)} | ${won.length ? pc(avg(won, r => r.r.lives)) : '-'} | ${maps.map(([m]) => { const b = a.filter(r => r.m === m); return pc(b.filter(r => r.r.won).length / b.length); }).join(' | ')} |\n`; }
    const mx = R.filter(r => r.s === 'mieszana'), dt = {}, sp = {}; for (const r of mx) for (const t of T) { dt[t] = (dt[t] || 0) + (r.r.dealt[t] || 0); sp[t] = (sp[t] || 0) + (r.r.spent[t] || 0); }
    out += `\nObrażenia na 1 złota w strategii mieszanej: ${T.filter(t => t !== 'banner').map(t => `${TOWERS[t].name} ${(dt[t] / sp[t]).toFixed(1)}`).join(', ')}.\n`;
    const lost = R.filter(r => !r.r.won), h = {}; for (const r of lost) h[r.r.wave] = (h[r.r.wave] || 0) + 1;
    out += `\nNa której fali kończą się przegrane: ${Object.entries(h).map(([w, n]) => `${w}: ${n}`).join(', ')}.\nŚredni czas wygranej partii przy 1x: ${(avg(R.filter(r => r.r.won), r => r.r.time) / 60).toFixed(1)} min.\n`;
  }
  console.log(out); console.error(((Date.now() - t0) / 1000).toFixed(1) + ' s'); if (process.argv[4]) writeFileSync(process.argv[4], out);
}
