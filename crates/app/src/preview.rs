//! Podgląd modeli 3D bez GPU: wczytanie GLB (pozycje, UV albo kolory wierzchołków, tekstura bazowa) i rasteryzator
//! programowy z buforem głębi, cieniowaniem gładkim i antyaliasingiem (supersampling). Używany przez GUI (obracanie myszą)
//! i przez MCP (arkusz z czterema widokami dla agenta).
use image::RgbaImage;
use rayon::prelude::*;
use serde_json::Value;
use std::collections::HashMap;

pub struct Mesh {
    pos: Vec<[f32; 3]>,
    nrm: Vec<[f32; 3]>,
    /// plik nie ma normalnych: silniki liczą je płasko, więc podgląd robi to samo (nie ukrywa wyglądu faset)
    flat: bool,
    uv: Vec<[f32; 2]>,
    col: Vec<[u8; 4]>,
    idx: Vec<u32>,
    tex: Option<RgbaImage>,
    center: [f32; 3],
    radius: f32,
}

impl Mesh {
    pub fn triangles(&self) -> usize {
        self.idx.len() / 3
    }
    /// true, gdy plik ma gładkie normalne (inaczej podgląd pokazuje cieniowanie płaskie jak Blender)
    pub fn has_normals(&self) -> bool {
        !self.flat
    }
    pub fn texture_size(&self) -> Option<(u32, u32)> {
        self.tex.as_ref().map(|t| t.dimensions())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct View {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    /// szary model bez tekstury i kolorów: pokazuje samą geometrię (jak tryb solid w Blenderze)
    pub clay: bool,
}

impl Default for View {
    fn default() -> Self {
        View { yaw: 0.6, pitch: 0.3, zoom: 1.0, clay: false }
    }
}

// ---------- wczytywanie GLB ----------

fn u32_at(b: &[u8], o: usize) -> Result<u32, String> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).ok_or_else(|| "uciety plik GLB".to_string())
}

/// Czyta accessor glTF jako płaską listę f32 (liczby całkowite z flagą `normalized` są przeskalowane do 0..1).
fn accessor(doc: &Value, bin: &[u8], i: usize) -> Result<(Vec<f32>, usize), String> {
    let acc = &doc["accessors"][i];
    let count = acc["count"].as_u64().ok_or("accessor bez count")? as usize;
    let ctype = acc["componentType"].as_u64().ok_or("accessor bez componentType")?;
    let ncomp = match acc["type"].as_str().ok_or("accessor bez type")? {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" => 4,
        t => return Err(format!("nieobsługiwany typ accessora {t}")),
    };
    let norm = acc["normalized"].as_bool().unwrap_or(false);
    let csize = match ctype {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        c => return Err(format!("nieobsługiwany componentType {c}")),
    };
    let bv = &doc["bufferViews"][acc["bufferView"].as_u64().ok_or("accessor bez bufferView")? as usize];
    let off = bv["byteOffset"].as_u64().unwrap_or(0) as usize + acc["byteOffset"].as_u64().unwrap_or(0) as usize;
    let stride = bv["byteStride"].as_u64().map(|s| s as usize).unwrap_or(csize * ncomp);
    let mut out = Vec::with_capacity(count * ncomp);
    for k in 0..count {
        for c in 0..ncomp {
            let p = off + k * stride + c * csize;
            let s = bin.get(p..p + csize).ok_or("accessor wychodzi poza bufor")?;
            let v = match ctype {
                5126 => f32::from_le_bytes(s.try_into().unwrap()),
                5125 => u32::from_le_bytes(s.try_into().unwrap()) as f32,
                5123 => {
                    let x = u16::from_le_bytes(s.try_into().unwrap()) as f32;
                    if norm { x / 65535.0 } else { x }
                }
                5121 => {
                    let x = s[0] as f32;
                    if norm { x / 255.0 } else { x }
                }
                5122 => i16::from_le_bytes(s.try_into().unwrap()) as f32,
                _ => s[0] as i8 as f32,
            };
            out.push(v);
        }
    }
    Ok((out, ncomp))
}

pub fn load_glb(path: &str) -> Result<Mesh, String> {
    let b = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if b.len() < 20 || &b[0..4] != b"glTF" {
        return Err("to nie jest plik GLB".into());
    }
    let (mut json, mut bin, mut o) = (None, None, 12usize);
    while o + 8 <= b.len() {
        let len = u32_at(&b, o)? as usize;
        let typ = u32_at(&b, o + 4)?;
        let data = b.get(o + 8..o + 8 + len).ok_or("uciety fragment GLB")?;
        match typ {
            0x4E4F_534A => json = Some(data),
            0x004E_4942 => bin = Some(data),
            _ => {}
        }
        o += 8 + len;
    }
    let doc: Value = serde_json::from_slice(json.ok_or("GLB bez JSON")?).map_err(|e| e.to_string())?;
    let bin = bin.ok_or("GLB bez danych binarnych")?;
    let prim = &doc["meshes"][0]["primitives"][0];
    let attr = |n: &str| prim["attributes"][n].as_u64().map(|v| v as usize);

    let (p, _) = accessor(&doc, bin, attr("POSITION").ok_or("brak POSITION")?)?;
    let pos: Vec<[f32; 3]> = p.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let idx: Vec<u32> = match prim["indices"].as_u64() {
        Some(i) => accessor(&doc, bin, i as usize)?.0.into_iter().map(|f| f as u32).collect(),
        None => (0..pos.len() as u32).collect(),
    };
    if idx.iter().any(|&i| i as usize >= pos.len()) {
        return Err("indeks wierzchołka poza zakresem".into());
    }
    let uv: Vec<[f32; 2]> = match attr("TEXCOORD_0") {
        Some(a) => accessor(&doc, bin, a)?.0.chunks_exact(2).map(|c| [c[0], c[1]]).collect(),
        None => vec![],
    };
    let col: Vec<[u8; 4]> = match attr("COLOR_0") {
        Some(a) => {
            let (v, n) = accessor(&doc, bin, a)?;
            v.chunks_exact(n).map(|c| [(c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8, 255]).collect()
        }
        None => vec![],
    };
    let tex = doc["materials"][prim["material"].as_u64().unwrap_or(0) as usize]["pbrMetallicRoughness"]["baseColorTexture"]["index"]
        .as_u64()
        .and_then(|t| doc["textures"][t as usize]["source"].as_u64())
        .and_then(|s| doc["images"][s as usize]["bufferView"].as_u64())
        .and_then(|bv| {
            let v = &doc["bufferViews"][bv as usize];
            let (off, len) = (v["byteOffset"].as_u64().unwrap_or(0) as usize, v["byteLength"].as_u64()? as usize);
            image::load_from_memory(bin.get(off..off + len)?).ok().map(|i| i.to_rgba8())
        });

    // bryła ograniczająca do normalizacji widoku
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in &pos {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let center = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0];
    let radius = pos.iter().map(|p| ((p[0] - center[0]).powi(2) + (p[1] - center[1]).powi(2) + (p[2] - center[2]).powi(2)).sqrt()).fold(0.0f32, f32::max).max(1e-6);
    let (nrm, flat) = match attr("NORMAL") {
        Some(a) => {
            let (v, _) = accessor(&doc, bin, a)?;
            let n: Vec<[f32; 3]> = v.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            if n.len() == pos.len() { (n, false) } else { (smooth_normals(&pos, &idx), true) }
        }
        None => (smooth_normals(&pos, &idx), true),
    };
    Ok(Mesh { pos, nrm, flat, uv, col, idx, tex, center, radius })
}

/// Normalne wierzchołków uśrednione po pozycji: wierzchołki zdublowane na szwach UV dostają tę samą normalną,
/// więc cieniowanie nie ma widocznych pęknięć wzdłuż szwów.
fn smooth_normals(pos: &[[f32; 3]], idx: &[u32]) -> Vec<[f32; 3]> {
    let key = |p: &[f32; 3]| ((p[0] * 1e4).round() as i64, (p[1] * 1e4).round() as i64, (p[2] * 1e4).round() as i64);
    let mut acc: HashMap<(i64, i64, i64), [f32; 3]> = HashMap::new();
    for t in idx.chunks_exact(3) {
        let (a, b, c) = (pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]);
        let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]; // długość = 2 * pole: ważone polem
        for i in t {
            let e = acc.entry(key(&pos[*i as usize])).or_insert([0.0; 3]);
            for k in 0..3 {
                e[k] += n[k];
            }
        }
    }
    pos.iter()
        .map(|p| {
            let n = acc.get(&key(p)).copied().unwrap_or([0.0, 1.0, 0.0]);
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if l > 1e-12 { [n[0] / l, n[1] / l, n[2] / l] } else { [0.0, 1.0, 0.0] }
        })
        .collect()
}

// ---------- renderer ----------

#[derive(Clone, Copy)]
struct Px {
    z: f32,
    c: [u8; 3],
}

fn sample(tex: &RgbaImage, u: f32, v: f32) -> [f32; 3] {
    let (w, h) = (tex.width() as f32, tex.height() as f32);
    let (x, y) = ((u.clamp(0.0, 1.0) * (w - 1.0)).max(0.0), (v.clamp(0.0, 1.0) * (h - 1.0)).max(0.0));
    let (x0, y0) = (x.floor() as u32, y.floor() as u32);
    let (x1, y1) = ((x0 + 1).min(tex.width() - 1), (y0 + 1).min(tex.height() - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let mut out = [0.0; 3];
    for k in 0..3 {
        let top = tex.get_pixel(x0, y0).0[k] as f32 * (1.0 - fx) + tex.get_pixel(x1, y0).0[k] as f32 * fx;
        let bot = tex.get_pixel(x0, y1).0[k] as f32 * (1.0 - fx) + tex.get_pixel(x1, y1).0[k] as f32 * fx;
        out[k] = top * (1.0 - fy) + bot * fy;
    }
    out
}

/// Rysuje model w rozmiarze `size` x `size`. `ssaa` = 1 (szybko, do przeciągania myszą) albo 2 (gładkie krawędzie).
pub fn render(mesh: &Mesh, view: &View, size: u32, ssaa: u32, bg: [u8; 3]) -> RgbaImage {
    let s = (size * ssaa.max(1)) as usize;
    let (cy, sy) = (view.yaw.cos(), view.yaw.sin());
    let (cp, sp) = (view.pitch.cos(), view.pitch.sin());
    let scale = 0.46 * s as f32 * view.zoom;
    let rot = |v: [f32; 3]| -> [f32; 3] {
        let (x1, z1) = (v[0] * cy + v[2] * sy, -v[0] * sy + v[2] * cy);
        [x1, v[1] * cp - z1 * sp, v[1] * sp + z1 * cp]
    };
    // rzutowanie ortograficzne: ekran x, ekran y, głębia (większe z = bliżej kamery)
    let scr: Vec<[f32; 3]> = mesh
        .pos
        .iter()
        .map(|p| {
            let r = rot([(p[0] - mesh.center[0]) / mesh.radius, (p[1] - mesh.center[1]) / mesh.radius, (p[2] - mesh.center[2]) / mesh.radius]);
            [s as f32 / 2.0 + r[0] * scale, s as f32 / 2.0 - r[1] * scale, r[2]]
        })
        .collect();
    let nr: Vec<[f32; 3]> = mesh.nrm.iter().map(|n| rot(*n)).collect();
    // pozycje obrócone, w jednostkach modelu (bez skali ekranu): z nich liczymy normalne ścian dla cieniowania płaskiego
    let rp: Vec<[f32; 3]> = if mesh.flat {
        mesh.pos.iter().map(|p| rot([(p[0] - mesh.center[0]) / mesh.radius, (p[1] - mesh.center[1]) / mesh.radius, (p[2] - mesh.center[2]) / mesh.radius])).collect()
    } else {
        Vec::new()
    };
    let light = {
        let l = [0.35f32, 0.45, 0.82];
        let m = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
        [l[0] / m, l[1] / m, l[2] / m]
    };

    let mut buf = vec![Px { z: f32::NEG_INFINITY, c: bg }; s * s];
    let band = (s / 32).max(8);
    buf.par_chunks_mut(s * band).enumerate().for_each(|(bi, chunk)| {
        let (y_lo, y_hi) = (bi * band, bi * band + chunk.len() / s);
        for t in mesh.idx.chunks_exact(3) {
            let (ia, ib, ic) = (t[0] as usize, t[1] as usize, t[2] as usize);
            let (a, b, c) = (scr[ia], scr[ib], scr[ic]);
            let (min_y, max_y) = (a[1].min(b[1]).min(c[1]), a[1].max(b[1]).max(c[1]));
            if max_y < y_lo as f32 || min_y >= y_hi as f32 {
                continue;
            }
            let (min_x, max_x) = (a[0].min(b[0]).min(c[0]), a[0].max(b[0]).max(c[0]));
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if area.abs() < 1e-9 {
                continue;
            }
            let x0 = (min_x.floor().max(0.0)) as usize;
            let x1 = (max_x.ceil().min(s as f32 - 1.0)) as usize;
            let y0 = (min_y.floor().max(y_lo as f32)) as usize;
            let y1 = (max_y.ceil().min(y_hi as f32 - 1.0)) as usize;
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let w0 = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) / area;
                    let w1 = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) / area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                        continue;
                    }
                    let z = w0 * a[2] + w1 * b[2] + w2 * c[2];
                    let slot = &mut chunk[(y - y_lo) * s + x];
                    if z <= slot.z {
                        continue;
                    }
                    // kolor bazowy: tekstura, kolor wierzchołka albo szary
                    let base = match (&mesh.tex, mesh.uv.len() == mesh.pos.len()) {
                        _ if view.clay => [205.0; 3],
                        (Some(tex), true) => {
                            let (u, v) = (w0 * mesh.uv[ia][0] + w1 * mesh.uv[ib][0] + w2 * mesh.uv[ic][0], w0 * mesh.uv[ia][1] + w1 * mesh.uv[ib][1] + w2 * mesh.uv[ic][1]);
                            sample(tex, u, v)
                        }
                        _ if mesh.col.len() == mesh.pos.len() => {
                            let mut o = [0.0; 3];
                            for k in 0..3 {
                                o[k] = w0 * mesh.col[ia][k] as f32 + w1 * mesh.col[ib][k] as f32 + w2 * mesh.col[ic][k] as f32;
                            }
                            o
                        }
                        _ => [200.0; 3],
                    };
                    // cieniowanie gładkie, dwustronne (odwrócone ściany po stronie kamery też są oświetlone poprawnie)
                    let mut n = if mesh.flat {
                        // normalna ściany z obróconych pozycji (tak jak liczy ją Blender bez atrybutu NORMAL)
                        let (pa, pb, pc) = (rp[ia], rp[ib], rp[ic]);
                        let (u, v) = ([pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]], [pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]]);
                        [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
                    } else {
                        [
                            w0 * nr[ia][0] + w1 * nr[ib][0] + w2 * nr[ic][0],
                            w0 * nr[ia][1] + w1 * nr[ib][1] + w2 * nr[ic][1],
                            w0 * nr[ia][2] + w1 * nr[ib][2] + w2 * nr[ic][2],
                        ]
                    };
                    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
                    if n[2] < 0.0 {
                        n = [-n[0], -n[1], -n[2]];
                    }
                    let d = ((n[0] * light[0] + n[1] * light[1] + n[2] * light[2]) / l).max(0.0);
                    let shade = 0.30 + 0.78 * d;
                    slot.z = z;
                    slot.c = [(base[0] * shade).min(255.0) as u8, (base[1] * shade).min(255.0) as u8, (base[2] * shade).min(255.0) as u8];
                }
            }
        }
    });

    // zmniejszenie średnią z bloków ssaa x ssaa
    let k = ssaa.max(1) as usize;
    let mut out = RgbaImage::new(size, size);
    for y in 0..size as usize {
        for x in 0..size as usize {
            let mut acc = [0u32; 3];
            for dy in 0..k {
                for dx in 0..k {
                    let p = buf[(y * k + dy) * s + x * k + dx].c;
                    for c in 0..3 {
                        acc[c] += p[c] as u32;
                    }
                }
            }
            let n = (k * k) as u32;
            out.put_pixel(x as u32, y as u32, image::Rgba([(acc[0] / n) as u8, (acc[1] / n) as u8, (acc[2] / n) as u8, 255]));
        }
    }
    out
}

/// Arkusz 2x2 z czterema widokami obrotowymi (co 90 stopni): dla agenta AI i do miniatury.
pub fn contact_sheet(mesh: &Mesh, tile: u32, clay: bool) -> RgbaImage {
    let mut sheet = RgbaImage::new(tile * 2, tile * 2);
    for (i, yaw_deg) in [35.0f32, 125.0, 215.0, 305.0].iter().enumerate() {
        let v = View { yaw: yaw_deg.to_radians(), pitch: 0.32, zoom: 1.0, clay };
        let img = render(mesh, &v, tile, 2, [30, 32, 38]);
        image::imageops::replace(&mut sheet, &img, (tile * (i as u32 % 2)) as i64, (tile * (i as u32 / 2)) as i64);
    }
    sheet
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimalny GLB z kolorami wierzchołków (uint8 znormalizowane), indeksy uint16, bez normalnych.
    fn mesh_glb(pos: &[[f32; 3]], idx: &[u16], color: [u8; 4]) -> Vec<u8> {
        let mut bin: Vec<u8> = Vec::new();
        for p in pos {
            for v in p {
                bin.extend(v.to_le_bytes());
            }
        }
        let pos_len = bin.len();
        for _ in pos {
            bin.extend(color);
        }
        let col_len = pos.len() * 4;
        for i in idx {
            bin.extend(i.to_le_bytes());
        }
        let idx_len = idx.len() * 2;
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":{n}}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":{pl}}},{{"buffer":0,"byteOffset":{pl},"byteLength":{cl}}},{{"buffer":0,"byteOffset":{io},"byteLength":{il}}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":{vc},"type":"VEC3"}},{{"bufferView":1,"componentType":5121,"normalized":true,"count":{vc},"type":"VEC4"}},{{"bufferView":2,"componentType":5123,"count":{ic},"type":"SCALAR"}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"COLOR_0":1}},"indices":2}}]}}]}}"#,
            n = bin.len(), pl = pos_len, cl = col_len, io = pos_len + col_len, il = idx_len, vc = pos.len(), ic = idx.len()
        );
        let mut j = json.into_bytes();
        while j.len() % 4 != 0 {
            j.push(b' ');
        }
        let total = 12 + 8 + j.len() + 8 + bin.len();
        let mut out = Vec::new();
        out.extend(b"glTF");
        out.extend(2u32.to_le_bytes());
        out.extend((total as u32).to_le_bytes());
        out.extend((j.len() as u32).to_le_bytes());
        out.extend(0x4E4F_534Au32.to_le_bytes());
        out.extend(j);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(0x004E_4942u32.to_le_bytes());
        out.extend(bin);
        out
    }

    fn triangle_glb(color: [u8; 4]) -> Vec<u8> {
        mesh_glb(&[[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]], &[0, 1, 2], color)
    }

    fn write_tmp(name: &str, bytes: &[u8]) -> String {
        let p = std::env::temp_dir().join(format!("truchan-preview-{name}-{}.glb", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn loads_glb_and_renders_the_model_over_a_background() {
        let path = write_tmp("tri", &triangle_glb([255, 0, 0, 255]));
        let mesh = load_glb(&path).unwrap();
        assert_eq!(mesh.triangles(), 1);
        let img = render(&mesh, &View { yaw: 0.0, pitch: 0.0, zoom: 1.0, clay: false }, 64, 2, [10, 20, 30]);
        assert_eq!(img.get_pixel(0, 0).0, [10, 20, 30, 255], "róg to tło");
        let c = img.get_pixel(32, 40).0;
        assert!(c[0] > 120 && c[1] < 10 && c[2] < 10, "środek trójkąta jest czerwony i oświetlony: {c:?}");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rotating_to_the_side_makes_the_flat_triangle_vanish_but_never_panics() {
        let path = write_tmp("side", &triangle_glb([0, 255, 0, 255]));
        let mesh = load_glb(&path).unwrap();
        let img = render(&mesh, &View { yaw: std::f32::consts::FRAC_PI_2, pitch: 0.0, zoom: 1.0, clay: false }, 64, 1, [0, 0, 0]);
        assert_eq!(img.get_pixel(32, 32).0, [0, 0, 0, 255], "z boku płaski trójkąt jest niewidoczny");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn file_without_normals_is_shaded_flat_like_blender_does() {
        // dwa trójkąty o różnym nachyleniu; bez atrybutu NORMAL ściany muszą mieć różną jasność (cieniowanie płaskie)
        let pos = [[-1.0, -1.0, 0.0], [-0.1, -1.0, 0.0], [-0.55, 1.0, 0.0], [0.1, -1.0, 0.0], [1.0, -1.0, 0.0], [0.55, 1.0, 1.2]];
        let path = write_tmp("flat", &mesh_glb(&pos, &[0, 1, 2, 3, 4, 5], [200, 200, 200, 255]));
        let mesh = load_glb(&path).unwrap();
        assert!(!mesh.has_normals(), "plik testowy nie ma normalnych");
        let img = render(&mesh, &View { yaw: 0.0, pitch: 0.0, zoom: 1.0, clay: false }, 128, 1, [0, 0, 0]);
        let (a, b) = (img.get_pixel(40, 70).0[0] as i32, img.get_pixel(92, 70).0[0] as i32);
        assert!(a > 0 && b > 0, "oba trójkąty są widoczne ({a}, {b})");
        assert!((a - b).abs() > 15, "ściany o różnym nachyleniu mają różną jasność ({a} vs {b}); jednolity kolor oznaczałby błędne cieniowanie");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn contact_sheet_has_four_tiles() {
        let path = write_tmp("sheet", &triangle_glb([0, 0, 255, 255]));
        let sheet = contact_sheet(&load_glb(&path).unwrap(), 32, false);
        assert_eq!(sheet.dimensions(), (64, 64));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn broken_files_give_errors_not_panics() {
        assert!(load_glb("Z:/nie/ma/takiego.glb").is_err());
        let p = write_tmp("junk", b"to nie jest glb, tylko smieci");
        assert!(load_glb(&p).is_err());
        let mut cut = triangle_glb([1, 2, 3, 255]);
        cut.truncate(60);
        let p2 = write_tmp("cut", &cut);
        assert!(load_glb(&p2).is_err());
        let _ = (std::fs::remove_file(p), std::fs::remove_file(p2));
    }
}
