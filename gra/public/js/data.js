// Cały balans gry w jednym miejscu. Odległości w polach mapy, czas w sekundach.
export const TOWERS = {
  archer: { name: 'Łucznicy', role: 'Szybka, tania, trafia też latających', air: true, kind: 'arrow', speed: 11, lv: [
    { cost: 70, dmg: 9, rate: 2.0, range: 2.6 }, { cost: 75, dmg: 15, rate: 2.3, range: 2.8 }, { cost: 140, dmg: 27, rate: 2.7, range: 3.1 }] },
  frost: { name: 'Kryształ mrozu', short: 'Mróz', role: 'Spowalnia grupy wrogów', air: true, kind: 'ice', speed: 9, magic: true, lv: [
    { cost: 90, dmg: 8, rate: 0.9, range: 2.5, splash: 0.8, slow: 0.30, slowT: 1.8 }, { cost: 85, dmg: 15, rate: 1.0, range: 2.7, splash: 0.95, slow: 0.38, slowT: 2.0 }, { cost: 150, dmg: 26, rate: 1.1, range: 3.0, splash: 1.1, slow: 0.46, slowT: 2.3 }] },
  bomb: { name: 'Bombarda', role: 'Obrażenia obszarowe, tylko naziemni', air: false, kind: 'ball', speed: 5.5, lv: [
    { cost: 115, dmg: 30, rate: 0.65, range: 2.8, splash: 1.1 }, { cost: 120, dmg: 54, rate: 0.7, range: 3.0, splash: 1.2 }, { cost: 210, dmg: 98, rate: 0.78, range: 3.2, splash: 1.35 }] },
  ballista: { name: 'Balista', role: 'Snajper: daleki zasięg, przebija pancerz', air: true, kind: 'bolt', speed: 20, pierce: 1, lv: [
    { cost: 140, dmg: 66, rate: 0.45, range: 4.6 }, { cost: 140, dmg: 125, rate: 0.5, range: 5.1 }, { cost: 250, dmg: 235, rate: 0.55, range: 5.8 }] },
  storm: { name: 'Wieża burzy', role: 'Piorun skacze po wrogach, omija pancerz', air: true, kind: 'zap', magic: true, lv: [
    { cost: 140, dmg: 24, rate: 0.9, range: 2.6, chain: 3 }, { cost: 140, dmg: 42, rate: 1.0, range: 2.8, chain: 4 }, { cost: 240, dmg: 72, rate: 1.1, range: 3.0, chain: 5 }] },
  banner: { name: 'Sztandar wojenny', short: 'Sztandar', role: 'Wzmacnia wieże w pobliżu (nie sumuje się)', air: false, kind: 'aura', lv: [
    { cost: 110, range: 1.6, buffD: 0.22, buffR: 0.12 }, { cost: 110, range: 2.0, buffD: 0.34, buffR: 0.18 }, { cost: 190, range: 2.4, buffD: 0.48, buffR: 0.25 }] },
};
export const SELL = 0.7;

export const ENEMIES = {
  goblin: { name: 'Goblin', trait: 'zwykły', hp: 34, speed: 1.05, gold: 5, lives: 1, h: 0.8, frames: 6 },
  wolf: { name: 'Wilk', trait: 'szybki', hp: 26, speed: 2.0, gold: 5, lives: 1, h: 0.62 },
  bat: { name: 'Nietoperz', trait: 'lata, omija bombardy', hp: 30, speed: 1.55, gold: 6, lives: 1, h: 0.62, fly: true },
  orc: { name: 'Ork', trait: 'wytrzymały', hp: 105, speed: 0.8, gold: 11, lives: 2, h: 1.0 },
  armor: { name: 'Pancerny ork', trait: 'pancerz osłabia strzały', hp: 95, speed: 0.72, gold: 13, lives: 2, h: 0.95, armor: 6 },
  shaman: { name: 'Szaman', trait: 'leczy pobliskich', hp: 85, speed: 0.85, gold: 14, lives: 1, h: 0.8, heal: 0.05, healR: 1.7 },
  troll: { name: 'Troll', trait: 'sam się leczy', hp: 260, speed: 0.62, gold: 22, lives: 3, h: 1.15, regen: 0.025 },
  chief: { name: 'Herszt orków', trait: 'boss, popędza swoich', hp: 1000, speed: 0.55, gold: 110, lives: 6, h: 1.45, boss: true, armor: 4, haste: 0.35, hasteR: 2.2 },
  dragon: { name: 'Czerwony smok', trait: 'boss, ogłusza wieże ogniem', hp: 1700, speed: 0.6, gold: 160, lives: 8, h: 1.6, boss: true, frames: 6, breath: 5, breathR: 2.6, stun: 2.5 },
  black: { name: 'Czarny smok', trait: 'boss, ogłusza wieże, leczy się', hp: 3000, speed: 0.55, gold: 300, lives: 15, h: 1.85, boss: true, frames: 6, breath: 4, breathR: 3, stun: 3, regen: 0.004 },
};

export const DIFFS = {
  easy: { name: 'Łatwy', hp: 0.75, gold: 260, lives: 25, score: 0.7 },
  normal: { name: 'Normalny', hp: 1.07, gold: 220, lives: 20, score: 1 },
  hard: { name: 'Trudny', hp: 1.25, gold: 200, lives: 15, score: 1.5 },
};

// Fala: lista grup [typ, liczba, odstęp, opóźnienie startu]
export const WAVES = [
  [['goblin', 8, 1.1, 0]],
  [['goblin', 12, 0.9, 0]],
  [['goblin', 8, 0.9, 0], ['wolf', 6, 0.7, 6]],
  [['orc', 5, 1.8, 0], ['goblin', 8, 0.7, 4]],
  [['chief', 1, 1, 3], ['goblin', 10, 0.8, 0]],
  [['bat', 9, 0.8, 0], ['goblin', 8, 0.8, 3]],
  [['armor', 6, 1.7, 0], ['wolf', 8, 0.6, 6]],
  [['orc', 8, 1.3, 0], ['shaman', 2, 3, 3]],
  [['wolf', 22, 0.4, 0]],
  [['dragon', 1, 1, 2], ['goblin', 16, 0.6, 0]],
  [['armor', 7, 1.4, 0], ['bat', 9, 0.7, 6]],
  [['troll', 4, 2.4, 0], ['goblin', 14, 0.5, 3]],
  [['orc', 12, 0.9, 0], ['shaman', 4, 2.2, 2]],
  [['bat', 24, 0.45, 0], ['wolf', 12, 0.5, 5]],
  [['chief', 2, 7, 0], ['armor', 10, 1, 2]],
  [['troll', 7, 1.7, 0], ['shaman', 4, 2.5, 2]],
  [['goblin', 45, 0.28, 0]],
  [['armor', 16, 0.8, 0], ['orc', 10, 1, 4]],
  [['wolf', 28, 0.32, 0], ['bat', 18, 0.45, 5]],
  [['dragon', 2, 8, 0], ['orc', 14, 0.8, 2]],
  [['troll', 11, 1.3, 0], ['armor', 10, 1, 4]],
  [['shaman', 8, 1.4, 1], ['orc', 20, 0.6, 0]],
  [['bat', 36, 0.32, 0], ['wolf', 24, 0.35, 4]],
  [['troll', 12, 1.1, 0], ['armor', 16, 0.7, 2], ['shaman', 6, 2, 3]],
  [['black', 1, 1, 6], ['chief', 2, 8, 0], ['orc', 16, 0.8, 2]],
];
export const FINAL_WAVE = WAVES.length;
export const RULES = { waveGap: 16, waveGold: 22, waveGoldStep: 2, earlyGold: 1, hpLin: 0.09, hpExp: 1.018, endlessExp: 1.10, armorGrow: 0.05 };
export const hpMul = n => (1 + RULES.hpLin * (n - 1)) * RULES.hpExp ** (n - 1) * RULES.endlessExp ** Math.max(0, n - FINAL_WAVE);
export function waveOf(n) {
  if (n <= FINAL_WAVE) return WAVES[n - 1];
  // tryb bez końca: powtarza późne fale, coraz liczniejsze i mocniejsze
  const k = n - FINAL_WAVE, base = WAVES[14 + ((k - 1) % 11)], m = 1 + k * 0.04;
  return base.map(([t, c, g, d]) => ENEMIES[t].boss ? [t, c + Math.floor(k / 11), g, d] : [t, Math.round(c * m), g / m, d]);
}
