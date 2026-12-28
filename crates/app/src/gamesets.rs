//! Zestawy grafik do gier: animacja klatkowa, warianty tego samego obiektu, kafelki map.
use crate::core::{attempts_or, is_flux2_klein, Asset, Core, GenReply, GenRequest, ModelInfo, RefImage};
use crate::{jobs, quality, sprites, tiles};
use common::*;
use image::RgbaImage;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct AnimationRequest {
    /// obraz startowy z biblioteki albo opis postaci (wtedy najpierw powstaje obraz)
    pub asset_id: Option<String>,
    pub prompt: Option<String>,
    /// ruch, np. "walking in place, side view"
    pub motion: String,
    /// "poses" (FLUX.2 klein rysuje kolejne pozy), "video" (Wan 2.2) albo "auto": pozy dla chodu, biegu, ataku i własnej listy `poses`
    pub method: Option<String>,
    /// własne pozy po angielsku, po jednej na klatkę (2..16), np. dla ataku; "@source" = obraz źródłowy bez zmian
    pub poses: Vec<String>,
    /// metoda poses: szczegóły po angielsku, które model ma zachować w każdej klatce, np. "bare feet on both legs"
    pub keep: Option<String>,
    /// klatki w gotowej animacji (2..64, domyślnie 8)
    pub frames: Option<u32>,
    /// szybkość odtwarzania (1..60, domyślnie 10)
    pub fps: Option<f32>,
    /// ostatnia poza wraca do pierwszej (domyślnie true)
    #[serde(rename = "loop")]
    pub looped: Option<bool>,
    /// dłuższy bok klatki w px (16..1024, domyślnie 256)
    pub frame_size: Option<u32>,
    /// długość wideo w klatkach modelu (24 kl./s), 4n+1, domyślnie 33
    pub video_frames: Option<u32>,
    pub steps: Option<u32>,
    pub cfg: Option<f32>,
    pub seed: Option<i64>,
    pub model: Option<String>,
    /// 1..5: ile razy ponowić, gdy kontrola jakości wykryje wadę (domyślnie 2, przy podanym seedzie 1)
    pub attempts: Option<u32>,
    pub tags: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct SetReply {
    pub asset: Asset,
    pub secs: f32,
    pub warnings: Vec<String>,
    pub details: Value,
    /// obraz do wglądu (arkusz klatek albo przykładowa mapa)
    pub preview: String,
}

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct VariantsRequest {
    pub asset_id: String,
    /// opis każdego wariantu, np. "made of ice, blue crystals"
    pub variants: Vec<String>,
    /// gotowa lista: upgrade_levels | directions_4 | directions_8
    pub preset: Option<String>,
    pub seed: Option<i64>,
    pub model: Option<String>,
    pub transparent: Option<bool>,
    /// jak w `AnimationRequest`
    pub attempts: Option<u32>,
    pub tags: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct VariantsReply {
    pub items: Vec<GenReply>,
    /// warianty, które się nie udały: "opis: błąd"
    pub errors: Vec<String>,
}

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct TilesetRequest {
    /// path (droga) | terrain (brzeg dwóch terenów)
    pub kind: Option<String>,
    /// podłoże: zasób albo opis tekstury
    pub ground_asset_id: Option<String>,
    pub ground_prompt: Option<String>,
    /// droga / drugi teren
    pub over_asset_id: Option<String>,
    pub over_prompt: Option<String>,
    pub tile_size: Option<u32>,
    pub path_width: Option<f32>,
    pub roughness: Option<f32>,
    pub edge: Option<f32>,
    pub seed: Option<i64>,
    pub model: Option<String>,
    pub tags: Vec<String>,
}

/// Negatywny opis zalecany dla modeli Wan (po chińsku, bo tak były uczone).
const WAN_NEGATIVE: &str = "色调艳丽，过曝，静态，细节模糊不清，字幕，风格，作品，画作，画面，静止，整体发灰，最差质量，低质量，JPEG压缩残留，丑陋的，残缺的，多余的手指，画得不好的手部，画得不好的脸部，畸形的，毁容的，形态畸形的肢体，手指融合，静止不动的画面，杂乱的背景，三条腿，背景人很多，倒着走";

const VIDEO_SIDE: u32 = 640;
/// Bok obrazu jednej pozy.
const POSE_SIDE: u32 = 512;

/// Model Wan 2.2 TI2V 5B (także FastWan): argumenty plików i próbkowania, domyślne kroki i cfg.
fn wan_args(m: &ModelInfo, all: &[ModelInfo]) -> Result<(Vec<String>, Vec<String>, u32, f32), String> {
    let n = m.name.to_lowercase();
    if !n.contains("ti2v") {
        return Err(format!("model wideo '{}' nie jest obsługiwany; potrzebny Wan 2.2 TI2V 5B (nazwa pliku zawiera 'ti2v')", m.name));
    }
    let find = |kind: &str, f: &dyn Fn(&str) -> bool| all.iter().find(|x| x.kind == kind && f(&x.name.to_lowercase())).map(|x| x.path.clone());
    let vae = find("vae", &|n| n.contains("wan") && n.contains("2.2")).ok_or("animacja wymaga pliku wan2.2_vae w models\\vae (fetch-game-models.ps1)")?;
    let t5 = find("text_encoder", &|n| n.contains("umt5")).ok_or("animacja wymaga enkodera umt5-xxl w models\\text_encoders (fetch-game-models.ps1)")?;
    let files = ["--diffusion-model", &m.path, "--vae", &vae, "--t5xxl", &t5].map(String::from).to_vec();
    let s = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    Ok(if n.contains("fastwan") {
        (files, s(&["--sampling-method", "lcm", "--sigmas", "1,0.757,0.522,0"]), 3, 1.0)
    } else {
        (files, s(&["--sampling-method", "euler", "--flow-shift", "3.0"]), 20, 6.0)
    })
}

/// Polecenie edycji. Bez powtarzania opisu źródła: opisane na nowo stare materiały i kolory blokują zmianę.
fn variant_prompt(v: &str, transparent: bool) -> String {
    format!(
        "Change the object from the reference image. New version: {}. Keep the same object, silhouette, camera angle, art style and outlines as in the reference image unless stated otherwise.{}",
        v.trim().trim_end_matches('.'),
        if transparent { " Single object, isolated on a plain white background, no shadow, no floor." } else { "" }
    )
}

/// Sam krótki opis ("walking in place") daje postać, która stoi (sprawdzone na FastWan 2.2), więc chód i bieg opisujemy dokładniej.
fn motion_prompt(motion: &str) -> String {
    let m = motion.trim().trim_end_matches('.');
    let has = |w: &str| m.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|x| x == w);
    let detail = if ["walk", "walks", "walking", "march", "marching"].iter().any(|w| has(w)) {
        "Like in a side-scrolling game: legs lift and step alternately in big steps, knees bend, arms swing, body bobs up and down"
    } else if ["run", "runs", "running", "sprint", "sprinting"].iter().any(|w| has(w)) {
        "Like in a side-scrolling game: legs run fast and alternately with long strides, knees lift high, arms pump, body leans forward and bounces"
    } else {
        return m.into();
    };
    // własny dokładny opis użytkownika ma pierwszeństwo
    if has("legs") || has("knees") { m.into() } else { format!("{m}. {detail}") }
}

/// Klatka z obrazem źródłowym bez zmian: naturalna poza pośrednia, w której nogi się mijają.
const SOURCE_POSE: &str = "@source";

/// Gotowe pozy pełnego kroku. Model nie rozumie poleceń "lewa/prawa noga", ale w próbie na FLUX.2 klein
/// te opisy wysuwały do przodu raz jedną, raz drugą nogę, a między nimi pasuje obraz źródłowy.
fn preset_poses(motion: &str) -> Option<Vec<String>> {
    let m = motion.to_lowercase();
    let has = |list: &[&str]| m.split(|c: char| !c.is_alphanumeric()).any(|w| list.contains(&w));
    let (verb, poses) = if has(&["walk", "walks", "walking", "march", "marching"]) {
        ("walking forward", vec![
            "a wide stride, the front leg is stretched forward with the heel touching the ground and the back leg is stretched backward on its toes",
            SOURCE_POSE,
            "the body is raised high on the toes of the back leg, the other leg swings forward with a bent knee, its foot is in the air in front of the body",
            "standing straight on one leg, the other knee is lifted high in front of the body with the foot off the ground",
            SOURCE_POSE,
            "the body is lowered, both knees are strongly bent, the front foot is flat on the ground and carries the weight, the back foot is lifting its heel off the ground",
        ])
    } else if has(&["run", "runs", "running", "sprint", "sprinting"]) {
        ("running", vec![
            "fast forward, the body leans forward, a very long stride in the air, both feet are off the ground, the front leg is stretched forward and the back leg is stretched backward",
            "the body is raised high on the toes of the back leg, the other leg swings far forward with a bent knee, its foot is in the air in front of the body, elbows bent",
            SOURCE_POSE,
            "the middle of a step: standing upright on one straight leg, the other knee is lifted very high in front of the belly, its foot is under the knee in the air, elbows bent",
            SOURCE_POSE,
        ])
    } else if has(&["attack", "attacks", "attacking", "swing", "swings", "swinging", "strike", "strikes", "striking", "slash", "slashing", "chop", "chopping"]) {
        // opis użytkownika nazywa broń; samo "weapon" kończyło się wymyślonym mieczem
        (motion.trim().trim_end_matches('.'), vec![
            SOURCE_POSE,
            "winding up: both hands hold it raised high above the head, the body leans back, the weight is on the back leg",
            "striking: both arms are stretched out forward and hold it in front of the body, the body leans far forward, the front knee is bent",
            "the end of the strike: both hands hold it low, its tip touches the ground in front of the feet, the body is bent forward, both knees are bent",
        ])
    } else {
        return None;
    };
    Some(poses.into_iter().map(|p| if p == SOURCE_POSE { p.to_string() } else { format!("{verb}, {p}") }).collect())
}

/// Ile klatek trzeba narysować dla ruchu (0 = nie ma gotowych póz, zostaje wideo).
pub fn pose_count(motion: &str, poses: &[String]) -> u32 {
    let preset = if poses.is_empty() { preset_poses(motion).unwrap_or_default() } else { poses.to_vec() };
    preset.iter().filter(|p| p.trim() != SOURCE_POSE).count() as u32
}

/// W pozie broń albo stopy bywają zasłonięte, więc sprawdzamy tylko to, o co poproszono w `keep`.
fn keep_claim(keep: Option<&str>) -> Vec<String> {
    keep.map(|k| k.trim().trim_end_matches('.')).filter(|k| !k.is_empty()).map(|k| format!("The character has {k}")).into_iter().collect()
}

fn pose_prompt(pose: &str, keep: Option<&str>) -> String {
    let keep = keep.map(|k| k.trim().trim_end_matches('.')).filter(|k| !k.is_empty()).map(|k| format!(" The character always has {k}.")).unwrap_or_default();
    format!(
        "Change the pose of the character from the reference image. New pose: {}. Keep the same character, face, clothes, colors, camera angle, facing direction, art style and size.{keep} Single character, isolated on a plain white background, no shadow, no floor.",
        pose.trim().trim_end_matches('.')
    )
}

struct SavedFrames {
    width: u32,
    height: u32,
    columns: u32,
    sheet: String,
    first: String,
    thumb: String,
    sprites: std::collections::BTreeMap<String, String>,
}

/// Klatki, arkusz, opis JSON, GIF i miniatura w folderze zasobu.
fn save_frames(dir: &Path, frames: &[RgbaImage], fps: f32, looped: bool) -> Result<SavedFrames, String> {
    let frames_dir = dir.join("frames");
    std::fs::create_dir_all(&frames_dir).map_err(|e| e.to_string())?;
    for (i, f) in frames.iter().enumerate() {
        f.save(frames_dir.join(format!("frame_{i:03}.png"))).map_err(|e| e.to_string())?;
    }
    let (width, height) = frames[0].dimensions();
    let columns = sprites::columns(frames.len());
    let (sheet, json, gif, thumb) = (dir.join("sheet.png"), dir.join("sheet.json"), dir.join("preview.gif"), dir.join("thumb.png"));
    sprites::sheet(frames, columns).save(&sheet).map_err(|e| e.to_string())?;
    let info = sprites::sheet_json(frames.len(), width, height, columns, fps, looped);
    std::fs::write(&json, serde_json::to_string_pretty(&info).unwrap()).map_err(|e| e.to_string())?;
    sprites::write_gif(&gif, frames, fps)?;
    image::DynamicImage::ImageRgba8(frames[0].clone()).thumbnail(256, 256).save(&thumb).map_err(|e| e.to_string())?;
    Ok(SavedFrames {
        width, height, columns,
        first: text(&frames_dir.join("frame_000.png")),
        thumb: text(&thumb),
        sprites: [("sheet", &sheet), ("json", &json), ("gif", &gif), ("frames", &frames_dir)].map(|(k, p)| (k.to_string(), text(p))).into(),
        sheet: text(&sheet),
    })
}

/// Spokojny ruch z natury zmienia niewiele, więc nie jest wadą.
fn is_calm(motion: &str) -> bool {
    let m = motion.to_lowercase();
    ["idle", "breath", "blink", "sway", "float", "hover", "sleep"].iter().any(|w| m.contains(w))
}

/// Czy wariant to widok z innej strony (musi zmienić się rysunek, a nie tylko kolor).
fn is_view(v: &str) -> bool {
    let v = v.to_lowercase();
    ["view", "from behind", "from the back", "from the side", "from above"].iter().any(|w| v.contains(w))
}

fn preset_variants(name: &str) -> Result<Vec<String>, String> {
    let view = |v: &str| format!("the same object seen from another side: {v}, same pose and scale");
    Ok(match name {
        "upgrade_levels" => vec![
            // konkretne elementy: ogólne "better, more ornate" model prawie pomija (sprawdzone na FLUX.2 klein)
            "its weak starting version: worn and simple, rough wood and plain materials, no decorations".into(),
            "its reinforced version: add iron bands, metal rivets, a few armor plates and a second banner".into(),
            "its ultimate upgraded version: add golden ornaments, thick metal armor plates, spikes, banners and large glowing blue crystals. It is taller and more massive".into(),
        ],
        "directions_4" => ["front view facing the viewer", "right side view facing right", "back view facing away", "left side view facing left"].map(view).to_vec(),
        "directions_8" => [
            "front view facing the viewer", "three-quarter front view facing right", "right side view facing right", "three-quarter back view facing right",
            "back view facing away", "three-quarter back view facing left", "left side view facing left", "three-quarter front view facing left",
        ]
        .map(view)
        .to_vec(),
        o => return Err(format!("nieznany preset '{o}' (upgrade_levels|directions_4|directions_8)")),
    })
}

fn now() -> Duration {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap()
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Folder zasobu znika, jeśli zadanie przerwie błąd, zanim zasób trafi do manifestu.
struct NewDir(PathBuf, bool);

impl Drop for NewDir {
    fn drop(&mut self) {
        if !self.1 {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

impl Core {
    fn new_set_dir(&self, prefix: &str) -> Result<(String, NewDir), String> {
        let id = format!("{prefix}{:x}", now().as_micros());
        let dir = self.cfg.data_dir.join("assets").join(&id);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok((id, NewDir(dir, false)))
    }

    fn video_model(&self, name: Option<&str>) -> Result<ModelInfo, String> {
        let all = self.list_models();
        let mut v = all.into_iter().filter(|m| m.kind == "video");
        match name {
            Some(n) => v.find(|m| m.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("nie ma modelu wideo '{n}' w {}", self.cfg.models_dir.join("video").display())),
            None => v.next().ok_or_else(|| format!("brak modelu wideo w {} (uruchom fetch-game-models.ps1)", self.cfg.models_dir.join("video").display())),
        }
    }

    pub fn animation_ready(&self) -> bool {
        self.video_model(None).and_then(|m| wan_args(&m, &self.list_models())).is_ok() && self.hw.sd_exe(&self.cfg.bin_dir).is_some()
    }

    /// Obiekt z przezroczystym tłem; zasób z tłem jest wycinany tą samą metodą co `transparent`.
    fn object_of(&self, a: &Asset, workdir: &Path) -> Result<RgbaImage, String> {
        let img = image::open(&a.image_path).map_err(|e| format!("{}: {e}", a.image_path))?;
        let cut = if a.transparent { img.to_rgba8() } else { self.cutout_rgba(&img.to_rgb8(), workdir, 40.0).0 };
        let fg = cut.pixels().filter(|p| p.0[3] > 8).count() as f32 / (cut.width() * cut.height()) as f32;
        if !(0.005..=0.97).contains(&fg) {
            return Err("nie udało się oddzielić obiektu od tła; wybierz obraz bez tła (transparent)".into());
        }
        Ok(cut)
    }

    /// Obraz postaci + opis ruchu -> klatki PNG bez tła, arkusz, JSON i GIF.
    fn klein_ready(&self) -> bool {
        let engine = self.hw.sd_exe(&self.cfg.bin_dir).is_some();
        self.list_models().iter().any(|m| m.kind == "checkpoint" && is_flux2_klein(&m.name) && (engine || m.is_cloud()))
    }

    /// Animacja z póz (FLUX.2 klein) albo z wideo (Wan 2.2).
    pub fn generate_animation(&self, req: AnimationRequest) -> Result<SetReply, String> {
        if req.motion.trim().is_empty() && req.poses.is_empty() {
            return Err("podaj ruch (motion), np. 'walking in place, side view'".into());
        }
        let poses = if req.poses.is_empty() { preset_poses(&req.motion) } else { Some(req.poses.clone()) };
        match req.method.as_deref().unwrap_or("auto") {
            "video" => self.animate_video(req),
            "poses" => self.animate_poses(req, poses.ok_or("dla tego ruchu nie ma gotowych póz; podaj listę `poses` (po angielsku, jedna poza na klatkę)")?),
            "auto" => match poses {
                Some(p) if self.klein_ready() || !req.poses.is_empty() => self.animate_poses(req, p),
                _ if !self.animation_ready() && self.klein_ready() => Err("brak modelu wideo, a dla tego ruchu nie ma gotowych póz; podaj listę `poses` (po angielsku, jedna poza na klatkę)".into()),
                _ => self.animate_video(req),
            },
            o => Err(format!("nieznany method '{o}' (auto|poses|video)")),
        }
    }

    /// Obraz postaci do animacji: z biblioteki albo nowy z opisu.
    fn animation_source(&self, req: &AnimationRequest, warnings: &mut Vec<String>) -> Result<Asset, String> {
        match (&req.asset_id, &req.prompt) {
            (Some(id), _) => self.get_asset(id).ok_or_else(|| format!("nie ma zasobu '{id}'")),
            (None, Some(p)) if !p.trim().is_empty() => {
                let r = self.generate(GenRequest {
                    prompt: format!("{p}, full body, single character, centered"),
                    width: Some(768), height: Some(768), transparent: Some(true), seed: req.seed, tags: req.tags.clone(), ..Default::default()
                })?;
                warnings.extend(r.warnings);
                Ok(r.asset)
            }
            _ => Err("podaj asset_id albo prompt".into()),
        }
    }

    /// Każda klatka to osobny obraz tej samej postaci w nowej pozie. Nieudana poza jest ponawiana osobno.
    fn animate_poses(&self, req: AnimationRequest, poses: Vec<String>) -> Result<SetReply, String> {
        let attempts = attempts_or(req.attempts, req.seed)?;
        let (fps, side, looped) = (req.fps.unwrap_or(8.0), req.frame_size.unwrap_or(256), req.looped.unwrap_or(true));
        if !(2..=16).contains(&poses.len()) || !(1.0..=60.0).contains(&fps) || !(16..=1024).contains(&side) {
            return Err("poses: 2..16, fps: 1..60, frame_size: 16..1024".into());
        }
        if !self.klein_ready() {
            return Err("animacja z póz wymaga modelu FLUX.2 klein (uruchom fetch-game-models.ps1)".into());
        }
        let mut warnings = Vec::new();
        if req.frames.is_some_and(|f| f as usize != poses.len()) {
            warnings.push(format!("animacja z póz ma tyle klatek, ile póz: {}", poses.len()));
        }
        let src = self.animation_source(&req, &mut warnings)?;
        let (id, mut guard) = self.new_set_dir("anim")?;
        let dir = guard.0.clone();
        let obj = self.object_of(&src, &dir)?;
        // margines: w szerokim kroku albo zamachu postać zajmuje więcej miejsca
        let standing = sprites::place(&obj, POSE_SIDE, POSE_SIDE, 0.75).ok_or("obraz startowy jest pusty")?;
        let start = sprites::flatten(&standing, [255; 3]);
        let start_path = dir.join("start.png");
        start.save(&start_path).map_err(|e| e.to_string())?;

        let seed = req.seed.filter(|s| *s >= 0).unwrap_or(src.seed.max(0));
        let mut frames: Vec<RgbaImage> = Vec::new();
        jobs::expect(poses.iter().filter(|p| p.trim() != SOURCE_POSE).count() as u32);
        let (mut secs, mut issues, mut tries, mut last, mut looked) = (0.0, Vec::new(), 1, None, false);
        for (n, pose) in poses.iter().enumerate() {
            if pose.trim() == SOURCE_POSE {
                frames.push(standing.clone());
                continue;
            }
            jobs::step(format!("{}: klatka {} z {}", req.motion.trim(), n + 1, poses.len()));
            let check = |_: &Asset, img: &RgbaImage| quality::check_pose(&obj, frames.last(), img, is_calm(&req.motion));
            let r = self.generate_checked(GenRequest {
                prompt: pose_prompt(pose, req.keep.as_deref()),
                width: Some(POSE_SIDE),
                height: Some(POSE_SIDE),
                seed: Some(seed),
                model: req.model.clone(),
                steps: req.steps,
                cfg: req.cfg,
                transparent: Some(true),
                references: vec![RefImage { path: text(&start_path), mode: "subject".into(), strength: 1.0 }],
                tags: req.tags.clone(),
                parent_id: Some(src.id.clone()),
                checks: Some(keep_claim(req.keep.as_deref())),
                ..Default::default()
            }, attempts, check, |_, _| ())?;
            jobs::advance();
            let img = image::open(&r.asset.image_path).map(|i| i.to_rgba8()).map_err(|e| e.to_string());
            // klatka trafia do zestawu, osobny zasób nie jest potrzebny
            let _ = self.delete_asset(&r.asset.id);
            if !r.asset.transparent {
                return Err(format!("klatka {}: nie udało się wyciąć tła", n + 1));
            }
            frames.push(img?);
            secs += r.secs;
            if let Some(q) = &r.asset.quality {
                tries = tries.max(q.attempts);
                looked |= !q.checked.is_empty();
                issues.extend(q.issues.iter().map(|i| format!("klatka {}: {i}", n + 1)));
            }
            last = Some(r.asset);
        }
        let frames = sprites::crop_together(&frames, Some(side)).ok_or("klatki są puste")?;
        let files = save_frames(&dir, &frames, fps, looped)?;
        let last = last.ok_or("lista poses musi zawierać co najmniej jedną pozę inną niż @source")?;
        warnings.extend(issues.iter().map(|i| format!("kontrola jakości: {i}")));
        let asset = Asset {
            id,
            created: now().as_secs(),
            prompt: format!("{} | {}", src.prompt, req.motion),
            mode: "animation".into(),
            style: src.style.clone(),
            seed,
            width: files.width,
            height: files.height,
            image_path: files.first,
            thumb_path: files.thumb,
            sprites: files.sprites,
            transparent: true,
            source_path: None,
            tags: req.tags,
            parent_id: Some(src.id),
            refs: vec![],
            quality: Some(quality::Quality { passed: issues.is_empty(), attempt: 1, attempts: tries, issues, checked: keep_claim(req.keep.as_deref()).into_iter().filter(|_| looked).collect() }),
            ..last
        };
        self.add_asset(asset.clone()).map_err(|e| format!("zapis manifestu: {e}"))?;
        guard.1 = true;
        Ok(SetReply {
            asset, secs, warnings,
            details: serde_json::json!({"method": "poses", "frames": frames.len(), "frame_width": files.width, "frame_height": files.height, "columns": files.columns, "fps": fps, "loop": looped, "motion": sprites::motion(&frames), "poses": poses}),
            preview: files.sheet,
        })
    }

    /// Nieudana animacja jest robiona ponownie z innym seedem, zostaje najlepsza próba.
    fn animate_video(&self, mut req: AnimationRequest) -> Result<SetReply, String> {
        let attempts = attempts_or(req.attempts, req.seed)?;
        let base = req.seed.filter(|s| *s >= 0).unwrap_or_else(|| now().subsec_nanos() as i64);
        let mut secs = 0.0;
        let (mut out, q) = quality::best_of(
            attempts,
            |i| {
                req.seed = Some(quality::seed_for(base, i));
                let (r, v) = self.animate_once(req.clone())?;
                // obraz postaci z opisu powstaje raz, kolejne próby zmieniają tylko ruch
                req.asset_id = r.asset.parent_id.clone();
                secs += r.secs;
                Ok((r, v))
            },
            |r: SetReply| {
                let _ = self.delete_asset(&r.asset.id);
            },
        )?;
        out.secs = secs;
        out.warnings.extend(q.issues.iter().map(|i| format!("kontrola jakości (prób: {}): {i}", q.attempts)));
        out.asset = self.update_asset(&out.asset.id, |a| a.quality = Some(q))?;
        Ok(out)
    }

    fn animate_once(&self, req: AnimationRequest) -> Result<(SetReply, quality::Verdict), String> {
        if req.motion.trim().is_empty() {
            return Err("podaj ruch (motion), np. 'walking in place, side view'".into());
        }
        let want = req.frames.unwrap_or(8);
        let fps = req.fps.unwrap_or(10.0);
        let side = req.frame_size.unwrap_or(256);
        let video_frames = req.video_frames.unwrap_or(33);
        let looped = req.looped.unwrap_or(true);
        if !(2..=64).contains(&want) || !(1.0..=60.0).contains(&fps) || !(16..=1024).contains(&side) {
            return Err("frames: 2..64, fps: 1..60, frame_size: 16..1024".into());
        }
        if video_frames % 4 != 1 || !(5..=121).contains(&video_frames) || video_frames <= want {
            return Err("video_frames: liczba postaci 4n+1 z zakresu 5..121, większa niż frames".into());
        }
        // sprawdzenie modelu przed generowaniem obrazu startowego, żeby nie tracić czasu
        let model = self.video_model(req.model.as_deref())?;
        let (model_args, sample_args, steps, cfg) = wan_args(&model, &self.list_models())?;
        let sd_exe = self.hw.sd_exe(&self.cfg.bin_dir).ok_or("brak sd.exe (uruchom fetch-binaries.ps1)")?;
        let (steps, cfg) = (req.steps.unwrap_or(steps).clamp(1, 100), req.cfg.unwrap_or(cfg).clamp(1.0, 30.0));

        let mut warnings = Vec::new();
        let src = self.animation_source(&req, &mut warnings)?;

        let (id, mut guard) = self.new_set_dir("anim")?;
        let dir = guard.0.clone();
        let obj = self.object_of(&src, &dir)?;
        let (key_name, key, key_dist) = sprites::pick_key(&obj);
        let start = sprites::start_frame(&obj, VIDEO_SIDE, VIDEO_SIDE, key, 0.72).ok_or("obraz startowy jest pusty")?;
        let start_path = dir.join("start.png");
        start.save(&start_path).map_err(|e| e.to_string())?;

        let seed = req.seed.filter(|s| *s >= 0).unwrap_or_else(|| now().subsec_nanos() as i64);
        let mut profile_args = self.hw.profile_args();
        // dekodowanie wideo potrzebuje dużo więcej VRAM niż jeden obraz: zawsze kafelkami, wagi czekają w RAM
        for f in ["--vae-tiling", "--offload-to-cpu"] {
            if !profile_args.iter().any(|a| a == f) {
                profile_args.push(f.into());
            }
        }
        let raw = dir.join("video");
        jobs::expect(1);
        jobs::step(format!("{}: wideo", req.motion.trim()));
        let job = Job::Animate(AnimateJob {
            sd_exe: text(&sd_exe),
            model_args,
            profile_args,
            sample_args,
            prompt: format!(
                "{}. {}. The whole subject stays in the center of the frame and fully visible. Static locked camera, no zoom. Plain flat solid {key_name} background that never changes, no shadow, no floor.",
                src.prompt.trim_end_matches('.'), motion_prompt(&req.motion)
            ),
            negative: WAN_NEGATIVE.into(),
            width: VIDEO_SIDE,
            height: VIDEO_SIDE,
            steps,
            cfg,
            seed,
            init_image: text(&start_path),
            video_frames,
            out_dir: text(&raw),
            timeout_secs: 3600,
        });
        let secs = match self.call_worker(job, Duration::from_secs(3660)) {
            Outcome::Done { secs, .. } => secs,
            Outcome::Error { kind, message } if kind == "no_output" => {
                return Err(format!("[{kind}] sd-cli nie zapisał klatek PNG; zaktualizuj binarki (fetch-binaries.ps1). {message}"))
            }
            Outcome::Error { kind, message } => return Err(format!("[{kind}] {message}")),
            _ => return Err("nieoczekiwana odpowiedź workera".into()),
        };
        jobs::advance();
        let total = (0..).take_while(|i| raw.join(format!("frame_{i:03}.png")).is_file()).count();
        if total < 2 {
            return Err(format!("model wideo zwrócił {total} klatek"));
        }
        let mut video: Vec<image::RgbImage> = (0..total)
            .map(|i| image::open(raw.join(format!("frame_{i:03}.png"))).map(|x| x.to_rgb8()).map_err(|e| e.to_string()))
            .collect::<Result<_, _>>()?;
        let mut keyed: Vec<(RgbaImage, f32)> = video.par_iter().map(|f| sprites::key_out(f, key, key_dist)).collect();
        let (from, to) = if looped {
            let all: Vec<RgbaImage> = keyed.iter().map(|k| k.0.clone()).collect();
            sprites::find_loop(&all, (want as usize).max(total / 4)).unwrap_or((0, total - 1))
        } else {
            (0, total - 1)
        };
        let picked: Vec<usize> = sprites::pick_frames(to - from + 1, want as usize, looped).into_iter().map(|i| i + from).collect();
        if picked.len() < want as usize {
            warnings.push(format!("wideo ma tylko {total} klatek, więc animacja ma {} zamiast {want}", picked.len()));
        }
        video = picked.iter().map(|i| video[*i].clone()).collect();
        keyed = picked.iter().map(|i| keyed[*i].clone()).collect();
        let worst = keyed.iter().map(|k| k.1).fold(1.0, f32::min);
        // tło nie zostało jednolite: segmentacja dla WSZYSTKICH klatek, bo mieszanie metod dałoby migotanie
        let (mut cut, method): (Vec<RgbaImage>, String) = if worst < 0.85 {
            let r: Vec<_> = video.iter().map(|f| self.cutout_rgba(f, &dir, 60.0)).collect();
            let m = r[0].1.clone();
            (r.into_iter().map(|x| x.0).collect(), m)
        } else {
            (keyed.into_iter().map(|k| k.0).collect(), format!("kolor tła ({key_name})"))
        };
        sprites::match_colors(&mut cut, &obj);
        let frames = sprites::crop_together(&cut, Some(side)).ok_or("po wycięciu tła klatki są puste; spróbuj innego seeda")?;
        let motion = sprites::motion(&frames);
        let mut verdict = quality::check_animation(&frames, worst, motion, if is_calm(&req.motion) { 0.5 } else { 6.0 }, looped);
        if let Some(v) = cut.iter().map(quality::check_object).find(|v| !v.passed()) {
            verdict = verdict.join(v);
        }

        let files = save_frames(&dir, &frames, fps, looped)?;
        let _ = std::fs::remove_dir_all(&raw);

        let asset = Asset {
            id,
            created: now().as_secs(),
            prompt: format!("{} | {}", src.prompt, req.motion),
            negative: String::new(),
            style: src.style.clone(),
            mode: "animation".into(),
            model: model.name,
            seed,
            width: files.width,
            height: files.height,
            steps,
            cfg,
            image_path: files.first,
            thumb_path: files.thumb,
            pbr: Default::default(),
            mesh: Default::default(),
            sprites: files.sprites,
            transparent: true,
            source_path: None,
            tags: req.tags,
            parent_id: Some(src.id),
            refs: vec![],
            quality: None,
        };
        self.add_asset(asset.clone()).map_err(|e| format!("zapis manifestu: {e}"))?;
        guard.1 = true;
        let reply = SetReply {
            asset, secs, warnings,
            details: serde_json::json!({"method": "video", "frames": frames.len(), "frame_width": files.width, "frame_height": files.height, "columns": files.columns, "fps": fps, "loop": looped, "cutout": method, "motion": motion, "video_range": [from, to]}),
            preview: files.sheet,
        };
        Ok((reply, verdict))
    }

    /// Ten sam obiekt w kilku wersjach: skiny, poziomy ulepszeń, widoki z różnych stron.
    pub fn generate_variants(&self, req: VariantsRequest) -> Result<VariantsReply, String> {
        let src = self.get_asset(&req.asset_id).ok_or_else(|| format!("nie ma zasobu '{}'", req.asset_id))?;
        let attempts = attempts_or(req.attempts, req.seed)?;
        let mut list = req.preset.as_deref().map(preset_variants).transpose()?.unwrap_or_default();
        list.extend(req.variants.iter().filter(|v| !v.trim().is_empty()).cloned());
        if list.is_empty() || list.len() > 16 {
            return Err("podaj od 1 do 16 wariantów (variants) albo preset".into());
        }
        let transparent = req.transparent.unwrap_or(src.transparent);
        // jeden seed dla całej serii: mniej przypadkowych różnic między wariantami
        let seed = req.seed.filter(|s| *s >= 0).unwrap_or(src.seed.max(0));
        let side = |v: u32| (v.clamp(512, 1024) / 16) * 16;
        let k = 768.0 / src.width.max(src.height).max(1) as f32;
        let (w, h) = (side((src.width as f32 * k) as u32), side((src.height as f32 * k) as u32));
        let mut out = VariantsReply { items: vec![], errors: vec![] };
        let from_preset = list.len() - req.variants.iter().filter(|v| !v.trim().is_empty()).count();
        let source = transparent.then(|| self.object_of(&src, &std::env::temp_dir())).transpose()?;
        // Widoki z gotowej listy porównujemy między sobą, a nie ze źródłem: jeden z nich może być taki jak źródło.
        let mut views: Vec<RgbaImage> = vec![];
        jobs::expect(list.len() as u32);
        for (n, v) in list.into_iter().enumerate() {
            let view = is_view(&v);
            jobs::step(format!("wariant: {}", v.chars().take(80).collect::<String>()));
            let check = |_: &Asset, img: &RgbaImage| match &source {
                Some(_) if view && n < from_preset => views.iter().map(|o| quality::check_variant(o, img, true)).max_by(|a, b| a.penalty.total_cmp(&b.penalty)).unwrap_or_default(),
                Some(s) => quality::check_variant(s, img, view),
                None => Default::default(),
            };
            let stronger = |_: u32, r: &mut GenRequest| {
                r.prompt.push_str(if view { " Rotate the object, show its other side." } else { " The change must be large and clearly visible." });
            };
            let r = self.generate_checked(GenRequest {
                prompt: variant_prompt(&v, transparent),
                width: Some(w),
                height: Some(h),
                seed: Some(seed),
                model: req.model.clone(),
                transparent: Some(transparent),
                references: vec![RefImage { path: src.image_path.clone(), mode: "subject".into(), strength: 1.0 }],
                tags: req.tags.iter().cloned().chain(["variant".to_string()]).collect(),
                parent_id: Some(src.id.clone()),
                // strony widoku model nie ocenia pewnie, od tego jest porównanie rysunku
                checks: view.then(Vec::new),
                check_text: Some(v.clone()),
                ..Default::default()
            }, attempts, check, stronger);
            jobs::advance();
            match r {
                Ok(mut r) => {
                    r.asset = self.update_asset(&r.asset.id, |a| a.prompt = format!("{} | {v}", src.prompt))?;
                    r.next_step = None;
                    if view && r.asset.transparent {
                        views.extend(image::open(&r.asset.image_path).map(|i| i.to_rgba8()));
                    }
                    out.items.push(r);
                }
                // brak modelu dotyczy każdego wariantu, więc nie próbujemy dalej
                Err(e) if out.items.is_empty() || jobs::cancelled() => return Err(e),
                Err(e) => out.errors.push(format!("{v}: {e}")),
            }
        }
        Ok(out)
    }

    fn texture_for(&self, what: &str, id: &Option<String>, prompt: &Option<String>, req: &TilesetRequest, warnings: &mut Vec<String>) -> Result<(image::RgbImage, String), String> {
        let a = match (id, prompt) {
            (Some(id), _) => self.get_asset(id).ok_or_else(|| format!("nie ma zasobu '{id}'"))?,
            (None, Some(p)) if !p.trim().is_empty() => {
                let r = self.generate(GenRequest {
                    prompt: p.clone(), style: Some("texture".into()), width: Some(512), height: Some(512), seed: req.seed, model: req.model.clone(), tags: req.tags.clone(), ..Default::default()
                })?;
                warnings.extend(r.warnings);
                r.asset
            }
            _ => return Err(format!("podaj {what}_asset_id albo {what}_prompt")),
        };
        if a.transparent {
            return Err(format!("zasób '{}' jest obiektem bez tła, a {what} musi być teksturą", a.id));
        }
        let mut img = image::open(&a.image_path).map_err(|e| e.to_string())?.to_rgb8();
        // tekstura spoza stylu `texture` zwykle nie łączy się sama ze sobą
        if !a.style.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("texture")) {
            img = crate::postprocess::seamless(&img);
            warnings.push(format!("{what}: obraz nie był teksturą bezszwową, więc krawędzie zostały zmieszane"));
        }
        Ok((img, a.prompt))
    }

    /// Dwie tekstury -> 16 pasujących kafelków, arkusz, JSON i przykładowa mapa.
    pub fn generate_tileset(&self, req: TilesetRequest) -> Result<SetReply, String> {
        let kind = match req.kind.as_deref().unwrap_or("path") {
            "path" => tiles::Kind::Path,
            "terrain" => tiles::Kind::Terrain,
            o => return Err(format!("nieznany kind '{o}' (path|terrain)")),
        };
        let size = req.tile_size.unwrap_or(128);
        if !(16..=512).contains(&size) {
            return Err("tile_size: 16..512".into());
        }
        let t0 = std::time::Instant::now();
        let mut warnings = Vec::new();
        let (ground, gp) = self.texture_for("ground", &req.ground_asset_id, &req.ground_prompt, &req, &mut warnings)?;
        let (over, op) = self.texture_for("over", &req.over_asset_id, &req.over_prompt, &req, &mut warnings)?;
        let seed = req.seed.filter(|s| *s >= 0).unwrap_or(1);
        let look = tiles::Look {
            width: req.path_width.unwrap_or(0.5).clamp(0.2, 0.8),
            roughness: req.roughness.unwrap_or(0.5).clamp(0.0, 1.0),
            edge: req.edge.unwrap_or(0.3).clamp(0.0, 1.0),
            seed: seed as u32,
        };
        let set = tiles::tileset(kind, &ground, &over, size, &look);
        let seam = tiles::worst_seam(kind, &set);

        let (id, mut guard) = self.new_set_dir("tiles")?;
        let dir = guard.0.clone();
        let tiles_dir = dir.join("tiles");
        std::fs::create_dir_all(&tiles_dir).map_err(|e| e.to_string())?;
        for (i, t) in set.iter().enumerate() {
            t.save(tiles_dir.join(format!("tile_{i:02}.png"))).map_err(|e| e.to_string())?;
        }
        let (sheet_path, json_path, map_path, thumb) = (dir.join("sheet.png"), dir.join("sheet.json"), dir.join("sample_map.png"), dir.join("thumb.png"));
        tiles::sheet(&set).save(&sheet_path).map_err(|e| e.to_string())?;
        let info = tiles::describe(kind, size);
        std::fs::write(&json_path, serde_json::to_string_pretty(&info).unwrap()).map_err(|e| e.to_string())?;
        let map = image::DynamicImage::ImageRgb8(tiles::render_map(&tiles::sample_map(kind), &set));
        map.save(&map_path).map_err(|e| e.to_string())?;
        map.thumbnail(256, 256).save(&thumb).map_err(|e| e.to_string())?;
        let asset = Asset {
            id,
            created: now().as_secs(),
            prompt: format!("{gp} | {op}"),
            negative: String::new(),
            style: None,
            mode: "tileset".into(),
            model: String::new(),
            seed,
            width: size * 4,
            height: size * 4,
            steps: 0,
            cfg: 0.0,
            image_path: text(&sheet_path),
            thumb_path: text(&thumb),
            pbr: Default::default(),
            mesh: Default::default(),
            sprites: [("sheet", &sheet_path), ("json", &json_path), ("preview", &map_path), ("tiles", &tiles_dir)].map(|(k, p)| (k.to_string(), text(p))).into(),
            transparent: false,
            source_path: None,
            tags: req.tags,
            parent_id: None,
            refs: vec![],
            quality: None,
        };
        self.add_asset(asset.clone()).map_err(|e| format!("zapis manifestu: {e}"))?;
        guard.1 = true;
        Ok(SetReply { asset, secs: t0.elapsed().as_secs_f32(), warnings, details: serde_json::json!({"tiles": 16, "tile_size": size, "index_bits": info["index_bits"], "worst_seam": seam}), preview: text(&map_path) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mi(kind: &str, name: &str) -> ModelInfo {
        ModelInfo { name: name.into(), path: format!("{name}.gguf"), kind: kind.into(), size_mb: 1 }
    }

    #[test]
    fn short_walk_and_run_are_described_in_detail() {
        assert!(motion_prompt("walking in place, side view.").starts_with("walking in place, side view. Like in"));
        assert!(motion_prompt("Running").contains("legs run fast"));
        assert_eq!(motion_prompt("idle breathing"), "idle breathing");
        assert_eq!(motion_prompt("walking, legs dragging"), "walking, legs dragging");
    }

    #[test]
    fn walk_and_run_have_ready_poses() {
        let walk = preset_poses("walking in place, side view").unwrap();
        assert_eq!((walk.len(), walk.iter().filter(|p| *p == SOURCE_POSE).count()), (6, 2));
        assert!(walk.iter().all(|p| p == SOURCE_POSE || p.starts_with("walking forward, ")));
        assert_ne!(walk, preset_poses("Running!").unwrap());
        let attack = preset_poses("swinging a wooden club").unwrap();
        assert!(attack[0] == SOURCE_POSE && attack[1..].iter().all(|p| p.starts_with("swinging a wooden club, ")));
        assert!(preset_poses("casting a spell").is_none());
        assert!(pose_prompt("x", Some("bare feet.")).contains("size. The character always has bare feet. Single"));
        // "background" w poleceniu: aplikacja nie dopisuje go drugi raz
        assert!(pose_prompt("jumping.", None).contains("New pose: jumping. Keep") && pose_prompt("x", Some(" ")).contains("size. Single") && pose_prompt("x", None).contains("background"));
    }

    #[test]
    fn wan_needs_its_own_vae_and_encoder() {
        let all = [mi("vae", "ae"), mi("vae", "wan2.2_vae"), mi("text_encoder", "t5xxl_fp16"), mi("text_encoder", "umt5-xxl-encoder-Q8_0")];
        let (files, sample, steps, cfg) = wan_args(&mi("video", "Wan2.2-TI2V-5B-Q8_0"), &all).unwrap();
        assert_eq!(files[3], "wan2.2_vae.gguf");
        assert_eq!(files[5], "umt5-xxl-encoder-Q8_0.gguf");
        assert!(sample.contains(&"--flow-shift".to_string()) && steps == 20 && cfg == 6.0);
        assert_eq!(wan_args(&mi("video", "FastWan2.2-TI2V-5B"), &all).unwrap().2, 3);
        assert!(wan_args(&mi("video", "Wan2.2-TI2V-5B"), &all[..1]).is_err());
        assert!(wan_args(&mi("video", "ltx-2.3"), &all).is_err());
    }

    #[test]
    fn presets_exist() {
        assert_eq!(preset_variants("directions_8").unwrap().len(), 8);
        assert_eq!(preset_variants("upgrade_levels").unwrap().len(), 3);
        assert!(preset_variants("x").is_err());
    }
}
