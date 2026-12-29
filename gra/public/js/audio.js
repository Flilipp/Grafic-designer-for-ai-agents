// Wszystkie dźwięki powstają na żywo w Web Audio, bez plików.
let ctx, out, noise; const last = {};
export let muted = false;
try { muted = localStorage.getItem('zh.mute') === '1'; } catch { /* brak dostępu do pamięci */ }
export function setMuted(v) { muted = v; try { localStorage.setItem('zh.mute', v ? '1' : '0'); } catch { /* jw. */ } if (out) out.gain.value = v ? 0 : .5; }
/** Przeglądarki pozwalają na dźwięk dopiero po kliknięciu. */
export function unlock() {
  if (!ctx) {
    const C = window.AudioContext || window.webkitAudioContext; if (!C) return;
    ctx = new C(); const comp = ctx.createDynamicsCompressor(); out = ctx.createGain(); out.gain.value = muted ? 0 : .5; out.connect(comp); comp.connect(ctx.destination);
    noise = ctx.createBuffer(1, ctx.sampleRate, ctx.sampleRate); const d = noise.getChannelData(0); for (let i = 0; i < d.length; i++) d[i] = Math.random() * 2 - 1;
  }
  if (ctx.state === 'suspended') ctx.resume();
}
function env(v, t, len, atk = .004) { const g = ctx.createGain(); g.gain.setValueAtTime(0, t); g.gain.linearRampToValueAtTime(v, t + atk); g.gain.exponentialRampToValueAtTime(.0008, t + len); g.connect(out); return g; }
function tone(type, f0, f1, len, v, dt = 0, atk) { const t = ctx.currentTime + dt, o = ctx.createOscillator(); o.type = type; o.frequency.setValueAtTime(f0, t); o.frequency.exponentialRampToValueAtTime(f1, t + len); o.connect(env(v, t, len, atk)); o.start(t); o.stop(t + len + .02); }
function hiss(type, f0, f1, len, v, dt = 0, q = 1) { const t = ctx.currentTime + dt, s = ctx.createBufferSource(), f = ctx.createBiquadFilter(); s.buffer = noise; f.type = type; f.Q.value = q; f.frequency.setValueAtTime(f0, t); f.frequency.exponentialRampToValueAtTime(f1, t + len); s.connect(f); f.connect(env(v, t, len)); s.start(t, Math.random() * .5); s.stop(t + len + .02); }
const S = {
  arrow: [60, () => hiss('bandpass', 2600, 900, .09, .22, 0, 2)],
  bolt: [80, () => { tone('triangle', 190, 70, .14, .4); hiss('bandpass', 1500, 400, .16, .3); }],
  ball: [90, () => { tone('sine', 150, 45, .2, .6); hiss('lowpass', 900, 200, .12, .3); }],
  ice: [90, () => { tone('sine', 1500, 2500, .12, .1); tone('triangle', 2200, 1200, .16, .06, .02); }],
  boom: [70, () => { hiss('lowpass', 1400, 90, .42, .6); tone('sine', 110, 32, .36, .6); }],
  zap: [90, () => { tone('sawtooth', 900, 110, .13, .12); hiss('highpass', 3000, 5200, .12, .16); }],
  build: [0, () => { tone('square', 180, 90, .07, .22); hiss('lowpass', 1200, 300, .1, .4); tone('square', 240, 120, .08, .2, .1); }],
  upgrade: [0, () => [523, 659, 784, 1047].forEach((f, i) => tone('triangle', f, f, .16, .2, i * .06))],
  sell: [0, () => [1400, 1900, 1600].forEach((f, i) => tone('sine', f, f * 1.02, .1, .16, i * .05))],
  click: [0, () => tone('triangle', 700, 480, .05, .18)],
  deny: [0, () => tone('square', 160, 120, .12, .12)],
  kill: [50, () => tone('triangle', 340, 90, .1, .16)],
  leak: [120, () => { tone('sawtooth', 220, 90, .32, .26); tone('square', 110, 60, .32, .16); }],
  wave: [0, () => { tone('sawtooth', 196, 196, .28, .12, 0, .04); tone('sawtooth', 294, 294, .45, .14, .24, .04); }],
  boss: [0, () => { tone('sawtooth', 90, 38, .9, .4, 0, .08); hiss('lowpass', 500, 100, .9, .4); }],
  breath: [100, () => hiss('bandpass', 400, 1600, .5, .4)],
  won: [0, () => [523, 659, 784, 1047, 784, 1047].forEach((f, i) => tone('triangle', f, f, .3, .26, i * .13))],
  lost: [0, () => [392, 349, 311, 196].forEach((f, i) => tone('sawtooth', f, f * .97, .4, .16, i * .22, .03))],
};
export function play(n) {
  if (!ctx || muted || ctx.state !== 'running') return;
  const s = S[n]; if (!s) return; const t = performance.now(); if (t - (last[n] || -1e9) < s[0]) return; last[n] = t; s[1]();
}
