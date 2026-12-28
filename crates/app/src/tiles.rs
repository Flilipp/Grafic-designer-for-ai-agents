//! Zestawy 16 pasujących kafelków z dwóch bezszwowych tekstur. Kształt przejścia liczy program, a nie model AI,
//! więc krawędzie sąsiednich kafelków zgadzają się zawsze.
//!
//! - `path`: droga; numer kafelka = suma boków, na które droga wychodzi (góra 1, prawo 2, dół 4, lewo 8),
//! - `terrain`: brzeg dwóch terenów; numer = suma rogów z drugim terenem (lewy górny 1, prawy górny 2, prawy dolny 4, lewy dolny 8).
use image::{imageops, Rgb, RgbImage};
use serde_json::{json, Value};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Path,
    Terrain,
}

pub struct Look {
    /// szerokość drogi jako część kafelka (0.2..0.8)
    pub width: f32,
    /// nieregularność brzegu (0 = gładki, 1 = mocno postrzępiony)
    pub roughness: f32,
    /// przyciemnienie wzdłuż granicy (0..1)
    pub edge: f32,
    pub seed: u32,
}

fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77) ^ seed.wrapping_mul(0xC2B2_AE3D);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    ((h ^ (h >> 15)) & 0xFFFF) as f32 / 32767.5 - 1.0
}

/// Szum -1..1, który powtarza się co kafelek (współrzędne 0..1), więc na wspólnej krawędzi ma tę samą wartość.
fn noise(u: f32, v: f32, seed: u32) -> f32 {
    let octave = |cells: i32, seed: u32| {
        let (x, y) = (u * cells as f32, v * cells as f32);
        let (xi, yi) = (x.floor() as i32, y.floor() as i32);
        let s = |t: f32| t * t * (3.0 - 2.0 * t);
        let (fx, fy) = (s(x - xi as f32), s(y - yi as f32));
        let g = |dx: i32, dy: i32| hash((xi + dx).rem_euclid(cells), (yi + dy).rem_euclid(cells), seed);
        let l = |a: f32, b: f32, t: f32| a + (b - a) * t;
        l(l(g(0, 0), g(1, 0), fx), l(g(0, 1), g(1, 1), fx), fy)
    };
    octave(5, seed) * 0.65 + octave(11, seed ^ 0x55) * 0.35
}

/// Odległość od środka drogi (w kafelkach). Na krawędzi z wyjściem to zawsze |odległość od środka krawędzi|.
fn path_distance(u: f32, v: f32, mask: u8) -> f32 {
    let corner = match mask {
        3 => Some((1.0, 0.0)),
        6 => Some((1.0, 1.0)),
        12 => Some((0.0, 1.0)),
        9 => Some((0.0, 0.0)),
        _ => None,
    };
    if let Some((cx, cy)) = corner {
        return (((u - cx).powi(2) + (v - cy).powi(2)).sqrt() - 0.5).abs(); // zakręt: ćwiartka okręgu
    }
    let seg = |bx: f32, by: f32| {
        let (dx, dy) = (bx - 0.5, by - 0.5);
        let t = (((u - 0.5) * dx + (v - 0.5) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        ((u - 0.5 - dx * t).powi(2) + (v - 0.5 - dy * t).powi(2)).sqrt()
    };
    [(1, 0.5, 0.0), (2, 1.0, 0.5), (4, 0.5, 1.0), (8, 0.0, 0.5)].iter().filter(|(b, _, _)| mask & b != 0).map(|&(_, x, y)| seg(x, y)).fold(f32::INFINITY, f32::min)
}

/// > 0 wewnątrz drugiego terenu/drogi; wartość to przybliżona odległość od granicy w kafelkach.
fn field(kind: Kind, mask: u8, u: f32, v: f32, look: &Look) -> f32 {
    if mask == 0 {
        return -1.0;
    }
    let n = noise(u, v, look.seed) * look.roughness;
    match kind {
        Kind::Path => {
            // droga z szumem nie może dotknąć rogu kafelka, bo sąsiad po skosie jej nie ma
            let half = (look.width / 2.0).min(0.47 - 0.08 * look.roughness);
            half - path_distance(u, v, mask) + n * 0.08
        }
        Kind::Terrain => {
            if mask == 15 {
                return 1.0;
            }
            let c = |b: u8| if mask & b != 0 { 1.0 } else { 0.0 };
            let (top, bottom) = (c(1) + (c(2) - c(1)) * u, c(8) + (c(4) - c(8)) * u);
            (top + (bottom - top) * v) - 0.5 + n * 0.16
        }
    }
}

/// 16 kafelków `size` px; indeks w wektorze = numer z opisu modułu. Tekstury muszą być bezszwowe.
pub fn tileset(kind: Kind, ground: &RgbImage, over: &RgbImage, size: u32, look: &Look) -> Vec<RgbImage> {
    let fit = |t: &RgbImage| {
        let s = t.width().min(t.height());
        if t.dimensions() == (size, size) { t.clone() } else { imageops::resize(&imageops::crop_imm(t, 0, 0, s, s).to_image(), size, size, imageops::FilterType::Lanczos3) }
    };
    let (ground, over) = (fit(ground), fit(over));
    let aa = 0.75 / size as f32;
    (0..16u8)
        .map(|mask| {
            RgbImage::from_fn(size, size, |x, y| {
                let f = field(kind, mask, (x as f32 + 0.5) / size as f32, (y as f32 + 0.5) / size as f32, look);
                let a = (f / aa * 0.5 + 0.5).clamp(0.0, 1.0);
                let shade = 1.0 - look.edge * (1.0 - f.abs() / 0.045).max(0.0);
                let (g, o) = (ground.get_pixel(x, y).0, over.get_pixel(x, y).0);
                Rgb([0, 1, 2].map(|i| ((g[i] as f32 * (1.0 - a) + o[i] as f32 * a) * shade).round() as u8))
            })
        })
        .collect()
}

pub fn sheet(tiles: &[RgbImage]) -> RgbImage {
    let s = tiles[0].width();
    let mut out = RgbImage::new(s * 4, s * 4);
    for (i, t) in tiles.iter().enumerate() {
        imageops::replace(&mut out, t, (i as u32 % 4 * s) as i64, (i as u32 / 4 * s) as i64);
    }
    out
}

pub fn describe(kind: Kind, size: u32) -> Value {
    let names: [(u8, &str); 4] = match kind {
        Kind::Path => [(1, "top"), (2, "right"), (4, "bottom"), (8, "left")],
        Kind::Terrain => [(1, "top_left"), (2, "top_right"), (4, "bottom_right"), (8, "bottom_left")],
    };
    let tiles: Vec<Value> = (0..16u8)
        .map(|m| {
            let on: Vec<&str> = names.iter().filter(|(b, _)| m & b != 0).map(|n| n.1).collect();
            json!({"index": m, "file": format!("tile_{m:02}.png"), "x": m as u32 % 4 * size, "y": m as u32 / 4 * size, "connects": on})
        })
        .collect();
    json!({
        "image": "sheet.png", "tile_size": size, "columns": 4,
        "kind": if kind == Kind::Path { "path" } else { "terrain" },
        "index_bits": names.iter().map(|(b, n)| (n.to_string(), json!(b))).collect::<serde_json::Map<_, _>>(),
        "tiles": tiles,
    })
}

/// Przykładowa mapa 8x6 złożona z kafelków: numery kafelków wierszami.
pub fn sample_map(kind: Kind) -> Vec<Vec<u8>> {
    match kind {
        Kind::Path => {
            let m = ["........", "#####...", "....#...", "..######", "..#.#...", "..###..."].map(|r| r.bytes().map(|b| b == b'#').collect::<Vec<_>>());
            let on = |x: i32, y: i32| (0..6).contains(&y) && (0..8).contains(&x) && m[y as usize][x as usize];
            (0..6)
                .map(|y| {
                    (0..8)
                        .map(|x| {
                            if !on(x, y) {
                                return 0;
                            }
                            // droga na brzegu mapy prowadzi poza nią
                            let side = |dx: i32, dy: i32| on(x + dx, y + dy) || (dx != 0 && !(0..8).contains(&(x + dx)));
                            side(0, -1) as u8 + side(1, 0) as u8 * 2 + side(0, 1) as u8 * 4 + side(-1, 0) as u8 * 8
                        })
                        .collect()
                })
                .collect()
        }
        Kind::Terrain => {
            let c = [".........", ".###.....", ".####.##.", "..###.##.", "...#.....", ".#...###.", "........."].map(|r| r.bytes().map(|b| b == b'#').collect::<Vec<_>>());
            (0..6).map(|y| (0..8).map(|x| c[y][x] as u8 + c[y][x + 1] as u8 * 2 + c[y + 1][x + 1] as u8 * 4 + c[y + 1][x] as u8 * 8).collect()).collect()
        }
    }
}

pub fn render_map(map: &[Vec<u8>], tiles: &[RgbImage]) -> RgbImage {
    let s = tiles[0].width();
    let mut out = RgbImage::new(s * map[0].len() as u32, s * map.len() as u32);
    for (y, row) in map.iter().enumerate() {
        for (x, t) in row.iter().enumerate() {
            imageops::replace(&mut out, &tiles[*t as usize], (x as u32 * s) as i64, (y as u32 * s) as i64);
        }
    }
    out
}

/// Największa średnia różnica między stykającymi się krawędziami wszystkich par, które wolno postawić obok siebie.
pub fn worst_seam(kind: Kind, tiles: &[RgbImage]) -> f32 {
    let s = tiles[0].width();
    let diff = |a: &RgbImage, b: &RgbImage, horizontal: bool| {
        (0..s)
            .map(|i| {
                let (p, q) = if horizontal { (a.get_pixel(s - 1, i), b.get_pixel(0, i)) } else { (a.get_pixel(i, s - 1), b.get_pixel(i, 0)) };
                (0..3).map(|c| (p.0[c] as f32 - q.0[c] as f32).abs()).sum::<f32>() / 3.0
            })
            .sum::<f32>()
            / s as f32
    };
    let bit = |m: usize, b: usize| m & b != 0;
    let mut worst = 0f32;
    for a in 0..16 {
        for b in 0..16 {
            let (h, v) = match kind {
                Kind::Path => (bit(a, 2) == bit(b, 8), bit(a, 4) == bit(b, 1)),
                Kind::Terrain => (bit(a, 2) == bit(b, 1) && bit(a, 4) == bit(b, 8), bit(a, 8) == bit(b, 1) && bit(a, 4) == bit(b, 2)),
            };
            if h {
                worst = worst.max(diff(&tiles[a], &tiles[b], true));
            }
            if v {
                worst = worst.max(diff(&tiles[a], &tiles[b], false));
            }
        }
    }
    worst
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRASS: [u8; 3] = [60, 140, 50];
    const SAND: [u8; 3] = [200, 170, 100];

    fn set(kind: Kind, look: &Look) -> Vec<RgbImage> {
        tileset(kind, &RgbImage::from_pixel(64, 64, Rgb(GRASS)), &RgbImage::from_pixel(64, 64, Rgb(SAND)), 64, look)
    }

    #[test]
    fn every_allowed_pair_fits() {
        for kind in [Kind::Path, Kind::Terrain] {
            for (width, roughness) in [(0.3, 0.0), (0.5, 0.5), (0.8, 1.0)] {
                for seed in 0..4 {
                    let t = set(kind, &Look { width, roughness, edge: 0.35, seed });
                    let w = worst_seam(kind, &t);
                    assert!(w < 9.0, "{kind:?} szerokość {width} szorstkość {roughness} ziarno {seed}: szew {w}");
                }
            }
        }
    }

    #[test]
    fn exits_are_where_the_number_says() {
        let look = Look { width: 0.5, roughness: 0.5, edge: 0.0, seed: 1 };
        let t = set(Kind::Path, &look);
        let c = set(Kind::Terrain, &look);
        for m in 0..16usize {
            for (b, x, y) in [(1, 32, 0), (2, 63, 32), (4, 32, 63), (8, 0, 32)] {
                assert_eq!(t[m].get_pixel(x, y).0, if m & b != 0 { SAND } else { GRASS }, "droga {m} bok {b}");
            }
            for (b, x, y) in [(1, 0, 0), (2, 63, 0), (4, 63, 63), (8, 0, 63)] {
                assert_eq!(c[m].get_pixel(x, y).0, if m & b != 0 { SAND } else { GRASS }, "teren {m} róg {b}");
            }
        }
    }

    #[test]
    fn sample_maps_use_only_matching_neighbours() {
        for kind in [Kind::Path, Kind::Terrain] {
            let m = sample_map(kind);
            let bit = |v: u8, b: u8| v & b != 0;
            for y in 0..6 {
                for x in 0..7 {
                    let (a, b) = (m[y][x], m[y][x + 1]);
                    match kind {
                        Kind::Path => assert_eq!(bit(a, 2), bit(b, 8)),
                        Kind::Terrain => assert!(bit(a, 2) == bit(b, 1) && bit(a, 4) == bit(b, 8)),
                    }
                }
            }
            assert_eq!(render_map(&m, &set(kind, &Look { width: 0.5, roughness: 0.4, edge: 0.3, seed: 2 })).dimensions(), (512, 384));
        }
    }

    #[test]
    fn description_matches_the_sheet() {
        let d = describe(Kind::Path, 64);
        assert_eq!(d["tiles"][6]["connects"], json!(["right", "bottom"]));
        assert_eq!((d["tiles"][6]["x"].as_u64(), d["tiles"][6]["y"].as_u64()), (Some(128), Some(64)));
        assert_eq!(d["index_bits"]["left"], 8);
    }
}
