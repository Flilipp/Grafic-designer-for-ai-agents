//! Klatki animacji: przygotowanie obrazu startowego na jednolitym tle, wycinanie tła kolorem, wspólne kadrowanie,
//! arkusz sprite'ów z opisem JSON (format Aseprite) i podgląd GIF.
use image::{imageops, Rgb, RgbImage, Rgba, RgbaImage};
use rayon::prelude::*;
use serde_json::{json, Value};

/// Kolor tła dla modelu wideo: ten, który najbardziej różni się od kolorów obiektu.
pub const KEYS: [(&str, [u8; 3]); 3] = [("magenta", [255, 0, 255]), ("green", [0, 255, 0]), ("blue", [0, 0, 255])];

fn dist(a: [u8; 3], b: [u8; 3]) -> f32 {
    (0..3).map(|i| (a[i] as f32 - b[i] as f32).powi(2)).sum::<f32>().sqrt()
}

/// Odległość od koloru tła, w której cień liczy się jako tło: cień to ten sam kolor, tylko ciemniejszy.
/// Prawie czarne piksele (kontur obiektu) mierzymy zwykłą odległością.
fn key_dist(p: [u8; 3], bg: [u8; 3]) -> f32 {
    let (p, b) = (p.map(|c| c as f32), bg.map(|c| c as f32));
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let t = dot(p, b) / dot(b, b).max(1.0);
    let len = |k: f32| (0..3).map(|i| (p[i] - k * b[i]).powi(2)).sum::<f32>().sqrt();
    let s = ((t - 0.3) / 0.2).clamp(0.0, 1.0);
    len(1.0) * (1.0 - s) + len(t.min(1.0)) * s
}

/// (nazwa koloru, kolor, odległość najbliższych 5% pikseli obiektu od tego koloru)
pub fn pick_key(obj: &RgbaImage) -> (&'static str, [u8; 3], f32) {
    KEYS.iter()
        .map(|(n, k)| {
            let mut d: Vec<f32> = obj.pixels().filter(|p| p.0[3] > 200).step_by(7).map(|p| key_dist([p.0[0], p.0[1], p.0[2]], *k)).collect();
            d.sort_by(f32::total_cmp);
            (*n, *k, d.get(d.len() / 20).copied().unwrap_or(255.0))
        })
        .max_by(|a, b| a.2.total_cmp(&b.2))
        .unwrap()
}

/// Prostokąt obejmujący nieprzezroczyste piksele: (x, y, szerokość, wysokość).
pub fn bbox(img: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in img.enumerate_pixels() {
        if p.0[3] > 8 {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
    }
    (x0 <= x1).then(|| (x0, y0, x1 - x0 + 1, y1 - y0 + 1))
}

/// Skalowanie z alfą wmnożoną w kolor: bez tego kolor niewidocznych pikseli wychodzi na krawędzie.
pub fn resize_rgba(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    if img.dimensions() == (w, h) {
        return img.clone();
    }
    let pre = image::Rgba32FImage::from_fn(img.width(), img.height(), |x, y| {
        let p = img.get_pixel(x, y).0.map(|c| c as f32 / 255.0);
        Rgba([p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
    });
    let r = imageops::resize(&pre, w, h, imageops::FilterType::Triangle);
    RgbaImage::from_fn(w, h, |x, y| {
        let p = r.get_pixel(x, y).0;
        if p[3] < 1.0 / 255.0 {
            return Rgba([0; 4]);
        }
        Rgba([p[0] / p[3], p[1] / p[3], p[2] / p[3], p[3]].map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8))
    })
}

/// Nakłada obiekt na jednolite tło.
pub fn flatten(img: &RgbaImage, bg: [u8; 3]) -> RgbImage {
    RgbImage::from_fn(img.width(), img.height(), |x, y| {
        let p = img.get_pixel(x, y).0;
        let a = p[3] as f32 / 255.0;
        Rgb([0, 1, 2].map(|i| (p[i] as f32 * a + bg[i] as f32 * (1.0 - a)).round() as u8))
    })
}

/// Obiekt wyśrodkowany na tle `key`; zajmuje najwyżej `fill` boku, żeby kończyny nie wychodziły z kadru w ruchu.
pub fn start_frame(obj: &RgbaImage, w: u32, h: u32, key: [u8; 3], fill: f32) -> Option<RgbImage> {
    place(obj, w, h, fill).map(|c| flatten(&c, key))
}

/// Obiekt na środku przezroczystego kadru, dłuższy bok zajmuje `fill` kadru.
pub fn place(obj: &RgbaImage, w: u32, h: u32, fill: f32) -> Option<RgbaImage> {
    let (x, y, bw, bh) = bbox(obj)?;
    let k = (w as f32 * fill / bw as f32).min(h as f32 * fill / bh as f32);
    let (nw, nh) = (((bw as f32 * k) as u32).max(1), ((bh as f32 * k) as u32).max(1));
    let small = resize_rgba(&imageops::crop_imm(obj, x, y, bw, bh).to_image(), nw, nh);
    let mut canvas = RgbaImage::new(w, h);
    imageops::replace(&mut canvas, &small, ((w - nw) / 2) as i64, ((h - nh) / 2) as i64);
    Some(canvas)
}

/// Które klatki wideo trafiają do animacji. W pętli ostatnia klatka odcinka to powtórzona pierwsza, więc jej nie bierzemy.
pub fn pick_frames(total: usize, want: usize, looped: bool) -> Vec<usize> {
    let want = want.min(if looped { total.saturating_sub(1) } else { total }).max(1);
    let span = total.saturating_sub(1) as f32;
    let div = if looped { want } else { (want - 1).max(1) } as f32;
    (0..want).map(|i| (i as f32 * span / div).round() as usize).collect()
}

/// Najlepsze miejsce na pętlę: (początek, koniec), gdzie klatka `koniec` wygląda jak `początek`, a pomiędzy jest ruch.
/// Nie wymuszamy na modelu powrotu do pierwszej klatki, bo po niej zmienia się kolorystyka i szew byłby widoczny.
/// Pierwsze klatki pomijamy: model zmienia w nich kolory i rozmywa szczegóły.
pub fn find_loop(frames: &[RgbaImage], min_len: usize) -> Option<(usize, usize)> {
    let small: Vec<Vec<f32>> = frames
        .par_iter()
        .map(|f| resize_rgba(f, 64, 64).pixels().flat_map(|p| { let a = p.0[3] as f32 / 255.0; [p.0[0] as f32 * a, p.0[1] as f32 * a, p.0[2] as f32 * a, p.0[3] as f32] }).collect())
        .collect();
    let d = |a: usize, b: usize| small[a].iter().zip(&small[b]).map(|(x, y)| (x - y).abs()).sum::<f32>() / small[a].len() as f32;
    let n = frames.len();
    let mut best: Option<(f32, usize, usize)> = None;
    for i in (n / 10).max(1)..n {
        let far: Vec<f32> = (i..n).map(|k| d(i, k)).collect();
        for j in i + min_len..n {
            // szew względem ruchu w środku: nieruchomy odcinek nie wygrywa samym podobieństwem
            let inside = far[..j - i].iter().copied().fold(0.0, f32::max);
            // poprzednie klatki też muszą pasować: ta sama poza w ruchu w drugą stronę to nie pętla
            let seam = (far[j - i] + d(i - 1, j - 1)) / 2.0;
            let score = (seam + 0.3) / (inside + 0.3);
            if best.is_none_or(|b| score < b.0) {
                best = Some((score, i, j));
            }
        }
    }
    best.map(|b| (b.1, b.2))
}

/// Wycina tło o znanym kolorze. Kolor jest mierzony z brzegu każdej klatki, bo model wideo lekko go zmienia.
/// Zwraca klatkę i udział pikseli brzegu zgodnych z tłem (mało = tło nie zostało jednolite).
pub fn key_out(img: &RgbImage, key: [u8; 3], object_dist: f32) -> (RgbaImage, f32) {
    let (w, h) = img.dimensions();
    let border: Vec<[u8; 3]> = (0..w).flat_map(|x| [(x, 0), (x, h - 1)]).chain((0..h).flat_map(|y| [(0, y), (w - 1, y)])).map(|(x, y)| img.get_pixel(x, y).0).collect();
    let bg = [0, 1, 2].map(|c| {
        let mut v: Vec<u8> = border.iter().map(|p| p[c]).collect();
        v.sort_unstable();
        v[v.len() / 2]
    });
    // tło, które przestało przypominać zadany kolor, to już nie jest nasze tło
    let clean = if dist(bg, key) > 150.0 { 0.0 } else { border.iter().filter(|p| key_dist(**p, bg) < 60.0).count() as f32 / border.len() as f32 };
    let hi = (object_dist * 0.6).clamp(50.0, 160.0);
    let lo = hi * 0.4;
    let mut out = RgbaImage::from_fn(w, h, |x, y| {
        let p = img.get_pixel(x, y).0;
        let a = ((key_dist(p, bg) - lo) / (hi - lo)).clamp(0.0, 1.0);
        Rgba([p[0], p[1], p[2], (a * 255.0).round() as u8])
    });
    drop_faint_specks(&mut out);
    unspill(&mut out);
    (out, clean)
}

/// Spójne obszary pikseli o alfie co najmniej `min_alpha`, jako listy indeksów (y * szerokość + x).
fn regions(img: &RgbaImage, min_alpha: u8) -> Vec<Vec<usize>> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut todo: Vec<bool> = img.pixels().map(|p| p.0[3] >= min_alpha.max(1)).collect();
    let mut out = Vec::new();
    for start in 0..w * h {
        if !std::mem::take(&mut todo[start]) {
            continue;
        }
        let (mut blob, mut next) = (vec![start], 0);
        while next < blob.len() {
            let i = blob[next];
            next += 1;
            let (x, y) = (i % w, i / w);
            for n in [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)].into_iter().flatten() {
                if std::mem::take(&mut todo[n]) {
                    blob.push(n);
                }
            }
        }
        out.push(blob);
    }
    out
}

/// Wielkości (w pikselach) osobnych części obrazu.
pub fn blobs(img: &RgbaImage, min_alpha: u8) -> Vec<usize> {
    regions(img, min_alpha).iter().map(Vec::len).collect()
}

/// Usuwa plamy, w których żaden piksel nie jest wyraźnie widoczny: to nierówności tła, a nie obiekt.
/// Bez tego smugi migają w animacji i psują wspólne przycięcie klatek.
fn drop_faint_specks(img: &mut RgbaImage) {
    let w = img.width() as usize;
    for blob in regions(img, 1) {
        let at = |i: &usize| ((i % w) as u32, (i / w) as u32);
        if blob.iter().all(|i| img.get_pixel(at(i).0, at(i).1).0[3] < 200) {
            blob.iter().for_each(|i| img.get_pixel_mut(at(i).0, at(i).1).0[3] = 0);
        }
    }
}

/// Model wideo podbija kontrast i nasycenie: klatki dostają średni kolor i kontrast obrazu źródłowego.
/// Poprawka jest jedna dla całej animacji (bez migotania) i liczona z jej początku, zanim pojawią się efekty ruchu.
pub fn match_colors(frames: &mut [RgbaImage], source: &RgbaImage) {
    fn stats<'a>(imgs: impl Iterator<Item = &'a RgbaImage>) -> Option<([f32; 3], [f32; 3])> {
        let (mut n, mut s, mut q) = (0f64, [0f64; 3], [0f64; 3]);
        for p in imgs.flat_map(|i| i.pixels()).filter(|p| p.0[3] > 200) {
            n += 1.0;
            (0..3).for_each(|c| { let v = p.0[c] as f64; s[c] += v; q[c] += v * v; });
        }
        (n > 0.0).then(|| ([0, 1, 2].map(|c| (s[c] / n) as f32), [0, 1, 2].map(|c| (q[c] / n - (s[c] / n).powi(2)).max(0.0).sqrt() as f32)))
    }
    let first = frames.len().div_ceil(3);
    let (Some((m0, d0)), Some((m1, d1))) = (stats(std::iter::once(source)), stats(frames[..first].iter())) else { return };
    let gain = [0, 1, 2].map(|c| if d1[c] > 1.0 { (d0[c] / d1[c]).clamp(0.6, 1.6) } else { 1.0 });
    for p in frames.iter_mut().flat_map(|f| f.pixels_mut()) {
        for c in 0..3 {
            p.0[c] = ((p.0[c] as f32 - m1[c]) * gain[c] + m0[c]).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Piksele brzegowe mają domieszkę koloru tła: dostają kolor najbliższego pewnego piksela z wnętrza obiektu.
fn unspill(img: &mut RgbaImage) {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let near = |x: i32, y: i32| (-1..=1).flat_map(move |dy| (-1..=1).map(move |dx| (x + dx, y + dy))).filter(move |&(x, y)| x >= 0 && y >= 0 && x < w && y < h);
    let src = img.clone();
    // pewny = kryjący i bez przezroczystego sąsiada
    let mut known: Vec<bool> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| near(x, y).all(|(a, b)| src.get_pixel(a as u32, b as u32).0[3] == 255)).collect();
    if !known.iter().any(|k| *k) {
        return;
    }
    for _ in 0..6 {
        let mut fill = Vec::new();
        for y in 0..h {
            for x in 0..w {
                if known[(y * w + x) as usize] || img.get_pixel(x as u32, y as u32).0[3] == 0 {
                    continue;
                }
                let (mut s, mut n) = ([0u32; 3], 0);
                for (a, b) in near(x, y).filter(|&(a, b)| known[(b * w + a) as usize]) {
                    let p = img.get_pixel(a as u32, b as u32).0;
                    (0..3).for_each(|i| s[i] += p[i] as u32);
                    n += 1;
                }
                if n > 0 {
                    fill.push((x, y, s.map(|c| (c / n) as u8)));
                }
            }
        }
        if fill.is_empty() {
            break;
        }
        for (x, y, c) in fill {
            let p = img.get_pixel_mut(x as u32, y as u32);
            *p = Rgba([c[0], c[1], c[2], p.0[3]]);
            known[(y * w + x) as usize] = true;
        }
    }
    for p in img.pixels_mut().filter(|p| p.0[3] == 0) {
        *p = Rgba([0; 4]);
    }
}

/// Jeden wspólny kadr dla wszystkich klatek (postać nie skacze między klatkami), potem skala do `side` px dłuższego boku.
pub fn crop_together(frames: &[RgbaImage], side: Option<u32>) -> Option<Vec<RgbaImage>> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, w, h) in frames.iter().filter_map(bbox) {
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h));
    }
    if x0 > x1 {
        return None;
    }
    let (w, h) = (x1 - x0, y1 - y0);
    let k = side.map_or(1.0, |s| s as f32 / w.max(h) as f32);
    let (nw, nh) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
    Some(frames.par_iter().map(|f| resize_rgba(&imageops::crop_imm(f, x0, y0, w, h).to_image(), nw, nh)).collect())
}

/// Średnia zmiana między kolejnymi klatkami (0..255) liczona na pikselach obiektu; blisko zera = postać stoi.
pub fn motion(frames: &[RgbaImage]) -> f32 {
    let (mut s, mut n) = (0f64, 0u64);
    for f in frames.windows(2) {
        for (a, b) in f[0].pixels().zip(f[1].pixels()).filter(|(a, b)| a.0[3] > 0 || b.0[3] > 0) {
            s += (0..4).map(|i| (a.0[i] as f64 - b.0[i] as f64).abs()).sum::<f64>() / 4.0;
            n += 1;
        }
    }
    if n == 0 { 0.0 } else { (s / n as f64) as f32 }
}

pub fn columns(n: usize) -> u32 {
    (n as f32).sqrt().ceil().max(1.0) as u32
}

/// Klatki o równym rozmiarze ułożone wierszami.
pub fn sheet(frames: &[RgbaImage], cols: u32) -> RgbaImage {
    let (w, h) = frames[0].dimensions();
    let mut out = RgbaImage::new(w * cols, h * (frames.len() as u32).div_ceil(cols));
    for (i, f) in frames.iter().enumerate() {
        imageops::replace(&mut out, f, (i as u32 % cols * w) as i64, (i as u32 / cols * h) as i64);
    }
    out
}

/// Opis arkusza w układzie Aseprite (JSON array): czytają go m.in. Phaser i importery do Godota i Unity.
pub fn sheet_json(n: usize, w: u32, h: u32, cols: u32, fps: f32, looped: bool) -> Value {
    let rows = (n as u32).div_ceil(cols);
    let frames: Vec<Value> = (0..n as u32)
        .map(|i| {
            json!({
                "filename": format!("frame_{i:03}.png"),
                "frame": {"x": i % cols * w, "y": i / cols * h, "w": w, "h": h},
                "rotated": false, "trimmed": false,
                "spriteSourceSize": {"x": 0, "y": 0, "w": w, "h": h},
                "sourceSize": {"w": w, "h": h},
                "duration": (1000.0 / fps).round() as u32,
            })
        })
        .collect();
    json!({
        "frames": frames,
        "meta": {
            "app": "truchan", "image": "sheet.png", "format": "RGBA8888", "size": {"w": w * cols, "h": h * rows}, "scale": "1",
            "frameTags": [{"name": "anim", "from": 0, "to": n.saturating_sub(1), "direction": "forward"}],
            "columns": cols, "fps": fps, "loop": looped,
        }
    })
}

/// Podgląd GIF (alfa tylko 0/1, więc brzegi są ostrzejsze niż w PNG).
pub fn write_gif(path: &std::path::Path, frames: &[RgbaImage], fps: f32) -> Result<(), String> {
    use image::codecs::gif::{GifEncoder, Repeat};
    let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = GifEncoder::new_with_speed(std::io::BufWriter::new(f), 10);
    enc.set_repeat(Repeat::Infinite).map_err(|e| e.to_string())?;
    for f in frames {
        let mut f = f.clone();
        f.pixels_mut().for_each(|p| *p = if p.0[3] >= 128 { Rgba([p.0[0], p.0[1], p.0[2], 255]) } else { Rgba([0; 4]) });
        let delay = image::Delay::from_numer_denom_ms((1000.0 / fps).round() as u32, 1);
        enc.encode_frame(image::Frame::from_parts(f, 0, 0, delay)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ball(side: u32, cx: f32, cy: f32, r: f32, c: [u8; 3]) -> RgbaImage {
        RgbaImage::from_fn(side, side, |x, y| {
            let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
            Rgba([c[0], c[1], c[2], ((r + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u8])
        })
    }

    #[test]
    fn key_color_differs_from_the_object() {
        assert_ne!(pick_key(&ball(64, 32.0, 32.0, 20.0, [40, 220, 40])).0, "green");
        assert_ne!(pick_key(&ball(64, 32.0, 32.0, 20.0, [240, 30, 230])).0, "magenta");
    }

    #[test]
    fn background_is_removed_without_colored_fringe_even_inside_holes() {
        // pierścień: dziura w środku też jest tłem
        let mut ring = ball(128, 64.0, 64.0, 50.0, [200, 160, 40]);
        for (x, y, p) in ring.enumerate_pixels_mut() {
            if ((x as f32 - 64.0).powi(2) + (y as f32 - 64.0).powi(2)).sqrt() < 20.0 {
                p.0[3] = 0;
            }
        }
        let (_, key, d) = pick_key(&ring);
        // tło po modelu wideo jest lekko przesunięte
        let img = flatten(&ring, key.map(|c| if c == 0 { 14 } else { 240 }));
        let (cut, clean) = key_out(&img, key, d);
        assert!(clean > 0.99);
        assert_eq!(cut.get_pixel(2, 2).0, [0; 4]);
        assert_eq!(cut.get_pixel(64, 64).0[3], 0, "dziura przezroczysta");
        assert_eq!(cut.get_pixel(64, 30).0, [200, 160, 40, 255]);
        for p in cut.pixels().filter(|p| p.0[3] > 0) {
            assert!(dist([p.0[0], p.0[1], p.0[2]], [200, 160, 40]) < 12.0, "obwódka w kolorze tła: {:?}", p.0);
        }
    }

    #[test]
    fn changed_background_is_reported() {
        let scene = RgbImage::from_fn(64, 64, |x, y| Rgb([(x * 4) as u8, (y * 4) as u8, 90]));
        assert!(key_out(&scene, [255, 0, 255], 200.0).1 < 0.5);
    }

    #[test]
    fn loop_does_not_repeat_the_first_frame() {
        assert_eq!(pick_frames(33, 8, true), [0, 4, 8, 12, 16, 20, 24, 28]);
        assert_eq!(pick_frames(33, 5, false), [0, 8, 16, 24, 32]);
        assert_eq!(pick_frames(5, 99, true), [0, 1, 2, 3]);
        assert_eq!(pick_frames(1, 4, false), [0]);
    }

    #[test]
    fn loop_is_found_where_the_pose_repeats() {
        // okres 12 klatek, wideo 31 klatek
        let f: Vec<_> = (0..31).map(|i| ball(100, 50.0 + 20.0 * (i as f32 * std::f32::consts::TAU / 12.0).sin(), 50.0, 12.0, [200, 0, 0])).collect();
        let (a, b) = find_loop(&f, 8).unwrap();
        assert_eq!((b - a) % 12, 0, "{a}..{b}");
        assert!(a >= 1);
        assert!(find_loop(&f[..5], 8).is_none());
    }

    #[test]
    fn faint_streaks_are_removed_but_the_object_stays() {
        let mut img = RgbImage::from_pixel(64, 64, Rgb([255, 0, 255]));
        (0..64).for_each(|y| img.put_pixel(60, y, Rgb([255, 75, 255]))); // blada smuga
        (20..40).for_each(|x| (20..40).for_each(|y| img.put_pixel(x, y, Rgb([200, 160, 90]))));
        let (cut, _) = key_out(&img, [255, 0, 255], 200.0);
        assert_eq!(bbox(&cut), Some((20, 20, 20, 20)));
    }

    #[test]
    fn frames_get_the_colors_of_the_source() {
        let img = |a: [u8; 3], b: [u8; 3]| RgbaImage::from_fn(40, 40, |x, _| { let c = if x < 20 { a } else { b }; Rgba([c[0], c[1], c[2], 255]) });
        let source = img([100, 60, 40], [140, 100, 60]);
        let mut frames = vec![img([90, 45, 40], [150, 105, 60]); 3];
        match_colors(&mut frames, &source);
        for (x, want) in [(5, [100, 60, 40]), (30, [140, 100, 60])] {
            let got = frames[2].get_pixel(x, 5).0;
            assert!((0..3).all(|c| (got[c] as i32 - want[c]).abs() <= 1), "{got:?} {want:?}");
        }
    }

    #[test]
    fn shadow_counts_as_background_but_dark_outline_does_not() {
        let mut img = RgbImage::from_pixel(64, 64, Rgb([205, 5, 205]));
        for x in 10..50 {
            (50..56).for_each(|y| img.put_pixel(x, y, Rgb([125, 2, 120]))); // cień pod postacią
            (20..40).for_each(|y| img.put_pixel(x, y, Rgb([22, 16, 14]))); // ciemny kontur
        }
        let (cut, _) = key_out(&img, [255, 0, 255], 200.0);
        assert_eq!(cut.get_pixel(30, 53).0[3], 0);
        assert_eq!(cut.get_pixel(30, 30).0[3], 255);
    }

    #[test]
    fn frames_share_one_crop_so_the_object_keeps_its_place() {
        let f = [ball(100, 40.0, 50.0, 10.0, [9, 9, 9]), ball(100, 60.0, 50.0, 10.0, [9, 9, 9])];
        let c = crop_together(&f, None).unwrap();
        assert_eq!(c[0].dimensions(), c[1].dimensions());
        let (a, b) = (bbox(&c[0]).unwrap(), bbox(&c[1]).unwrap());
        assert_eq!((a.0, b.0 - a.0), (0, 20), "przesunięcie 20 px zostaje");
        assert!(motion(&c) > 10.0 && motion(&[c[0].clone(), c[0].clone()]) == 0.0);
        assert_eq!(crop_together(&f, Some(64)).unwrap()[0].width(), 64);
        assert!(crop_together(&[RgbaImage::new(4, 4)], None).is_none());
    }

    #[test]
    fn start_frame_leaves_margin() {
        let s = start_frame(&ball(100, 20.0, 20.0, 15.0, [200, 0, 0]), 320, 320, [0, 255, 0], 0.7).unwrap();
        assert_eq!(s.dimensions(), (320, 320));
        assert_eq!(s.get_pixel(40, 160).0, [0, 255, 0]);
        assert_eq!(s.get_pixel(160, 160).0, [200, 0, 0]);
    }

    #[test]
    fn sheet_and_json_agree() {
        let f: Vec<_> = (0..8).map(|i| RgbaImage::from_pixel(10, 20, Rgba([i * 20, 0, 0, 255]))).collect();
        let cols = columns(8);
        let s = sheet(&f, cols);
        let j = sheet_json(8, 10, 20, cols, 10.0, true);
        assert_eq!((s.width(), s.height()), (30, 60));
        for (i, fr) in j["frames"].as_array().unwrap().iter().enumerate() {
            let g = |k: &str| fr["frame"][k].as_u64().unwrap() as u32;
            assert_eq!(s.get_pixel(g("x"), g("y")).0[0], i as u8 * 20);
        }
        assert_eq!(j["frames"][0]["duration"], 100);
    }

    #[test]
    fn gif_has_all_frames() {
        use image::AnimationDecoder;
        let p = std::env::temp_dir().join(format!("truchan-gif-{}.gif", std::process::id()));
        write_gif(&p, &[ball(32, 10.0, 16.0, 8.0, [200, 0, 0]), ball(32, 20.0, 16.0, 8.0, [200, 0, 0])], 8.0).unwrap();
        let d = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(std::fs::File::open(&p).unwrap())).unwrap();
        assert_eq!(d.into_frames().count(), 2);
        let _ = std::fs::remove_file(p);
    }
}
