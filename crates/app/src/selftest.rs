//! Testy wbudowane: `truchan.exe --run-tests` oraz zakładka Diagnostyka. Brak modelu/binarki = SKIPPED, nigdy fałszywe PASS.
use crate::core::{Core, GenRequest, RefImage};
use crate::mcp;
use common::*;
use serde_json::json;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Pass,
    Fail,
    Skipped,
}

#[derive(Clone, Debug)]
pub struct TestResult {
    pub name: &'static str,
    pub status: Status,
    pub detail: String,
}

fn r(name: &'static str, status: Status, detail: impl Into<String>) -> TestResult {
    TestResult { name, status, detail: detail.into() }
}

/// Obraz nie może być jednolity (czarny/biały): odchylenie standardowe jasności > progu.
fn pixels_ok(path: &str) -> Result<f32, String> {
    let img = image::open(path).map_err(|e| e.to_string())?.to_luma8();
    let n = img.as_raw().len() as f32;
    let mean = img.as_raw().iter().map(|&p| p as f32).sum::<f32>() / n;
    let sd = (img.as_raw().iter().map(|&p| (p as f32 - mean).powi(2)).sum::<f32>() / n).sqrt();
    if sd < 3.0 { Err(format!("obraz jednolity (sd={sd:.2})")) } else { Ok(sd) }
}

pub fn run_all(core: &std::sync::Arc<Core>) -> Vec<TestResult> {
    let res = vec![hardware_ipc(core), smoke(core), postprocess(), mcp_loopback(core), model3d(core), lora(core), transparent(core), tileset(core), animation(core), variants(core)];
    // Testy nie zostawiają śladów w bibliotece użytkownika.
    for a in core.assets().into_iter().filter(|a| a.tags.iter().any(|t| t.starts_with("selftest"))) {
        let _ = core.delete_asset(&a.id);
    }
    let _ = std::fs::remove_dir_all(core.cfg.data_dir.join("selftest3d"));
    res
}

fn hardware_ipc(core: &Core) -> TestResult {
    let n = "1. Sprzęt i IPC workera";
    if !core.cfg.worker_exe.is_file() {
        return r(n, Status::Fail, format!("brak {}", core.cfg.worker_exe.display()));
    }
    let hw = &core.hw;
    let info = format!("{} {}MB cc={} wątki={} RAM={}MB profil={:?}", hw.gpu_name.as_deref().unwrap_or("brak NVIDIA"), hw.vram_mb, hw.compute_capability.as_deref().unwrap_or("-"), hw.cpu_threads, hw.ram_mb, hw.profile);
    if !matches!(core.call_worker(Job::Ping, Duration::from_secs(10)), Outcome::Pong) {
        return r(n, Status::Fail, "worker nie odpowiada na Ping");
    }
    // Odporność: zadanie z nieistniejącym sd.exe musi dać Error, a worker ma dalej żyć.
    let bad = Job::Gen(GenJob { sd_exe: "Z:\\nie\\ma\\sd.exe".into(), out_path: std::env::temp_dir().join("truchan-bad.png").to_string_lossy().into(), timeout_secs: 5, ..Default::default() });
    if !matches!(core.call_worker(bad, Duration::from_secs(20)), Outcome::Error { .. }) {
        return r(n, Status::Fail, "błędne zadanie nie zwróciło Error");
    }
    if !matches!(core.call_worker(Job::Ping, Duration::from_secs(10)), Outcome::Pong) {
        return r(n, Status::Fail, "worker nie przeżył błędnego zadania");
    }
    r(n, Status::Pass, info)
}

fn ready(core: &Core) -> Option<String> {
    if core.hw.sd_exe(&core.cfg.bin_dir).is_none() {
        return Some(format!("brak sd.exe w {} (fetch-binaries.ps1)", core.cfg.bin_dir.display()));
    }
    if !core.list_models().iter().any(|m| m.kind == "checkpoint") {
        return Some(format!("brak modeli w {}\\checkpoints", core.cfg.models_dir.display()));
    }
    None
}

fn smoke(core: &Core) -> TestResult {
    let n = "2. Inferencja i referencje (smoke)";
    if let Some(why) = ready(core) {
        return r(n, Status::Skipped, why);
    }
    let base = GenRequest { prompt: "a red apple on a wooden table".into(), mode: Some("draft".into()), width: Some(256), height: Some(256), seed: Some(42), tags: vec!["selftest".into()], ..Default::default() };
    let a = match core.generate(base.clone()) {
        Ok(a) => a,
        Err(e) => return r(n, Status::Fail, format!("text2img: {e}")),
    };
    let sd = match pixels_ok(&a.asset.image_path) {
        Ok(sd) => sd,
        Err(e) => return r(n, Status::Fail, format!("text2img: {e}")),
    };
    let with_ref = GenRequest { references: vec![RefImage { path: a.asset.image_path.clone(), mode: "img2img".into(), strength: 0.5 }], seed: Some(43), ..base };
    let b = match core.generate(with_ref) {
        Ok(b) => b,
        Err(e) => return r(n, Status::Fail, format!("img2img: {e}")),
    };
    if let Err(e) = pixels_ok(&b.asset.image_path) {
        return r(n, Status::Fail, format!("img2img: {e}"));
    }
    // Przy włączonym sd-server oba obrazy muszą pójść przez serwer: ciche wracanie do sd-cli ukryłoby awarię.
    if core.cfg.use_sd_server && core.sd_server_available() && !(a.engine == "server" && b.engine == "server") {
        return r(n, Status::Fail, format!("sd-server nie został użyty: text2img [{}], img2img [{}]", a.engine, b.engine));
    }
    r(n, Status::Pass, format!("text2img {:.1}s [{}], img2img {:.1}s [{}], sd={sd:.1}, it/s: {:?}", a.secs, a.engine, b.secs, b.engine, a.it_per_s))
}

fn postprocess() -> TestResult {
    use crate::postprocess as pp;
    use image::{Rgb, RgbImage};
    let n = "3. Post-processing gier (PBR/tiling/alfa)";
    // Obraz testowy ze szwem: gradient poziomy 0..255 (lewa i prawa krawędź skrajnie różne).
    let img = RgbImage::from_fn(128, 128, |x, y| Rgb([(x * 255 / 127) as u8, ((x * 3 + y * 7) % 64) as u8, 128]));
    let (before, after) = (pp::seam_error(&img), pp::seam_error(&pp::seamless(&img)));
    if after > 12.0 || after >= before / 3.0 {
        return r(n, Status::Fail, format!("kafelkowanie: szew przed={before:.1} po={after:.1}"));
    }
    let h = pp::height_map(&img);
    let (nm, rm) = (pp::normal_map(&h, 2.0), pp::roughness_map(&img));
    if nm.dimensions() != img.dimensions() || rm.dimensions() != img.dimensions() || h.dimensions() != img.dimensions() {
        return r(n, Status::Fail, "mapy PBR mają zły rozmiar");
    }
    let mut sprite = RgbImage::from_pixel(64, 64, Rgb([255, 255, 255]));
    for y in 16..48 {
        for x in 16..48 {
            sprite.put_pixel(x, y, Rgb([200, 30, 30]));
        }
    }
    let a = pp::remove_background(&sprite, 30.0, false);
    if a.get_pixel(0, 0).0[3] != 0 || a.get_pixel(32, 32).0[3] != 255 {
        return r(n, Status::Fail, "kanał alfa: tło nie jest przezroczyste albo obiekt jest");
    }
    r(n, Status::Pass, format!("szew {before:.1} -> {after:.1}, mapy PBR i alfa OK"))
}

fn mcp_loopback(core: &std::sync::Arc<Core>) -> TestResult {
    let n = "4. MCP loopback";
    let call = |id: u64, method: &str, params: serde_json::Value| mcp::handle(core, &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
    let Some(init) = call(1, "initialize", json!({})) else { return r(n, Status::Fail, "brak odpowiedzi initialize") };
    if init["result"]["serverInfo"]["name"] != "truchan" {
        return r(n, Status::Fail, format!("zła odpowiedź initialize: {init}"));
    }
    let list = call(2, "tools/list", json!({})).unwrap();
    let count = list["result"]["tools"].as_array().map_or(0, |a| a.len());
    if count < 7 {
        return r(n, Status::Fail, format!("tools/list zwróciło {count} narzędzi"));
    }
    let caps = call(3, "tools/call", json!({"name":"get_system_capabilities","arguments":{}})).unwrap();
    if caps["result"]["isError"] != false {
        return r(n, Status::Fail, format!("get_system_capabilities: {caps}"));
    }
    if ready(core).is_some() {
        return r(n, Status::Skipped, format!("protokół OK ({count} narzędzi); generacja pominięta: {}", ready(core).unwrap()));
    }
    let g = call(4, "tools/call", json!({"name":"generate_asset","arguments":{"prompt":"a blue cube","mode":"draft","width":256,"height":256,"seed":7,"tags":["selftest-mcp"]}})).unwrap();
    if g["result"]["isError"] != false {
        return r(n, Status::Fail, format!("generate_asset: {g}"));
    }
    if core.search("blue cube", Some("selftest-mcp"), None, 5).is_empty() {
        return r(n, Status::Fail, "asset nie trafił do manifestu");
    }
    r(n, Status::Pass, format!("{count} narzędzi, generacja i wpis w manifeście OK"))
}

/// Test 7: obiekt bez tła (PNG RGBA), także po upscalu: kanał alfa musi przetrwać.
fn transparent(core: &Core) -> TestResult {
    let n = "7. Obiekt bez tła (alfa)";
    if let Some(why) = ready(core) {
        return r(n, Status::Skipped, why);
    }
    let g = match core.generate(GenRequest {
        prompt: "a single red apple".into(), mode: Some("draft".into()), width: Some(256), height: Some(256), seed: Some(3),
        transparent: Some(true), tags: vec!["selftest-alpha".into()], ..Default::default()
    }) {
        Ok(g) => g,
        Err(e) => return r(n, Status::Fail, e),
    };
    if !g.asset.transparent {
        return r(n, Status::Fail, format!("brak przezroczystości; ostrzeżenia: {:?}", g.warnings));
    }
    let alpha_at = |path: &str, fx: f32, fy: f32| image::open(path).map(|i| i.to_rgba8()).map(|i| i.get_pixel((i.width() as f32 * fx) as u32, (i.height() as f32 * fy) as u32).0[3]);
    let (corner, center) = match (alpha_at(&g.asset.image_path, 0.02, 0.02), alpha_at(&g.asset.image_path, 0.5, 0.5)) {
        (Ok(c), Ok(m)) => (c, m),
        _ => return r(n, Status::Fail, "nie można odczytać PNG RGBA"),
    };
    if corner > 10 || center < 245 {
        return r(n, Status::Fail, format!("maska zła: róg alfa={corner} (ma być ~0), środek alfa={center} (ma być ~255)"));
    }
    if !g.asset.source_path.as_deref().is_some_and(|p| std::path::Path::new(p).is_file()) {
        return r(n, Status::Fail, "brak oryginału source.png");
    }
    let mut detail = format!("róg alfa={corner}, środek alfa={center}, wycięcie: {}", g.cutout.as_deref().unwrap_or("?"));
    if core.list_models().iter().any(|m| m.kind == "upscale") {
        match core.upscale(&g.asset.id, None, 1) {
            Ok(u) => match alpha_at(&u.asset.image_path, 0.02, 0.02) {
                Ok(c) if c <= 10 && u.asset.width == g.asset.width * 4 => detail.push_str(&format!("; po upscalu {}px róg alfa={c}", u.asset.width)),
                Ok(c) => return r(n, Status::Fail, format!("alfa po upscalu zła: róg={c}, szerokość {}", u.asset.width)),
                Err(e) => return r(n, Status::Fail, e.to_string()),
            },
            Err(e) => return r(n, Status::Fail, format!("upscale zasobu przezroczystego: {e}")),
        }
    }
    r(n, Status::Pass, detail)
}

/// Obraz testowy w bibliotece (bez modelu AI), usuwany razem z innymi zasobami `selftest`.
fn synthetic(core: &Core, id: &str, img: image::DynamicImage, style: Option<&str>, prompt: &str) -> Result<String, String> {
    let dir = core.cfg.data_dir.join("assets").join(id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let p = dir.join("image.png");
    img.save(&p).map_err(|e| e.to_string())?;
    let path = p.to_string_lossy().into_owned();
    let _ = core.delete_asset_entry(id);
    core.add_asset(crate::core::Asset {
        id: id.into(), created: 0, prompt: prompt.into(), negative: String::new(), style: style.map(String::from), mode: "selftest".into(), model: String::new(), seed: 1,
        width: img.width(), height: img.height(), steps: 0, cfg: 0.0, image_path: path.clone(), thumb_path: path, pbr: Default::default(), mesh: Default::default(),
        sprites: Default::default(), transparent: img.color().has_alpha(), source_path: None, tags: vec!["selftest-sets".into()], parent_id: None, refs: vec![], quality: None,
    })?;
    Ok(id.into())
}

/// Test 8: kafelki map (bez modeli AI): wszystkie dozwolone pary muszą się zgadzać na krawędziach.
fn tileset(core: &Core) -> TestResult {
    use crate::gamesets::TilesetRequest;
    use image::{Rgb, RgbImage};
    let n = "8. Kafelki map";
    let run = || -> Result<String, String> {
        let g = synthetic(core, "selftest-ground", RgbImage::from_pixel(64, 64, Rgb([60, 140, 50])).into(), Some("texture"), "grass")?;
        let o = synthetic(core, "selftest-over", RgbImage::from_pixel(64, 64, Rgb([200, 170, 100])).into(), Some("texture"), "dirt")?;
        let mut out = vec![];
        for kind in ["path", "terrain"] {
            let r = core.generate_tileset(TilesetRequest { kind: Some(kind.into()), ground_asset_id: Some(g.clone()), over_asset_id: Some(o.clone()), tile_size: Some(64), tags: vec!["selftest-sets".into()], ..Default::default() })?;
            let seam = r.details["worst_seam"].as_f64().unwrap_or(999.0);
            let files = std::fs::read_dir(&r.asset.sprites["tiles"]).map_err(|e| e.to_string())?.count();
            if seam > 9.0 || files != 16 {
                return Err(format!("{kind}: szew {seam:.1}, plików {files}"));
            }
            out.push(format!("{kind}: 16 kafelków, szew {seam:.1}"));
        }
        Ok(out.join("; "))
    };
    match run() {
        Ok(d) => r(n, Status::Pass, d),
        Err(e) => r(n, Status::Fail, e),
    }
}

/// Test 9: animacja prawdziwym modelem wideo (kilka minut).
fn animation(core: &Core) -> TestResult {
    use crate::gamesets::AnimationRequest;
    let n = "9. Animacja klatkowa";
    if !core.animation_ready() {
        return r(n, Status::Skipped, format!("brak modelu wideo w {} (fetch-game-models.ps1)", core.cfg.models_dir.join("video").display()));
    }
    let ball = image::RgbaImage::from_fn(256, 256, |x, y| {
        let d = ((x as f32 - 128.0).powi(2) + (y as f32 - 128.0).powi(2)).sqrt();
        if d > 90.0 { image::Rgba([0; 4]) } else { let l = 1.0 - d / 140.0; image::Rgba([(230.0 * l) as u8, (120.0 * l) as u8, (30.0 * l) as u8, 255]) }
    });
    let res = synthetic(core, "selftest-ball", ball.into(), None, "an orange rubber ball").and_then(|id| {
        core.generate_animation(AnimationRequest { asset_id: Some(id), motion: "bouncing up and down in place".into(), method: Some("video".into()), frames: Some(4), video_frames: Some(17), seed: Some(5), tags: vec!["selftest-sets".into()], ..Default::default() })
    });
    match res {
        Err(e) => r(n, Status::Fail, e),
        Ok(a) => {
            let frames = std::fs::read_dir(&a.asset.sprites["frames"]).map(|d| d.count()).unwrap_or(0);
            let corner = image::open(&a.asset.image_path).map(|i| i.to_rgba8().get_pixel(0, 0).0[3]).unwrap_or(255);
            let status = if frames == 4 && corner < 10 { Status::Pass } else { Status::Fail };
            r(n, status, format!("{frames} klatki, róg alfa={corner}, {:.0}s, {}; uwagi: {:?}", a.secs, a.details, a.warnings))
        }
    }
}

/// Test 10: wariant obiektu na podstawie wzorca (FLUX.2 klein). Sprawdza, że powstał obraz; podobieństwo ocenia człowiek.
fn variants(core: &Core) -> TestResult {
    use crate::gamesets::VariantsRequest;
    let n = "10. Warianty obiektu (FLUX.2 klein)";
    if let Some(why) = ready(core) {
        return r(n, Status::Skipped, why);
    }
    if !core.list_models().iter().any(|m| m.kind == "checkpoint" && crate::core::is_flux2_klein(&m.name)) {
        return r(n, Status::Skipped, format!("brak FLUX.2 klein w {} (fetch-game-models.ps1)", core.cfg.models_dir.join("checkpoints").display()));
    }
    let src = match core.generate(GenRequest { prompt: "a small round stone tower with a red roof".into(), width: Some(512), height: Some(512), seed: Some(11), transparent: Some(true), tags: vec!["selftest-sets".into()], ..Default::default() }) {
        Ok(s) => s.asset,
        Err(e) => return r(n, Status::Fail, e),
    };
    match core.generate_variants(VariantsRequest { asset_id: src.id.clone(), variants: vec!["the roof is blue".into()], tags: vec!["selftest-sets".into()], ..Default::default() }) {
        Err(e) => r(n, Status::Fail, e),
        Ok(v) => match v.items.first() {
            Some(i) if pixels_ok(&i.asset.image_path).is_ok() => r(n, Status::Pass, format!("{:.1}s [{}], {}; podobieństwo do wzorca oceń na własnym obrazie", i.secs, i.engine, i.asset.model)),
            _ => r(n, Status::Fail, format!("pusty wynik: {:?}", v.errors)),
        },
    }
}

/// Test 6: LoRA z promptu musi realnie zmieniać obraz także na serwerze (sd-server sam ignoruje znaczniki `<lora:..>`).
fn lora(core: &Core) -> TestResult {
    let n = "6. LoRA (serwer stosuje znaczniki z promptu)";
    let models = core.list_models();
    let Some(l) = models.iter().find(|m| m.kind == "lora") else {
        return r(n, Status::Skipped, format!("brak LoRA w {}", core.cfg.models_dir.join("loras").display()));
    };
    // LoRA bywają dla konkretnej rodziny modeli; bierzemy checkpoint SD 1.5 (LCM-LoRA), inaczej test nie jest rozstrzygający
    let Some(ck) = models.iter().find(|m| m.kind == "checkpoint" && ["sd15", "v1-5", "sd1.5"].iter().any(|k| m.name.to_lowercase().contains(k))) else {
        return r(n, Status::Skipped, "brak checkpointu SD 1.5 do porównania");
    };
    if let Some(why) = ready(core) {
        return r(n, Status::Skipped, why);
    }
    let req = |prompt: String| GenRequest {
        prompt, model: Some(ck.name.clone()), mode: Some("draft".into()), width: Some(256), height: Some(256), seed: Some(9), steps: Some(4), cfg: Some(1.5),
        tags: vec!["selftest-lora".into()], ..Default::default()
    };
    let base = "a small stone tower on a green hill";
    let (plain, with) = match (core.generate(req(base.into())), core.generate(req(format!("{base} <lora:{}:1>", l.name)))) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return r(n, Status::Fail, e),
    };
    let load = |p: &str| image::open(p).map(|i| i.to_rgb8());
    let (Ok(a), Ok(b)) = (load(&plain.asset.image_path), load(&with.asset.image_path)) else {
        return r(n, Status::Fail, "nie można wczytać wyników");
    };
    let diff = a.as_raw().iter().zip(b.as_raw()).map(|(x, y)| (*x as f32 - *y as f32).abs()).sum::<f32>() / a.as_raw().len() as f32;
    if diff < 10.0 {
        return r(n, Status::Fail, format!("LoRA '{}' nie zmieniła obrazu (różnica {diff:.1}); silnik: {}", l.name, with.engine));
    }
    match core.generate(req(format!("{base} <lora:__nie_ma_takiej__:1>"))) {
        Ok(m) if m.warnings.iter().any(|w| w.contains("nie istnieje")) => {
            r(n, Status::Pass, format!("'{}' zmienia obraz (różnica {diff:.0}), silnik {}; brakująca LoRA daje ostrzeżenie", l.name, with.engine))
        }
        Ok(_) => r(n, Status::Fail, "brakująca LoRA nie dała ostrzeżenia"),
        Err(e) => r(n, Status::Fail, e),
    }
}

/// Test 5: sprite z alfą -> siatka 3D przez prawdziwy TripoSR. SKIPPED bez środowiska 3D.
fn model3d(core: &Core) -> TestResult {
    use image::{Rgba, RgbaImage};
    let n = "5. Model 3D (TripoSR)";
    if !core.model3d_ready() {
        return r(n, Status::Skipped, format!("brak środowiska w {} (setup-3d.ps1)", core.cfg.three_d_dir.display()));
    }
    // Syntetyczny obiekt: kolorowa kula z cieniowaniem na przezroczystym tle.
    let sprite = RgbaImage::from_fn(256, 256, |x, y| {
        let (dx, dy) = (x as f32 - 128.0, y as f32 - 128.0);
        let d = (dx * dx + dy * dy).sqrt();
        if d > 90.0 { Rgba([0, 0, 0, 0]) } else { let l = 1.0 - d / 120.0; Rgba([(200.0 * l) as u8, (60.0 * l) as u8, (50.0 * l) as u8, 255]) }
    });
    let dir = core.cfg.data_dir.join("selftest3d");
    let _ = std::fs::create_dir_all(&dir);
    let input = dir.join("sprite.png");
    if let Err(e) = sprite.save(&input) {
        return r(n, Status::Fail, e.to_string());
    }
    let (python, script, repo, hf) = (
        core.cfg.three_d_dir.join("venv").join("Scripts").join("python.exe"),
        core.cfg.three_d_dir.join("tripo_run.py"),
        core.cfg.three_d_dir.join("TripoSR"),
        core.cfg.three_d_dir.join("hf"),
    );
    let job = Job::Mesh3d(Mesh3dJob {
        python: python.to_string_lossy().into(), script: script.to_string_lossy().into(), repo: repo.to_string_lossy().into(), hf_home: hf.to_string_lossy().into(),
        input: input.to_string_lossy().into(), out_dir: dir.join("mesh").to_string_lossy().into(), mc_resolution: 128, faces: 5000, texture_res: 512, threshold: None, timeout_secs: 600,
    });
    match core.call_worker(job, Duration::from_secs(660)) {
        Outcome::Mesh { out_dir, stats, secs } => {
            let glb = std::path::Path::new(&out_dir).join("model.glb");
            let faces = serde_json::from_str::<serde_json::Value>(&stats).ok().and_then(|v| v["faces"].as_u64()).unwrap_or(0);
            let tex = std::path::Path::new(&out_dir).join("texture.png").is_file();
            if !(glb.is_file() && tex && faces > 100) {
                return r(n, Status::Fail, format!("pusty wynik: {stats}"));
            }
            // GLB bez normalnych wyglądałby w Blenderze i silnikach jak zbiór fasetek: pilnujemy tego, a przy okazji podglądu
            match crate::preview::load_glb(&glb.to_string_lossy()) {
                Err(e) => r(n, Status::Fail, format!("podgląd nie wczytał GLB: {e}")),
                Ok(m) if !m.has_normals() => r(n, Status::Fail, "GLB nie zawiera normalnych (cieniowanie płaskie w silnikach)"),
                Ok(m) => {
                    let sheet = crate::preview::contact_sheet(&m, 64, false);
                    let bg = *sheet.get_pixel(0, 0);
                    let drawn = sheet.pixels().filter(|p| **p != bg).count() as f32 / (sheet.width() * sheet.height()) as f32;
                    if drawn < 0.02 {
                        r(n, Status::Fail, format!("podgląd jest pusty (zamalowane {:.1}% pikseli)", drawn * 100.0))
                    } else {
                        r(n, Status::Pass, format!("{faces} trójkątów, {secs:.0}s, normalne w pliku, podgląd rysuje {:.0}% kadru; {stats}", drawn * 100.0))
                    }
                }
            }
        }
        Outcome::Error { kind, message } => r(n, Status::Fail, format!("[{kind}] {message}")),
        _ => r(n, Status::Fail, "nieoczekiwana odpowiedź workera"),
    }
}

/// CLI: wypisuje wyniki, zwraca kod wyjścia (1 gdy cokolwiek FAIL).
pub fn run_cli(core: &std::sync::Arc<Core>) -> i32 {
    let res = run_all(core);
    for t in &res {
        println!("[{:?}] {} - {}", t.status, t.name, t.detail);
    }
    i32::from(res.iter().any(|t| t.status == Status::Fail))
}
