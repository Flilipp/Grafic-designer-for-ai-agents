import { TOWERS, ENEMIES, DIFFS, FINAL_WAVE, waveOf } from './data.js';
import { MAPS, randomMap, buildMap, W, H } from './maps.js';
import { Game, DT, PRIOS } from './engine.js';
import { PAD, Renderer, loadAssets, icon, drawGround, spriteOf } from './render.js';
import * as snd from './audio.js';

const $ = id => document.getElementById(id), fmt = n => Math.round(n).toLocaleString('pl-PL');
const store = { get(k, d) { try { return JSON.parse(localStorage.getItem('zh.' + k)) ?? d; } catch { return d; } }, set(k, v) { try { localStorage.setItem('zh.' + k, JSON.stringify(v)); } catch { /* tryb prywatny */ } } };
const R = new Renderer($('c')), ui = { sel: null, place: null, hover: null };
let G = null, speed = 1, paused = false, acc = 0, prev = 0, mapIdx = 0, diff = store.get('diff', 'normal'), seed = Math.floor(Math.random() * 1e6), ready = false, sig = '', tapCell = '';
if (!DIFFS[diff]) diff = 'normal';
const TYPES = Object.keys(TOWERS), defs = () => [...MAPS, randomMap(seed)];
const best = (id, d) => store.get('best', {})[id + '|' + d];
function saveBest() { const all = store.get('best', {}), k = G.map.id + '|' + G.diffId, b = all[k]; if (!G.wave || (b && b.score >= G.score)) return !!b && b.score === G.score; all[k] = { score: G.score, wave: G.wave }; store.set('best', all); return true; }

// ---------- menu ----------
function drawMenu() {
  $('maps').replaceChildren(...defs().map((m, i) => {
    const b = document.createElement('button'), r = best(m.id, diff); b.className = 'map' + (i === mapIdx ? ' on' : ''); b.setAttribute('aria-pressed', i === mapIdx);
    if (ready) b.append(preview(m));
    b.insertAdjacentHTML('beforeend', `<b>${m.name}</b><span class="dim">${m.info || 'Kliknij ponownie, żeby wylosować inną.'}</span><span class="best">${r ? `Rekord ${fmt(r.score)}, fala ${r.wave}` : 'Brak rekordu'}</span>`);
    b.onclick = () => { snd.play('click'); if (i === MAPS.length && mapIdx === i) seed = Math.floor(Math.random() * 1e6); mapIdx = i; drawMenu(); };
    return b;
  }));
  $('diffs').replaceChildren(...Object.entries(DIFFS).map(([k, d]) => { const b = document.createElement('button'); b.textContent = d.name; b.className = k === diff ? 'on' : ''; b.setAttribute('aria-pressed', k === diff); b.onclick = () => { snd.play('click'); diff = k; store.set('diff', k); drawMenu(); }; return b; }));
}
const previews = {};
function preview(m) { const k = m.id + m.seed; if (!previews[k]) { if (m.id === 'losowa') for (const q in previews) if (q.startsWith('losowa')) delete previews[q]; previews[k] = drawGround(buildMap(m), 24, true); } return previews[k]; }
function start(def = defs()[mapIdx]) {
  G = new Game(buildMap(def), diff); G.src = def; R.setMap(G.map); Object.assign(ui, { sel: null, place: null, hover: null }); acc = 0; paused = false; sig = '';
  $('menu').hidden = $('dialog').hidden = true; layout(); refresh(true);
}
function toMenu() { if (G) saveBest(); G = null; $('dialog').hidden = true; $('menu').hidden = false; drawMenu(); }

// ---------- okna ----------
function dialog(html, buttons) {
  const box = $('dialog').firstElementChild; box.innerHTML = html;
  for (const [label, fn, cta] of buttons) { const b = document.createElement('button'); b.textContent = label; if (cta) b.className = 'cta'; b.onclick = () => { snd.play('click'); $('dialog').hidden = true; fn(); }; box.append(b); }
  $('dialog').hidden = false; box.querySelector('button')?.focus();
}
function pauseMenu() {
  const was = paused; paused = true; refresh();
  dialog('<h2>Pauza</h2><p>Klawisze: 1–6 wieże, U ulepsz, X sprzedaj, T cel, N następna fala, spacja pauza, M dźwięk. Shift przy stawianiu pozwala postawić kilka wież z rzędu.</p>', [['Wróć do gry', () => { paused = was; refresh(); }, 1], ['Zacznij od nowa', () => { saveBest(); start(G.src); }], ['Wybór mapy', toMenu]]);
}
function finish(won) {
  const rec = saveBest(), b = best(G.map.id, G.diffId); ui.place = null;
  dialog(`<h2>${won ? 'Zamek ocalony!' : 'Zamek padł'}</h2><div class="big">${fmt(G.score)}</div><p>${rec ? 'To Twój nowy rekord na tej mapie.' : `Rekord na tej mapie: ${fmt(b.score)}.`} Fala ${G.wave}, pokonani wrogowie: ${G.kills}.</p>`,
    [...(won ? [['Graj dalej bez końca', () => { G.goEndless(); refresh(true); }, 1]] : []), ['Jeszcze raz', () => start(G.src), !won], ['Wybór mapy', toMenu]]);
}

// ---------- panel ----------
function shop() {
  $('shop').replaceChildren(...TYPES.map((t, i) => {
    const b = document.createElement('button'), c = document.createElement('canvas'); b.className = 'tw'; b.dataset.t = t; b.title = TOWERS[t].name + ': ' + TOWERS[t].role; icon(c, t + '1', innerHeight < 620 || innerWidth < 700 ? 36 : 50);
    b.append(c); b.insertAdjacentHTML('beforeend', `<kbd>${i + 1}</kbd><span>${TOWERS[t].short || TOWERS[t].name}</span><b>${TOWERS[t].lv[0].cost}</b>`); b.onclick = () => pickTower(t); return b;
  }));
}
function pickTower(t) { if (!G) return; snd.play('click'); ui.place = ui.place === t ? null : t; ui.sel = null; tapCell = ''; refresh(true); }
const num = v => (Math.round(v * 10) / 10).toString().replace('.', ',');
function rows(type, l, n, t) {
  const out = [], add = (k, f, unit = '') => { if (l[k] === undefined) return; out.push(`<span>${f}</span><span>${num(t && (k === 'dmg' || k === 'rate') ? t[k] : l[k])}${unit}${n && n[k] !== l[k] ? ` <em>→ ${num(n[k] * (t && k === 'dmg' ? t.dmg / l.dmg : t && k === 'rate' ? t.rate / l.rate : 1))}${unit}</em>` : ''}</span>`); };
  const pct = (k, f) => { if (l[k]) out.push(`<span>${f}</span><span>${Math.round(l[k] * 100)}%${n ? ` <em>→ ${Math.round(n[k] * 100)}%</em>` : ''}</span>`); };
  add('dmg', 'Obrażenia'); add('rate', 'Strzały na sekundę'); add('range', 'Zasięg'); add('splash', 'Promień wybuchu'); add('chain', 'Trafia wrogów'); pct('slow', 'Spowolnienie'); pct('buffD', 'Premia do obrażeń'); pct('buffR', 'Premia do szybkości');
  return `<div class="kv">${out.join('')}</div>`;
}
function info() {
  const el = $('info'), t = ui.sel;
  if (t) {
    const d = TOWERS[t.type], n = d.lv[t.lvl + 1], c = G.upgradeCost(t);
    el.innerHTML = `<h2>${d.name}, poziom ${t.lvl + 1}</h2>${rows(t.type, t.l, n, t)}` +
      (t.type === 'banner' ? '' : `<div class="kv dealt"><span class="dim">Zadane obrażenia</span><span id="dealt"></span></div><div class="dim">Celuj w:</div><div class="prio">${Object.entries(PRIOS).map(([k, v]) => `<button data-p="${k}" class="${t.prio === k ? 'on' : ''}" aria-pressed="${t.prio === k}">${v}</button>`).join('')}</div>`) +
      `<div class="acts"><button class="cta" id="up" ${c && G.gold >= c ? '' : 'disabled'}>${c ? `Ulepsz za ${c}` : 'Najwyższy poziom'}</button><button id="sell">Sprzedaj za ${G.sellValue(t)}</button></div>`;
    el.querySelectorAll('[data-p]').forEach(b => b.onclick = () => { t.prio = b.dataset.p; snd.play('click'); refresh(true); });
    $('up').onclick = upgrade; $('sell').onclick = sell;
  } else if (ui.place) {
    const d = TOWERS[ui.place]; el.innerHTML = `<h2>${d.name}</h2><p class="dim">${d.role}.</p>${rows(ui.place, d.lv[0])}<p class="role">Wskaż jasne pole na mapie.</p><button id="cancel">Anuluj</button>`; $('cancel').onclick = () => { ui.place = null; refresh(true); };
  } else {
    const n = G.wave + 1; if (n > FINAL_WAVE && !G.endless) { el.innerHTML = '<h2>Ostatnia fala</h2><p class="dim">Wytrzymaj do końca!</p>'; return; }
    const sum = {}; for (const [k, c] of waveOf(n)) sum[k] = (sum[k] || 0) + c;
    el.innerHTML = `<h2>Następna fala: ${n}</h2><div class="next"></div>${G.towers.length ? '' : '<p class="role">Wybierz wieżę u góry i postaw ją przy drodze.</p>'}`;
    for (const k in sum) { const r = document.createElement('div'), c = document.createElement('canvas'); icon(c, k + '0', 34); r.append(c); r.insertAdjacentHTML('beforeend', `<span><b>${sum[k]} × ${ENEMIES[k].name}</b><br><span class="dim">${ENEMIES[k].trait}</span></span>`); el.lastElementChild.className === 'role' ? el.children[1].append(r) : el.querySelector('.next').append(r); }
  }
}
function upgrade() { const t = ui.sel; if (!t) return; if (!G.upgrade(t)) snd.play('deny'); refresh(true); }
function sell() { if (!ui.sel) return; G.sell(ui.sel); ui.sel = null; refresh(true); }
const set = (id, v) => { const e = $(id); if (e.textContent !== v) e.textContent = v; };
/** Odświeża tylko to, co się zmieniło; panel buduje od nowa dopiero przy zmianie stanu. */
function refresh(force) {
  if (!G) return;
  set('lives', String(G.lives)); set('gold', fmt(G.gold)); set('wave', G.endless ? `${G.wave} ∞` : `${G.wave}/${FINAL_WAVE}`); set('score', fmt(G.score));
  const cd = Math.ceil(G.countdown), last = !G.endless && G.wave >= FINAL_WAVE;
  set('call', last ? 'Ostatnia fala' : !G.wave ? 'Zacznij falę 1' : G.canCall ? `Fala ${G.wave + 1} za ${cd} s (+${cd})` : `Fala ${G.wave} nadchodzi`); $('call').disabled = !G.canCall;
  const t = ui.sel; if (t && $('dealt')) set('dealt', fmt(t.dealt));
  const s = [G.wave, G.endless, ui.place, t?.id, t?.lvl, t?.buffed, t?.dmg, t && G.gold >= G.upgradeCost(t), !G.towers.length, TYPES.map(k => +(G.gold >= TOWERS[k].lv[0].cost)).join(''), speed, paused, snd.muted].join();
  if (!force && s === sig) return; sig = s;
  for (const b of $('shop').children) { b.classList.toggle('poor', G.gold < TOWERS[b.dataset.t].lv[0].cost); b.classList.toggle('on', b.dataset.t === ui.place); }
  for (const b of $('speeds').children) { const on = b.dataset.v ? !paused && +b.dataset.v === speed : paused; b.classList.toggle('on', on); b.setAttribute('aria-pressed', on); }
  $('mute').textContent = snd.muted ? '🔇' : '🔊'; $('mute').setAttribute('aria-label', snd.muted ? 'Włącz dźwięk' : 'Wycisz dźwięk'); info();
}

// ---------- sterowanie ----------
const cell = e => { const b = $('c').getBoundingClientRect(), x = Math.floor((e.clientX - b.left) / b.width * W), y = Math.floor((e.clientY - b.top) / b.height * (H + PAD) - PAD); return x >= 0 && y >= 0 && x < W && y < H ? { x, y } : null; };
$('c').addEventListener('pointermove', e => { if (e.pointerType !== 'touch') ui.hover = cell(e); });
$('c').addEventListener('pointerleave', e => { if (e.pointerType !== 'touch') ui.hover = null; });
$('c').addEventListener('pointerdown', e => {
  if (!G || G.status !== 'play' || e.button) return; const p = cell(e); if (!p) return; const t = G.byCell.get(p.y * W + p.x);
  if (ui.place && !t) {
    // na dotyku pierwsze stuknięcie pokazuje zasięg, drugie w to samo pole stawia wieżę
    if (e.pointerType === 'touch' && tapCell !== p.x + ',' + p.y) { tapCell = p.x + ',' + p.y; ui.hover = p; return; }
    ui.hover = p; if (G.build(ui.place, p.x, p.y)) { if (!e.shiftKey) ui.place = null; tapCell = ''; } else snd.play('deny');
  } else { ui.place = null; ui.sel = t && t !== ui.sel ? t : null; if (t) snd.play('click'); }
  refresh(true);
});
$('c').addEventListener('contextmenu', e => { e.preventDefault(); ui.place = ui.sel = null; refresh(true); });
const togglePause = () => { paused = !paused; snd.play('click'); refresh(); };
const call = () => { if (G.callWave()) { paused = false; refresh(true); } };
const mute = () => { snd.setMuted(!snd.muted); snd.play('click'); refresh(true); };
$('call').onclick = call; $('pause').onclick = togglePause; $('mute').onclick = mute; $('menuBtn').onclick = () => { snd.play('click'); pauseMenu(); };
for (const b of document.querySelectorAll('[data-v]')) b.onclick = () => { speed = +b.dataset.v; paused = false; snd.play('click'); refresh(); };
$('start').onclick = () => { snd.unlock(); snd.play('click'); start(); };
addEventListener('pointerdown', snd.unlock, true); addEventListener('keydown', snd.unlock, true);
addEventListener('keydown', e => {
  if (!G || !$('dialog').hidden || e.ctrlKey || e.metaKey || e.altKey) return; const k = e.key.toLowerCase();
  if (k === ' ') { e.preventDefault(); togglePause(); } else if (k >= '1' && k <= '6') pickTower(TYPES[k - 1]); else if (k === 'n') call(); else if (k === 'u') upgrade(); else if (k === 'x') sell(); else if (k === 'm') mute();
  else if (k === 't' && ui.sel) { const p = Object.keys(PRIOS); ui.sel.prio = p[(p.indexOf(ui.sel.prio) + 1) % 4]; refresh(true); } else if (k === 'escape') { if (ui.place || ui.sel) { ui.place = ui.sel = null; refresh(true); } else pauseMenu(); }
});
addEventListener('keyup', e => { if (e.key === ' ' && G && $('dialog').hidden) e.preventDefault(); });
document.addEventListener('visibilitychange', () => { if (document.hidden && G && G.status === 'play' && $('dialog').hidden) { paused = true; refresh(); } });

// ---------- pętla ----------
function layout() { const s = $('stage'), c = getComputedStyle(s); R.resize(s.clientWidth - parseFloat(c.paddingLeft) * 2, s.clientHeight - parseFloat(c.paddingTop) * 2); }
addEventListener('resize', () => { if (ready) { shop(); layout(); refresh(true); } });
const VOICE = { shot: e => e.kind, kill: 1, boom: 1, zap: 1, build: 1, upgrade: 1, sell: 1, leak: 1, boss: 1, breath: 1, won: 1, lost: 1, wave: 1 };
function frame(t) {
  requestAnimationFrame(frame); const dt = Math.min(.1, (t - prev) / 1000 || 0); prev = t; if (!G) return;
  const run = !paused && $('dialog').hidden && G.status === 'play';
  if (run) { acc += dt * speed; while (acc >= DT) { G.step(); acc -= DT; } }
  let end = '';
  for (const e of G.events) { R.event(e); const v = VOICE[e.e]; if (v) snd.play(v === 1 ? e.e : v(e)); if (e.e === 'won' || e.e === 'lost') end = e.e; if (e.e === 'clear') saveBest(); }
  G.events.length = 0; if (ui.sel && !G.towers.includes(ui.sel)) ui.sel = null;
  R.draw(G, run ? acc / DT : 0, run ? dt * speed : paused ? 0 : dt, ui); refresh();
  if (end) finish(end === 'won');
}
if (new URLSearchParams(location.search).has('debug')) window.zh = { get G() { return G; }, R, ui };
drawMenu();
loadAssets().then(() => document.fonts.load('20px Baloo', 'Żółć')).catch(e => { if (!R || /grafiki/.test(e.message)) throw e; }).then(() => { ready = true; shop(); drawMenu(); $('start').disabled = false; $('start').textContent = 'Graj'; requestAnimationFrame(frame); }).catch(e => { $('start').textContent = 'Błąd wczytywania'; console.error(e); });
