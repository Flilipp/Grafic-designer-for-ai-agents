//! Post-processing pod silniki gier: mapy PBR, bezszwowe kafelkowanie, kanał alfa. Wielowątkowo (rayon), bez GPU.
use image::{GrayImage, Luma, Rgb, RgbImage, Rgba, RgbaImage};
use rayon::prelude::*;

/// Height: luminancja z lekkim rozmyciem, rozciągnięta do pełnego zakresu.
pub fn height_map(img: &RgbImage) -> GrayImage {
    let g = image::imageops::blur(&image::imageops::grayscale(img), 1.0);
    stretch(&g)
}

fn stretch(g: &GrayImage) -> GrayImage {
    let (lo, hi) = g.pixels().fold((255u8, 0u8), |(l, h), p| (l.min(p.0[0]), h.max(p.0[0])));
    let span = (hi.saturating_sub(lo)).max(1) as f32;
    GrayImage::from_fn(g.width(), g.height(), |x, y| Luma([((g.get_pixel(x, y).0[0].saturating_sub(lo)) as f32 / span * 255.0) as u8]))
}

/// Normal (OpenGL, Y+) ze Sobela na mapie wysokości; krawędzie zawijane, więc kafelkuje się bez szwu.
pub fn normal_map(height: &GrayImage, strength: f32) -> RgbImage {
    let (w, h) = (height.width() as i64, height.height() as i64);
    let hv = |x: i64, y: i64| height.get_pixel(x.rem_euclid(w) as u32, y.rem_euclid(h) as u32).0[0] as f32 / 255.0;
    let rows: Vec<Vec<u8>> = (0..h)
        .into_par_iter()
        .map(|y| {
            let mut row = Vec::with_capacity(w as usize * 3);
            for x in 0..w {
                let gx = (hv(x + 1, y - 1) + 2.0 * hv(x + 1, y) + hv(x + 1, y + 1)) - (hv(x - 1, y - 1) + 2.0 * hv(x - 1, y) + hv(x - 1, y + 1));
                let gy = (hv(x - 1, y + 1) + 2.0 * hv(x, y + 1) + hv(x + 1, y + 1)) - (hv(x - 1, y - 1) + 2.0 * hv(x, y - 1) + hv(x + 1, y - 1));
                let (nx, ny, nz) = (-gx * strength, gy * strength, 1.0f32);
                let l = (nx * nx + ny * ny + nz * nz).sqrt();
                row.extend([nx / l, ny / l, nz / l].map(|c| ((c * 0.5 + 0.5) * 255.0).round() as u8));
            }
            row
        })
        .collect();
    RgbImage::from_raw(w as u32, h as u32, rows.concat()).unwrap()
}

/// Roughness (heurystyka): jasne = gładkie. Zakres 0.35..1.0, żeby materiał nie był nigdy idealnym lustrem.
pub fn roughness_map(img: &RgbImage) -> GrayImage {
    let s = stretch(&image::imageops::grayscale(img));
    GrayImage::from_fn(s.width(), s.height(), |x, y| {
        let l = s.get_pixel(x, y).0[0] as f32 / 255.0;
        Luma([((0.35 + 0.65 * (1.0 - l)) * 255.0) as u8])
    })
}

/// Bezszwowe kafelkowanie: dwa przebiegi (X, potem Y). W każdym oryginał przechodzi gładko w wersję
/// przesuniętą o pół obrazu, której krawędzie są ciągłe po zawinięciu.
pub fn seamless(img: &RgbImage) -> RgbImage {
    fn pass(img: &RgbImage, horizontal: bool) -> RgbImage {
        let (w, h) = img.dimensions();
        let n = if horizontal { w } else { h } as f32;
        RgbImage::from_fn(w, h, |x, y| {
            let p = if horizontal { x } else { y } as f32;
            // mieszanie tylko w pasie 25% od każdej krawędzi (reszta to czysty oryginał: mniej "duchów")
            let t = (p.min(n - 1.0 - p) / (0.25 * n)).min(1.0);
            let m = t * t * (3.0 - 2.0 * t); // smoothstep
            let (sx, sy) = if horizontal { ((x + w / 2) % w, y) } else { (x, (y + h / 2) % h) };
            let (a, b) = (img.get_pixel(x, y), img.get_pixel(sx, sy));
            Rgb([0, 1, 2].map(|i| (a.0[i] as f32 * m + b.0[i] as f32 * (1.0 - m)).round() as u8))
        })
    }
    pass(&pass(img, true), false)
}

/// Średnia różnica między skrajnymi kolumnami i wierszami (miara szwu; im mniej, tym lepiej).
pub fn seam_error(img: &RgbImage) -> f32 {
    let (w, h) = img.dimensions();
    let d = |a: &Rgb<u8>, b: &Rgb<u8>| (0..3).map(|i| (a.0[i] as f32 - b.0[i] as f32).abs()).sum::<f32>() / 3.0;
    let cols: f32 = (0..h).map(|y| d(img.get_pixel(0, y), img.get_pixel(w - 1, y))).sum::<f32>() / h as f32;
    let rows: f32 = (0..w).map(|x| d(img.get_pixel(x, 0), img.get_pixel(x, h - 1))).sum::<f32>() / w as f32;
    (cols + rows) / 2.0
}

// shortcut: wycinanie tła metodą color-key + flood fill od krawędzi. Działa dla jednolitego/prawie jednolitego tła
// (prompt: "on plain white background"), nie dla złożonych scen. Upgrade: segmentacja u2net przez `ort`.
/// `strip_shadows`: neutralne (szare), jasne piksele połączone z tłem też liczą się jako tło (cienie pod obiektem).
pub fn remove_background(img: &RgbImage, tolerance: f32, strip_shadows: bool) -> RgbaImage {
    let (w, h) = img.dimensions();
    let (wi, hi) = (w as usize, h as usize);
    let mut border: Vec<[u8; 3]> = Vec::new();
    for x in 0..w {
        border.push(img.get_pixel(x, 0).0);
        border.push(img.get_pixel(x, h - 1).0);
    }
    for y in 0..h {
        border.push(img.get_pixel(0, y).0);
        border.push(img.get_pixel(w - 1, y).0);
    }
    let bg: [f32; 3] = [0, 1, 2].map(|c| {
        let mut v: Vec<u8> = border.iter().map(|p| p[c]).collect();
        v.sort_unstable();
        v[v.len() / 2] as f32
    });
    let dist = |x: usize, y: usize| {
        let p = img.get_pixel(x as u32, y as u32).0;
        ((0..3).map(|i| (p[i] as f32 - bg[i]).powi(2)).sum::<f32>()).sqrt()
    };
    let mut is_bg = vec![false; wi * hi];
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let seed = |x: usize, y: usize, is_bg: &mut Vec<bool>, stack: &mut Vec<(usize, usize)>| {
        let p = img.get_pixel(x as u32, y as u32).0;
        let shadow = strip_shadows && p.iter().max().unwrap() - p.iter().min().unwrap() < 16 && *p.iter().min().unwrap() > 150;
        if !is_bg[y * wi + x] && (dist(x, y) <= tolerance || shadow) {
            is_bg[y * wi + x] = true;
            stack.push((x, y));
        }
    };
    for x in 0..wi {
        seed(x, 0, &mut is_bg, &mut stack);
        seed(x, hi - 1, &mut is_bg, &mut stack);
    }
    for y in 0..hi {
        seed(0, y, &mut is_bg, &mut stack);
        seed(wi - 1, y, &mut is_bg, &mut stack);
    }
    while let Some((x, y)) = stack.pop() {
        for (dx, dy) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
            let (nx, ny) = (x as i64 + dx, y as i64 + dy);
            if nx >= 0 && ny >= 0 && (nx as usize) < wi && (ny as usize) < hi {
                seed(nx as usize, ny as usize, &mut is_bg, &mut stack);
            }
        }
    }
    // Tło zamknięte wewnątrz obiektu (np. między rękami a uniesioną bronią). Tylko duże i niemal idealnie w kolorze tła:
    // białka oczu i odblaski mają ten sam kolor, ale zajmują najwyżej ok. 0,2% obrazu.
    let mut seen = is_bg.clone();
    for start in 0..wi * hi {
        if seen[start] || dist(start % wi, start / wi) > tolerance {
            continue;
        }
        seen[start] = true;
        let (mut blob, mut next) = (vec![start], 0);
        while next < blob.len() {
            let (x, y) = (blob[next] % wi, blob[next] / wi);
            next += 1;
            for (dx, dy) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
                let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                if nx >= 0 && ny >= 0 && (nx as usize) < wi && (ny as usize) < hi {
                    let j = ny as usize * wi + nx as usize;
                    if !seen[j] && dist(nx as usize, ny as usize) <= tolerance {
                        seen[j] = true;
                        blob.push(j);
                    }
                }
            }
        }
        let exact = blob.iter().filter(|i| dist(*i % wi, *i / wi) < 8.0).count();
        if blob.len() * 250 > wi * hi && exact * 10 >= blob.len() * 8 {
            blob.iter().for_each(|i| is_bg[*i] = true);
        }
    }
    RgbaImage::from_fn(w, h, |x, y| {
        let (xi, yi) = (x as usize, y as usize);
        let p = img.get_pixel(x, y).0;
        if is_bg[yi * wi + xi] {
            return Rgba([p[0], p[1], p[2], 0]);
        }
        // Miękka krawędź: piksel sąsiadujący z tłem dostaje alfę proporcjonalną do odległości od koloru tła.
        let near_bg = [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)].iter().any(|(dx, dy)| {
            let (nx, ny) = (xi as i64 + dx, yi as i64 + dy);
            nx >= 0 && ny >= 0 && (nx as usize) < wi && (ny as usize) < hi && is_bg[ny as usize * wi + nx as usize]
        });
        let a = if near_bg { ((dist(xi, yi) / (tolerance * 2.0)).clamp(0.0, 1.0) * 255.0) as u8 } else { 255 };
        Rgba([p[0], p[1], p[2], a])
    })
}

/// Łączy kolory `rgb` z kanałem alfa z `alpha_src` (skalowanym do rozmiaru `rgb`). Do upscalu zasobów z przezroczystym tłem:
/// ESRGAN powiększa tylko RGB, alfa jest skalowana osobno.
pub fn apply_alpha_resized(rgb: &RgbImage, alpha_src: &RgbaImage) -> RgbaImage {
    let a = GrayImage::from_fn(alpha_src.width(), alpha_src.height(), |x, y| Luma([alpha_src.get_pixel(x, y).0[3]]));
    let a = if a.dimensions() == rgb.dimensions() { a } else { image::imageops::resize(&a, rgb.width(), rgb.height(), image::imageops::FilterType::Lanczos3) };
    RgbaImage::from_fn(rgb.width(), rgb.height(), |x, y| {
        let p = rgb.get_pixel(x, y).0;
        Rgba([p[0], p[1], p[2], a.get_pixel(x, y).0[0]])
    })
}

/// Czyści maskę obiektu: otwarcie morfologiczne (usuwa cienkie wypustki i drobinki cienia mniejsze niż ~2r px),
/// potem zostaje tylko największy spójny kawałek. Alfa pikseli, które zostają, nie jest zmieniana.
pub fn clean_alpha(img: &mut RgbaImage, r: u32) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut m: Vec<bool> = img.pixels().map(|p| p.0[3] > 8).collect();
    let step = |m: &Vec<bool>, want: bool| -> Vec<bool> {
        // want=true: dylatacja (jakikolwiek sąsiad), want=false: erozja (wszyscy sąsiedzi)
        let mut out = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut any = false;
                let mut all = true;
                for dy in -1i64..=1 {
                    for dx in -1i64..=1 {
                        let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                        let v = nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h && m[ny as usize * w + nx as usize];
                        any |= v;
                        all &= v;
                    }
                }
                out[y * w + x] = if want { any } else { all };
            }
        }
        out
    };
    for _ in 0..r {
        m = step(&m, false);
    }
    for _ in 0..r {
        m = step(&m, true);
    }
    // największy spójny kawałek (4-sąsiedztwo)
    let mut label = vec![0u32; w * h];
    let (mut best, mut best_n, mut next) = (0u32, 0usize, 1u32);
    for start in 0..w * h {
        if !m[start] || label[start] != 0 {
            continue;
        }
        let (mut stack, mut n) = (vec![start], 0usize);
        label[start] = next;
        while let Some(i) = stack.pop() {
            n += 1;
            let (x, y) = (i % w, i / w);
            for (dx, dy) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
                let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let j = ny as usize * w + nx as usize;
                    if m[j] && label[j] == 0 {
                        label[j] = next;
                        stack.push(j);
                    }
                }
            }
        }
        if n > best_n {
            (best, best_n) = (next, n);
        }
        next += 1;
    }
    for (i, p) in img.pixels_mut().enumerate() {
        if label[i] != best {
            p.0[3] = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noisy_gradient(n: u32) -> RgbImage {
        RgbImage::from_fn(n, n, |x, y| {
            let v = (x * 255 / (n - 1)) as u8; // lewa krawędź 0, prawa 255: maksymalny szew
            Rgb([v, ((y * 7 + x * 3) % 64) as u8, 128])
        })
    }

    #[test]
    fn seamless_removes_seam() {
        let img = noisy_gradient(128);
        let before = seam_error(&img);
        let after = seam_error(&seamless(&img));
        assert!(before > 30.0, "obraz testowy powinien mieć wyraźny szew: {before}");
        assert!(after < 12.0, "po kafelkowaniu szew powinien zniknąć: {after}");
    }

    #[test]
    fn pbr_maps_have_expected_shape() {
        let img = noisy_gradient(64);
        let h = height_map(&img);
        assert_eq!(h.dimensions(), (64, 64));
        let n = normal_map(&h, 2.0);
        assert_eq!(n.dimensions(), (64, 64));
        // płaska wysokość -> normalna (128,128,255)
        let flat = GrayImage::from_pixel(8, 8, Luma([100]));
        assert_eq!(normal_map(&flat, 2.0).get_pixel(4, 4).0, [128, 128, 255]);
        let r = roughness_map(&img);
        assert!(r.pixels().all(|p| p.0[0] >= 89)); // >= 0.35*255
    }

    #[test]
    fn alpha_cuts_background_but_keeps_enclosed_whites() {
        let mut img = RgbImage::from_pixel(64, 64, Rgb([255, 255, 255]));
        for y in 16..48 {
            for x in 16..48 {
                img.put_pixel(x, y, Rgb([200, 30, 30]));
            }
        }
        img.put_pixel(32, 32, Rgb([255, 255, 255])); // biały "błysk" wewnątrz obiektu
        let out = remove_background(&img, 30.0, false);
        assert_eq!(out.get_pixel(0, 0).0[3], 0);
        assert_eq!(out.get_pixel(20, 20).0[3], 255);
        assert_eq!(out.get_pixel(32, 32).0[3], 255, "biel otoczona obiektem nie jest tłem");
    }

    #[test]
    fn alpha_survives_resizing() {
        // maska 16x16 z obiektem 6x6 pośrodku, powiększana 4x (jak po upscalu ESRGAN)
        let mut small = RgbaImage::from_pixel(16, 16, Rgba([10, 20, 30, 0]));
        for y in 5..11 {
            for x in 5..11 {
                small.put_pixel(x, y, Rgba([10, 20, 30, 255]));
            }
        }
        let big_rgb = RgbImage::from_pixel(64, 64, Rgb([200, 100, 50]));
        let out = apply_alpha_resized(&big_rgb, &small);
        assert_eq!(out.dimensions(), (64, 64));
        assert_eq!(out.get_pixel(0, 0).0, [200, 100, 50, 0], "daleki róg przezroczysty, kolory ze zwiększonego RGB");
        assert_eq!(out.get_pixel(32, 32).0[3], 255, "środek kryjący");
        let stray = out.pixels().filter(|p| p.0[3] > 0 && p.0[3] < 255).count();
        assert!(stray < 64 * 64 / 3, "półprzezroczyste tylko przy brzegu ({stray} px)");
    }

    #[test]
    fn clean_alpha_drops_slivers_and_specks() {
        let mut img = RgbaImage::from_pixel(80, 80, Rgba([0, 0, 0, 0]));
        for y in 20..60 {
            for x in 20..60 {
                img.put_pixel(x, y, Rgba([200, 30, 30, 255])); // obiekt
            }
        }
        for x in 60..78 {
            img.put_pixel(x, 40, Rgba([200, 30, 30, 255])); // cienka drzazga przy obiekcie
        }
        for y in 2..6 {
            for x in 2..6 {
                img.put_pixel(x, y, Rgba([200, 30, 30, 255])); // oderwana plamka
            }
        }
        clean_alpha(&mut img, 2);
        assert_eq!(img.get_pixel(40, 40).0[3], 255, "obiekt zostaje");
        assert_eq!(img.get_pixel(70, 40).0[3], 0, "drzazga znika");
        assert_eq!(img.get_pixel(3, 3).0[3], 0, "plamka znika");
    }

    #[test]
    fn large_enclosed_background_is_removed_but_small_white_details_stay() {
        // rama 60x60 z tłem w środku i małą białą plamką ("okiem") na brzegu ramy
        let img = RgbImage::from_fn(100, 100, |x, y| {
            let frame = (20..80).contains(&x) && (20..80).contains(&y) && !((35..65).contains(&x) && (35..65).contains(&y));
            let eye = (25..29).contains(&x) && (25..29).contains(&y);
            if frame && !eye { Rgb([90, 60, 40]) } else { Rgb([254, 254, 254]) }
        });
        let cut = remove_background(&img, 40.0, true);
        assert_eq!([(50, 50), (27, 27), (22, 50), (5, 5)].map(|(x, y)| cut.get_pixel(x, y).0[3]), [0, 255, 255, 0]);
    }
}
