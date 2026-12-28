//! Automatyczna kontrola jakości: miary liczone z pikseli, bez dodatkowego modelu.
//! Nie ocenia, czy obraz jest ładny ani czy zgadza się z opisem; wyłapuje wyniki, które na pewno są nieudane.
//! Progi dobrano na wynikach FLUX.2 klein i FastWan 2.2 z próby z 2026-12-26.
use crate::sprites;
use image::RgbaImage;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Quality {
    pub passed: bool,
    /// która próba została zachowana i ile ich było
    pub attempt: u32,
    pub attempts: u32,
    pub issues: Vec<String>,
    /// cechy z opisu, które model sprawdził na obrazie; puste = zgodności z opisem nie sprawdzano
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checked: Vec<String>,
}

/// Wykryte wady; `penalty` porządkuje próby, gdy żadna nie jest dobra (0 = bez wad).
#[derive(Clone, Debug, Default)]
pub struct Verdict {
    pub issues: Vec<String>,
    pub penalty: f32,
}

impl Verdict {
    pub fn add(&mut self, issue: String, penalty: f32) {
        self.issues.push(issue);
        self.penalty += penalty;
    }

    pub fn join(mut self, o: Verdict) -> Verdict {
        self.issues.extend(o.issues);
        self.penalty += o.penalty;
        self
    }

    pub fn passed(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Obiekt bez tła: czy cały mieści się w kadrze i czy jest jeden.
pub fn check_object(img: &RgbaImage) -> Verdict {
    let mut v = Verdict::default();
    let (w, h) = img.dimensions();
    let solid = |x: u32, y: u32| img.get_pixel(x, y).0[3] > 128;
    let sides = [
        ("lewa", (0..h).filter(|y| solid(0, *y)).count() as f32 / h as f32),
        ("prawa", (0..h).filter(|y| solid(w - 1, *y)).count() as f32 / h as f32),
        ("górna", (0..w).filter(|x| solid(*x, 0)).count() as f32 / w as f32),
        ("dolna", (0..w).filter(|x| solid(*x, h - 1)).count() as f32 / w as f32),
    ];
    let cut: Vec<&str> = sides.iter().filter(|s| s.1 > 0.03).map(|s| s.0).collect();
    if !cut.is_empty() {
        v.add(format!("obiekt jest ucięty przez krawędź obrazu ({})", cut.join(", ")), 1.0 + sides.iter().map(|s| s.1).sum::<f32>());
    }
    let mut parts = sprites::blobs(img, 128);
    parts.sort_unstable_by(|a, b| b.cmp(a));
    if let [big, second, ..] = parts[..] {
        let share = second as f32 / big as f32;
        if share > 0.25 {
            v.add(format!("na obrazie jest więcej niż jeden obiekt (drugi ma {:.0}% wielkości pierwszego)", share * 100.0), 1.0 + share);
        }
    }
    v
}

/// Porównanie dwóch obiektów po przycięciu do wspólnej wielkości.
#[derive(Debug, Clone, Copy)]
pub struct Likeness {
    /// część obiektu, której kolor wyraźnie się zmienił (0..1)
    pub changed: f32,
    /// zgodność konturów i rysunku (1 = ten sam rysunek)
    pub edges: f32,
}

pub fn compare(a: &RgbaImage, b: &RgbaImage) -> Option<Likeness> {
    const N: usize = 64;
    let small = |i: &RgbaImage| {
        let (x, y, w, h) = sprites::bbox(i)?;
        let s = sprites::resize_rgba(&image::imageops::crop_imm(i, x, y, w, h).to_image(), N as u32, N as u32);
        // na białym tle, żeby kolor niewidocznych pikseli nie miał znaczenia
        Some(s.pixels().map(|p| { let k = p.0[3] as f32 / 255.0; ([0, 1, 2].map(|c| p.0[c] as f32 * k + 255.0 * (1.0 - k)), k) }).collect::<Vec<_>>())
    };
    let (a, b) = (small(a)?, small(b)?);
    let object: Vec<usize> = (0..N * N).filter(|i| a[*i].1.max(b[*i].1) > 0.5).collect();
    if object.is_empty() {
        return None;
    }
    let changed = object.iter().filter(|i| (0..3).map(|c| (a[**i].0[c] - b[**i].0[c]).abs()).sum::<f32>() / 3.0 > 30.0).count() as f32 / object.len() as f32;
    let edges = |s: &[([f32; 3], f32)]| {
        let at = |x: i32, y: i32| s[(y.clamp(0, N as i32 - 1) * N as i32 + x.clamp(0, N as i32 - 1)) as usize].0.iter().sum::<f32>() / 3.0;
        let soft: Vec<f32> = (0..(N * N) as i32).map(|i| (0..9).map(|k| at(i % N as i32 + k % 3 - 1, i / N as i32 + k / 3 - 1)).sum::<f32>() / 9.0).collect();
        object.iter().flat_map(|&i| [soft[if i % N + 1 < N { i + 1 } else { i }] - soft[i], soft[if i + N < N * N { i + N } else { i }] - soft[i]]).collect::<Vec<f32>>()
    };
    let (ea, eb) = (edges(&a), edges(&b));
    let dot = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(p, q)| p * q).sum::<f32>();
    let norm = (dot(&ea, &ea) * dot(&eb, &eb)).sqrt();
    // dwa gładkie obiekty bez rysunku są pod tym względem takie same
    Some(Likeness { changed, edges: if norm > 0.0 { dot(&ea, &eb) / norm } else { 1.0 } })
}

/// Wariant ma się wyraźnie różnić od wzorca. `new_view`: ten sam obiekt z innej strony, więc musi się zmienić rysunek, a nie tylko kolor.
pub fn check_variant(src: &RgbaImage, new: &RgbaImage, new_view: bool) -> Verdict {
    let mut v = Verdict::default();
    let Some(l) = compare(src, new) else {
        v.add("obraz jest pusty".into(), 10.0);
        return v;
    };
    if new_view && l.edges > 0.6 {
        v.add(format!("obiekt nie został obrócony (rysunek zgodny ze wzorcem w {:.0}%)", l.edges * 100.0), 1.0 + l.edges);
    } else if !new_view && l.changed < 0.15 {
        v.add(format!("wariant prawie nie różni się od wzorca (zmienione {:.0}% obiektu)", l.changed * 100.0), 2.0 - l.changed);
    }
    v
}

/// Różnica palet dwóch obiektów: 0 = te same kolory w tych samych proporcjach, 1 = żadnych wspólnych.
pub fn palette_gap(a: &RgbaImage, b: &RgbaImage) -> f32 {
    let hist = |i: &RgbaImage| {
        let mut h = [0f32; 125];
        // kolor dzieli się między sąsiednie przedziały: przy sztywnych granicach płasko malowana postać o odcień
        // jaśniejsza dawała różnicę 0,49 (próba z API z 2026-12-28), a tak daje 0,28
        for p in i.pixels().filter(|p| p.0[3] > 128) {
            let at = [0, 1, 2].map(|c| p.0[c] as f32 / 255.0 * 4.0);
            let low = at.map(|x| (x as usize).min(3));
            for k in 0..8usize {
                let up = [k >> 2 & 1, k >> 1 & 1, k & 1];
                let part = |c: usize| if up[c] == 1 { at[c] - low[c] as f32 } else { 1.0 - at[c] + low[c] as f32 };
                h[(0..3).fold(0, |n, c| n * 5 + low[c] + up[c])] += part(0) * part(1) * part(2);
            }
        }
        let n = h.iter().sum::<f32>().max(1.0);
        h.map(|x| x / n)
    };
    hist(a).iter().zip(hist(b)).map(|(x, y)| (x - y).abs()).sum::<f32>() / 2.0
}

/// Klatka animacji z póz: ta sama postać co we wzorcu, ale inna poza niż w poprzedniej klatce.
/// `calm`: ruch z natury drobny (np. oddychanie), więc wystarczy, że klatki nie są identyczne.
pub fn check_pose(source: &RgbaImage, previous: Option<&RgbaImage>, img: &RgbaImage, calm: bool) -> Verdict {
    let mut v = Verdict::default();
    // dobre pozy w próbach miały do 0,30, inny skin tego samego obiektu 0,66
    let gap = palette_gap(source, img);
    if gap > 0.35 {
        v.add(format!("postać ma inne kolory niż we wzorcu (różnica {:.0}%)", gap * 100.0), 1.0 + gap);
    }
    // sąsiednie pozy udanego chodu miały zgodność do 0,81, a niemal powtórzone pozy biegu od 0,88
    if let Some(l) = previous.and_then(|p| compare(p, img)).filter(|l| l.changed < 0.04 || (!calm && l.edges > 0.85)) {
        v.add(format!("poza prawie nie różni się od poprzedniej klatki (rysunek zgodny w {:.0}%)", l.edges * 100.0), 1.0 + l.edges);
    }
    v
}

/// `clean`: najgorsza zgodność tła z zadanym kolorem (0..1), `motion`: `sprites::motion`, `min_motion`: najmniejszy oczekiwany ruch.
pub fn check_animation(frames: &[RgbaImage], clean: f32, motion: f32, min_motion: f32, looped: bool) -> Verdict {
    let mut v = Verdict::default();
    if motion < min_motion {
        v.add("postać rusza się bardzo mało; jeśli to nie miał być spokojny ruch, opisz dokładnie, co robią nogi, ręce i tułów".into(), 2.0 - motion / min_motion);
    }
    if clean < 0.85 {
        v.add(format!("model wideo zmienił jednolite tło (zgodność brzegu {:.0}%), krawędzie klatek mogą być niedokładne", clean * 100.0), 2.0 - clean);
    }
    let area: Vec<f32> = frames.iter().map(|f| f.pixels().filter(|p| p.0[3] > 128).count() as f32).collect();
    let (lo, hi) = area.iter().fold((f32::MAX, 0f32), |(l, h), a| (l.min(*a), h.max(*a)));
    // śmierć albo wybuch może legalnie zmienić wielkość, pętla nie
    if looped && lo < hi * 0.6 {
        v.add(format!("wielkość postaci skacze między klatkami ({:.0}% największej)", lo / hi.max(1.0) * 100.0), 2.0 - lo / hi.max(1.0));
    }
    if looped && frames.len() > 2 {
        let step = motion.max(1.0);
        let seam = sprites::motion(&[frames[frames.len() - 1].clone(), frames[0].clone()]);
        if seam > step * 2.0 && seam > 12.0 {
            v.add(format!("widoczny skok w miejscu zapętlenia ({:.1} raza większy niż zwykły ruch)", seam / step), (seam / step).min(4.0) / 2.0);
        }
    }
    v
}

/// Wykonuje do `attempts` prób i zostawia najlepszą. `run` dostaje numer próby (od 0), `drop_it` sprząta odrzuconą.
/// Błąd kolejnej próby nie przepada wcześniejszego wyniku.
pub fn best_of<T>(attempts: u32, mut run: impl FnMut(u32) -> Result<(T, Verdict), String>, mut drop_it: impl FnMut(T)) -> Result<(T, Quality), String> {
    let mut best: Option<(T, Verdict, u32)> = None;
    let mut done = 0;
    for i in 0..attempts.max(1) {
        let (t, v) = match run(i) {
            Ok(r) => r,
            Err(e) if best.is_none() => return Err(e),
            Err(_) => break,
        };
        done = i + 1;
        let better = best.as_ref().is_none_or(|b| v.penalty < b.1.penalty);
        let ok = v.passed();
        if better {
            if let Some((old, ..)) = best.replace((t, v, i + 1)) {
                drop_it(old);
            }
        } else {
            drop_it(t);
        }
        if ok {
            break;
        }
    }
    let (t, v, attempt) = best.expect("co najmniej jedna próba");
    Ok((t, Quality { passed: v.passed(), attempt, attempts: done, issues: v.issues, checked: vec![] }))
}

/// Seed kolejnej próby: pierwsza używa podanego, następne są powtarzalne.
pub fn seed_for(seed: i64, attempt: u32) -> i64 {
    (seed + attempt as i64 * 7919) % 2_000_000_000
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn boxes(rects: &[(u32, u32, u32, u32, [u8; 3])]) -> RgbaImage {
        RgbaImage::from_fn(100, 100, |x, y| {
            rects.iter().rev().find(|r| x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3).map_or(Rgba([0, 0, 0, 0]), |r| Rgba([r.4[0], r.4[1], r.4[2], 255]))
        })
    }
    const GREY: [u8; 3] = [120, 120, 120];
    const RED: [u8; 3] = [200, 20, 20];

    #[test]
    fn cut_off_and_doubled_objects_are_reported() {
        assert!(check_object(&boxes(&[(20, 20, 60, 60, GREY)])).passed());
        // drobny oddzielny element (iskra, flaga) to nie drugi obiekt
        assert!(check_object(&boxes(&[(20, 20, 60, 60, GREY), (90, 5, 5, 5, RED)])).passed());
        assert!(check_object(&boxes(&[(20, 40, 60, 60, GREY)])).issues[0].contains("dolna"));
        assert!(check_object(&boxes(&[(5, 20, 35, 60, GREY), (55, 20, 35, 60, GREY)])).issues[0].contains("więcej niż jeden"));
    }

    #[test]
    fn unchanged_variant_and_unturned_view_are_reported() {
        let src = boxes(&[(20, 20, 60, 60, GREY), (30, 30, 10, 20, RED)]);
        let recolor = boxes(&[(20, 20, 60, 60, [90, 160, 240]), (30, 30, 10, 20, RED)]);
        let turned = boxes(&[(20, 20, 60, 60, GREY), (60, 55, 15, 20, RED)]);
        assert!(!check_variant(&src, &src, false).passed());
        assert!(check_variant(&src, &recolor, false).passed());
        assert!(!check_variant(&src, &src, true).passed());
        assert!(!check_pose(&src, Some(&src), &src, true).passed() && check_pose(&src, Some(&src), &turned, false).passed() && check_pose(&src, None, &src, false).passed());
        assert!(check_pose(&src, None, &recolor, false).issues[0].contains("kolory"));
        assert!(check_variant(&src, &turned, true).passed(), "{:?}", compare(&src, &turned));
    }

    #[test]
    fn standing_animation_and_jumping_loop_are_reported() {
        let at = |x: u32| boxes(&[(x, 30, 30, 40, GREY)]);
        let still = vec![at(30); 4];
        assert!(!check_animation(&still, 1.0, sprites::motion(&still), 6.0, true).passed());
        let walk: Vec<_> = [20, 26, 32, 26].map(at).to_vec();
        assert!(check_animation(&walk, 1.0, sprites::motion(&walk), 6.0, true).passed());
        let slide: Vec<_> = [10, 18, 26, 34, 42].map(at).to_vec();
        assert!(check_animation(&slide, 1.0, sprites::motion(&slide), 6.0, true).issues[0].contains("zapętlenia"));
        assert!(check_animation(&slide, 1.0, sprites::motion(&slide), 6.0, false).passed());
    }

    #[test]
    fn best_attempt_is_kept_and_the_rest_removed() {
        let penalties = [3.0, 1.0, 2.0];
        let mut dropped = vec![];
        let run = |i: u32| { let mut v = Verdict::default(); v.add("wada".into(), penalties[i as usize]); Ok((i, v)) };
        let (kept, q) = best_of(3, run, |i| dropped.push(i)).unwrap();
        assert_eq!((kept, q.passed, q.attempt, q.attempts), (1, false, 2, 3));
        assert_eq!(dropped, [0, 2]);
        // dobra próba kończy szukanie, a błąd kolejnej nie kasuje wcześniejszego wyniku
        assert_eq!(best_of(5, |i| Ok((i, Verdict::default())), |_| ()).unwrap().1.attempts, 1);
        let r = best_of(3, |i| if i == 0 { run(0) } else { Err("brak pamięci".into()) }, |_| ()).unwrap();
        assert_eq!((r.0, r.1.attempts), (0, 1));
        assert!(best_of(3, |_| Err::<((), Verdict), _>("x".into()), |_| ()).is_err());
    }
}
