//! Wspólny rdzeń dla GUI, MCP i testów: worker, manifest, modele, generowanie.
use crate::{config::Config, hw::Hw};
use common::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

// ---------- Worker ----------

struct Worker {
    exe: PathBuf,
    child: Option<(Child, ChildStdin, mpsc::Receiver<String>)>,
    next_id: u64,
}

impl Worker {
    fn start(&mut self) -> Result<(), String> {
        let mut c = Command::new(&self.exe)
            .creation_flags(0x0800_0000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("nie można uruchomić workera {}: {e}", self.exe.display()))?;
        let stdin = c.stdin.take().unwrap();
        let out = c.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        self.child = Some((c, stdin, rx));
        Ok(())
    }

    fn kill(&mut self) {
        if let Some((mut c, _, _)) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn call(&mut self, job: Job, timeout: Duration) -> Outcome {
        let err = |k: &str, m: String| Outcome::Error { kind: k.into(), message: m };
        if self.child.is_none() {
            if let Err(e) = self.start() {
                return err("worker_unavailable", e);
            }
        }
        self.next_id += 1;
        let id = self.next_id;
        let line = serde_json::to_string(&Request { id, job }).unwrap();
        let (_, stdin, rx) = self.child.as_mut().unwrap();
        if writeln!(stdin, "{line}").and_then(|_| stdin.flush()).is_err() {
            self.kill();
            return err("worker_crashed", "worker nie żyje; zostanie uruchomiony ponownie przy następnym zadaniu".into());
        }
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left) {
                Ok(l) => match serde_json::from_str::<Response>(&l) {
                    Ok(r) if r.id == id => return r.outcome,
                    _ => continue,
                },
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.kill();
                    return err("timeout", "worker nie odpowiedział w czasie i został zrestartowany".into());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.kill();
                    return err("worker_crashed", "worker zakończył pracę w trakcie zadania".into());
                }
            }
        }
    }
}

// ---------- Manifest ----------

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Asset {
    pub id: String,
    pub created: u64,
    pub prompt: String,
    pub negative: String,
    pub style: Option<String>,
    pub mode: String,
    pub model: String,
    pub seed: i64,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub cfg: f32,
    pub image_path: String,
    pub thumb_path: String,
    #[serde(default)]
    pub pbr: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub mesh: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub parent_id: Option<String>,
    #[serde(default)]
    pub refs: Vec<RefImage>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RefImage {
    pub path: String,
    /// img2img | style  (structure/canny/depth: Etap 2)
    pub mode: String,
    pub strength: f32,
}

#[derive(Serialize, Clone, Debug)]
pub struct ModelInfo {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub size_mb: u64,
}

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct GenRequest {
    pub prompt: String,
    pub negative: Option<String>,
    pub mode: Option<String>,
    pub style: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub seed: Option<i64>,
    pub steps: Option<u32>,
    pub model: Option<String>,
    pub references: Vec<RefImage>,
    pub tags: Vec<String>,
    pub parent_id: Option<String>,
    /// natywnie kafelkowalny wynik (--circular); domyślnie włączone dla stylu `texture`
    pub tileable: Option<bool>,
    /// 1.0 < k <= 4: po wygenerowaniu w width x height dopracowuje obraz w k razy większej rozdzielczości (--hires)
    pub hires_scale: Option<f32>,
    /// 0..1: im niżej, tym wierniejsze szkicowi (domyślnie 0.4)
    pub hires_strength: Option<f32>,
}

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Model3dRequest {
    /// opis obiektu (generuje obraz referencyjny) albo asset_id istniejącego obrazu
    pub prompt: Option<String>,
    pub asset_id: Option<String>,
    pub seed: Option<i64>,
    pub model: Option<String>,
    /// docelowa liczba trójkątów (domyślnie 20000, 0 = bez redukcji)
    pub faces: Option<u32>,
    /// rozdzielczość marching cubes 64..512 (domyślnie 256)
    pub resolution: Option<u32>,
    /// rozdzielczość tekstury 256..4096 (domyślnie 1024); 0 = kolory wierzchołków zamiast tekstury
    pub texture_res: Option<u32>,
    /// tolerancja wycinania tła (domyślnie 40; cienie neutralne i jasne są usuwane osobno)
    pub alpha_tolerance: Option<f32>,
    pub tags: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Model3dReply {
    pub asset: Asset,
    pub stats: Value,
    pub secs: f32,
}

#[derive(Serialize, Clone, Debug)]
pub struct GenReply {
    pub asset: Asset,
    pub it_per_s: Option<f32>,
    pub secs: f32,
    pub warnings: Vec<String>,
    pub next_step: Option<String>,
}

pub struct Core {
    pub cfg: Config,
    pub hw: Hw,
    worker: Mutex<Worker>,
    manifest: Mutex<Vec<Asset>>,
    pending: AtomicUsize,
    counter: AtomicU64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LoraRef {
    pub name: String,
    pub weight: f32,
}

/// Profil stylu projektu: spójna estetyka kolejnych zasobów. Pliki `data/styles/<nazwa>.json` nadpisują wbudowane.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct StylePreset {
    pub name: String,
    pub keywords: String,
    #[serde(default)]
    pub negative: String,
    #[serde(default)]
    pub loras: Vec<LoraRef>,
    /// opcjonalny obraz stylu: używany jako referencja (img2img, niska siła), gdy wywołanie nie podaje własnej
    #[serde(default)]
    pub reference_image: Option<String>,
}

fn builtin_styles() -> Vec<StylePreset> {
    [
        ("realistic", "photorealistic, highly detailed, natural lighting, sharp focus", "cartoon, painting, lowres, blurry, watermark, text"),
        ("fantasy", "fantasy art, epic, painterly, dramatic lighting, highly detailed", "lowres, blurry, watermark, text, photo"),
        ("texture", "seamless texture, flat even lighting, top-down view, high detail material", "perspective, shadows, objects, text, border, vignette"),
        ("concept", "game concept art, clean silhouette, detailed, professional illustration", "lowres, blurry, watermark, text"),
    ]
    .map(|(n, k, neg)| StylePreset { name: n.into(), keywords: k.into(), negative: neg.into(), loras: vec![], reference_image: None })
    .to_vec()
}

impl Core {
    pub fn new(cfg: Config) -> Self {
        let hw = Hw::detect();
        let manifest = std::fs::read_to_string(cfg.data_dir.join("manifest.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Core {
            worker: Mutex::new(Worker { exe: cfg.worker_exe.clone(), child: None, next_id: 0 }),
            cfg,
            hw,
            manifest: Mutex::new(manifest),
            pending: AtomicUsize::new(0),
            counter: AtomicU64::new(0),
        }
    }

    pub fn call_worker(&self, job: Job, timeout: Duration) -> Outcome {
        self.pending.fetch_add(1, Ordering::SeqCst);
        let r = self.worker.lock().unwrap().call(job, timeout);
        self.pending.fetch_sub(1, Ordering::SeqCst);
        r
    }

    pub fn list_models(&self) -> Vec<ModelInfo> {
        let mut v = Vec::new();
        for (dir, kind, exts) in [
            ("checkpoints", "checkpoint", &["safetensors", "gguf", "ckpt"][..]),
            ("loras", "lora", &["safetensors"][..]),
            ("vae", "vae", &["safetensors", "gguf"][..]),
            ("text_encoders", "text_encoder", &["safetensors", "gguf"][..]),
            ("controlnet", "controlnet", &["safetensors", "gguf"][..]),
            ("upscale", "upscale", &["pth", "safetensors", "gguf"][..]),
        ] {
            let Ok(rd) = std::fs::read_dir(self.cfg.models_dir.join(dir)) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
                if exts.contains(&ext.as_str()) {
                    v.push(ModelInfo {
                        name: p.file_stem().unwrap().to_string_lossy().into_owned(),
                        path: p.to_string_lossy().into_owned(),
                        kind: kind.into(),
                        size_mb: e.metadata().map(|m| m.len() / 1024 / 1024).unwrap_or(0),
                    });
                }
            }
        }
        v.sort_by(|a, b| (&a.kind, &a.name).cmp(&(&b.kind, &b.name)));
        v
    }

    pub fn capabilities(&self) -> Value {
        let models = self.list_models();
        let count = |k: &str| models.iter().filter(|m| m.kind == k).count();
        json!({
            "hardware": self.hw,
            "sd_exe": self.hw.sd_exe(&self.cfg.bin_dir).map(|p| p.to_string_lossy().into_owned()),
            "worker_exe_exists": self.cfg.worker_exe.is_file(),
            "model3d_ready": self.model3d_ready(),
            "queue_pending": self.pending.load(Ordering::SeqCst),
            "assets_in_manifest": self.manifest.lock().unwrap().len(),
            "models": { "checkpoints": count("checkpoint"), "loras": count("lora") },
            "models_dir": self.cfg.models_dir,
            "styles": self.styles().iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
        })
    }

    pub fn search(&self, query: &str, tag: Option<&str>, style: Option<&str>, limit: usize) -> Vec<Asset> {
        let words: Vec<String> = query.to_lowercase().split_whitespace().map(String::from).collect();
        let mut v: Vec<Asset> = self
            .manifest
            .lock()
            .unwrap()
            .iter()
            .filter(|a| {
                let hay = format!("{} {} {}", a.prompt, a.tags.join(" "), a.style.clone().unwrap_or_default()).to_lowercase();
                words.iter().all(|w| hay.contains(w))
                    && tag.map_or(true, |t| a.tags.iter().any(|x| x.eq_ignore_ascii_case(t)))
                    && style.map_or(true, |s| a.style.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(s)))
            })
            .cloned()
            .collect();
        v.sort_by(|a, b| b.created.cmp(&a.created));
        v.truncate(limit);
        v
    }

    pub fn assets(&self) -> Vec<Asset> {
        let mut v = self.manifest.lock().unwrap().clone();
        v.sort_by(|a, b| b.created.cmp(&a.created));
        v
    }

    fn save_manifest(&self, m: &[Asset]) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.cfg.data_dir)?;
        let tmp = self.cfg.data_dir.join("manifest.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(m).unwrap())?;
        std::fs::rename(tmp, self.cfg.data_dir.join("manifest.json"))
    }

    pub fn add_asset(&self, a: Asset) -> std::io::Result<()> {
        let mut m = self.manifest.lock().unwrap();
        m.push(a);
        self.save_manifest(&m)
    }

    /// Argumenty modelu dla sd.cpp. .gguf = diffusion-model (Flux) z towarzyszami z vae/ i text_encoders/.
    fn model_args(&self, m: &ModelInfo) -> Result<Vec<String>, String> {
        if !m.path.to_lowercase().ends_with(".gguf") {
            return Ok(vec!["-m".into(), m.path.clone()]);
        }
        let all = self.list_models();
        let find = |kind: &str, needle: &str| all.iter().find(|x| x.kind == kind && x.name.to_lowercase().contains(needle)).map(|x| x.path.clone());
        let vae = find("vae", "ae").or_else(|| find("vae", "")).ok_or("model .gguf wymaga VAE w models\\vae")?;
        let clip = find("text_encoder", "clip_l").ok_or("model .gguf wymaga clip_l w models\\text_encoders")?;
        let t5 = find("text_encoder", "t5").ok_or("model .gguf wymaga t5xxl w models\\text_encoders")?;
        Ok(["--diffusion-model", &m.path, "--vae", &vae, "--clip_l", &clip, "--t5xxl", &t5].map(String::from).to_vec())
    }

    pub fn styles(&self) -> Vec<StylePreset> {
        let mut v = builtin_styles();
        if let Ok(rd) = std::fs::read_dir(self.cfg.data_dir.join("styles")) {
            for e in rd.flatten() {
                if let Some(p) = std::fs::read_to_string(e.path()).ok().and_then(|t| serde_json::from_str::<StylePreset>(&t).ok()) {
                    v.retain(|x| !x.name.eq_ignore_ascii_case(&p.name));
                    v.push(p);
                }
            }
        }
        v
    }

    pub fn save_style(&self, p: &StylePreset) -> Result<(), String> {
        // nazwa trafia do nazwy pliku: tylko bezpieczne znaki
        if p.name.is_empty() || !p.name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
            return Err("nazwa stylu: tylko litery, cyfry, '-' i '_'".into());
        }
        let dir = self.cfg.data_dir.join("styles");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(format!("{}.json", p.name)), serde_json::to_string_pretty(p).unwrap()).map_err(|e| e.to_string())
    }

    pub fn get_asset(&self, id: &str) -> Option<Asset> {
        self.manifest.lock().unwrap().iter().find(|a| a.id == id).cloned()
    }

    fn update_asset(&self, id: &str, f: impl FnOnce(&mut Asset)) -> Result<Asset, String> {
        let mut m = self.manifest.lock().unwrap();
        let a = m.iter_mut().find(|a| a.id == id).ok_or_else(|| format!("nie ma zasobu '{id}'"))?;
        f(a);
        let a = a.clone();
        self.save_manifest(&m).map_err(|e| e.to_string())?;
        Ok(a)
    }

    /// ops: seamless -> pbr -> alpha (kolejność wymuszona; PBR liczone z wersji bezszwowej, jeśli powstała).
    pub fn process(&self, id: &str, ops: &[String], tolerance: f32) -> Result<(Asset, Vec<String>), String> {
        use crate::postprocess as pp;
        let asset = self.get_asset(id).ok_or_else(|| format!("nie ma zasobu '{id}'"))?;
        if ops.is_empty() || ops.iter().any(|o| !["seamless", "pbr", "alpha"].contains(&o.as_str())) {
            return Err("operations: niepusta lista z: seamless, pbr, alpha".into());
        }
        let dir = Path::new(&asset.image_path).parent().unwrap().to_path_buf();
        let mut cur = image::open(&asset.image_path).map_err(|e| e.to_string())?.to_rgb8();
        let mut made: Vec<(String, String)> = Vec::new();
        let mut save = |key: &str, file: &str, img: image::DynamicImage| -> Result<(), String> {
            let p = dir.join(file);
            img.save(&p).map_err(|e| e.to_string())?;
            made.push((key.into(), p.to_string_lossy().into_owned()));
            Ok(())
        };
        if ops.iter().any(|o| o == "seamless") {
            cur = pp::seamless(&cur);
            save("seamless", "seamless.png", cur.clone().into())?;
        }
        if ops.iter().any(|o| o == "pbr") {
            let h = pp::height_map(&cur);
            save("height", "height.png", h.clone().into())?;
            save("normal", "normal.png", pp::normal_map(&h, 2.0).into())?;
            save("roughness", "roughness.png", pp::roughness_map(&cur).into())?;
        }
        if ops.iter().any(|o| o == "alpha") {
            save("alpha", "alpha.png", pp::remove_background(&cur, tolerance, false).into())?;
        }
        let files = made.iter().map(|m| m.1.clone()).collect();
        let a = self.update_asset(id, |a| a.pbr.extend(made))?;
        Ok((a, files))
    }

    /// Real-ESRGAN przez `sd -M upscale` (backend jak przy generowaniu). Wynik to nowy zasób z parent_id.
    pub fn upscale(&self, id: &str, model: Option<&str>, repeats: u32) -> Result<GenReply, String> {
        if !(1..=2).contains(&repeats) {
            return Err("repeats: 1 (4x) lub 2 (16x)".into());
        }
        let src = self.get_asset(id).ok_or_else(|| format!("nie ma zasobu '{id}'"))?;
        let models = self.list_models();
        let ups: Vec<&ModelInfo> = models.iter().filter(|m| m.kind == "upscale").collect();
        let m = match model {
            Some(n) => ups.iter().find(|m| m.name.eq_ignore_ascii_case(n)).copied(),
            None => ups.first().copied(),
        }
        .ok_or_else(|| format!("brak modelu ESRGAN w {}\\upscale (np. RealESRGAN_x4plus.pth)", self.cfg.models_dir.display()))?;
        let sd_exe = self.hw.sd_exe(&self.cfg.bin_dir).ok_or("brak sd.exe (uruchom fetch-binaries.ps1)")?;
        let new_id = format!("{}u", src.id);
        let out_dir = self.cfg.data_dir.join("assets").join(&new_id);
        let out = out_dir.join("image_upscaled.png");
        std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
        let job = Job::Upscale(UpscaleJob {
            sd_exe: sd_exe.to_string_lossy().into_owned(),
            model_path: m.path.clone(),
            input: src.image_path.clone(),
            output: out.to_string_lossy().into_owned(),
            repeats,
            timeout_secs: 600,
        });
        let secs = match self.call_worker(job, Duration::from_secs(660)) {
            Outcome::Done { secs, .. } => secs,
            Outcome::Error { kind, message } => return Err(format!("[{kind}] {message}")),
            _ => return Err("nieoczekiwana odpowiedź workera".into()),
        };
        let img = image::open(&out).map_err(|e| format!("wynik nie jest poprawnym obrazem: {e}"))?;
        let thumb = out_dir.join("thumb.png");
        img.thumbnail(256, 256).save(&thumb).map_err(|e| e.to_string())?;
        let asset = Asset {
            id: new_id,
            created: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(),
            mode: "upscaled".into(),
            width: img.width(),
            height: img.height(),
            image_path: out.to_string_lossy().into_owned(),
            thumb_path: thumb.to_string_lossy().into_owned(),
            pbr: Default::default(),
            parent_id: Some(src.id.clone()),
            ..src
        };
        self.add_asset(asset.clone()).map_err(|e| format!("zapis manifestu: {e}"))?;
        Ok(GenReply { asset, it_per_s: None, secs, warnings: vec![], next_step: None })
    }

    fn model3d_paths(&self) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let d = &self.cfg.three_d_dir;
        (d.join("venv").join("Scripts").join("python.exe"), d.join("tripo_run.py"), d.join("TripoSR"), d.join("hf"))
    }

    pub fn model3d_ready(&self) -> bool {
        let (py, script, repo, _) = self.model3d_paths();
        py.is_file() && script.is_file() && repo.is_dir()
    }

    /// Tekst lub obraz -> obiekt z przezroczystym tłem -> siatka 3D (GLB + OBJ, kolory wierzchołków).
    pub fn generate_model_3d(&self, req: Model3dRequest) -> Result<Model3dReply, String> {
        if !self.model3d_ready() {
            return Err(format!("brak środowiska 3D w {} (uruchom setup-3d.ps1)", self.cfg.three_d_dir.display()));
        }
        let mut asset = match (&req.asset_id, &req.prompt) {
            (Some(id), _) => self.get_asset(id).ok_or_else(|| format!("nie ma zasobu '{id}'"))?,
            (None, Some(p)) if !p.trim().is_empty() => {
                let mut tags = req.tags.clone();
                tags.push("model3d".into());
                self.generate(GenRequest {
                    prompt: format!("{p}, single object, centered, isolated on a plain pure white background, no shadow, no floor, evenly lit, 3d render, game asset"),
                    negative: Some("multiple objects, text, watermark, ground, floor, cast shadow, cropped, busy background".into()),
                    mode: Some("draft".into()),
                    width: Some(768),
                    height: Some(768),
                    seed: req.seed,
                    model: req.model.clone(),
                    tags,
                    ..Default::default()
                })?
                .asset
            }
            _ => return Err("podaj prompt albo asset_id".into()),
        };
        let dir = Path::new(&asset.image_path).parent().unwrap().to_path_buf();

        let rgb = image::open(&asset.image_path).map_err(|e| e.to_string())?.to_rgb8();
        let cut = crate::postprocess::remove_background(&rgb, req.alpha_tolerance.unwrap_or(40.0), true);
        let fg = cut.pixels().filter(|p| p.0[3] > 8).count() as f32 / (cut.width() * cut.height()) as f32;
        if !(0.02..=0.9).contains(&fg) {
            return Err(format!("nie udało się wyciąć obiektu (obiekt zajmuje {:.0}% obrazu); tło musi być jednolite, spróbuj innego seeda lub alpha_tolerance", fg * 100.0));
        }
        let cutout = dir.join("cutout.png");
        cut.save(&cutout).map_err(|e| e.to_string())?;

        let (python, script, repo, hf) = self.model3d_paths();
        let out_dir = dir.join("mesh");
        let job = Job::Mesh3d(Mesh3dJob {
            python: python.to_string_lossy().into_owned(),
            script: script.to_string_lossy().into_owned(),
            repo: repo.to_string_lossy().into_owned(),
            hf_home: hf.to_string_lossy().into_owned(),
            input: cutout.to_string_lossy().into_owned(),
            out_dir: out_dir.to_string_lossy().into_owned(),
            mc_resolution: req.resolution.unwrap_or(256).clamp(64, 512),
            faces: req.faces.unwrap_or(20000),
            texture_res: match req.texture_res.unwrap_or(1024) { 0 => 0, n => n.clamp(256, 4096) },
            timeout_secs: 900,
        });
        let (stats, secs) = match self.call_worker(job, Duration::from_secs(960)) {
            Outcome::Mesh { stats, secs, .. } => (serde_json::from_str::<Value>(&stats).map_err(|e| e.to_string())?, secs),
            Outcome::Error { kind, message } => return Err(format!("[{kind}] {message}")),
            _ => return Err("nieoczekiwana odpowiedź workera".into()),
        };
        let (glb, obj) = (out_dir.join("model.glb"), out_dir.join("model.obj"));
        asset = self.update_asset(&asset.id, |a| {
            a.mesh.insert("glb".into(), glb.to_string_lossy().into_owned());
            a.mesh.insert("obj".into(), obj.to_string_lossy().into_owned());
            a.mesh.insert("cutout".into(), cutout.to_string_lossy().into_owned());
            if out_dir.join("texture.png").is_file() {
                a.mesh.insert("texture".into(), out_dir.join("texture.png").to_string_lossy().into_owned());
            }
        })?;
        Ok(Model3dReply { asset, stats, secs })
    }

    pub fn generate(&self, req: GenRequest) -> Result<GenReply, String> {
        if req.prompt.trim().is_empty() {
            return Err("prompt jest pusty".into());
        }
        let mut warnings = Vec::new();
        let mut references = req.references.clone();

        let models = self.list_models();
        let checkpoints: Vec<&ModelInfo> = models.iter().filter(|m| m.kind == "checkpoint").collect();
        let model = match &req.model {
            Some(n) => checkpoints.iter().find(|m| m.name.eq_ignore_ascii_case(n)).copied().ok_or_else(|| {
                format!("nie ma modelu '{n}'; dostępne: {:?}", checkpoints.iter().map(|m| &m.name).collect::<Vec<_>>())
            })?,
            None => checkpoints
                .first()
                .copied()
                .ok_or_else(|| format!("brak modeli w {}\\checkpoints (patrz README)", self.cfg.models_dir.display()))?,
        };
        let sd_exe = self
            .hw
            .sd_exe(&self.cfg.bin_dir)
            .ok_or_else(|| format!("brak sd.exe w {} (uruchom fetch-binaries.ps1)", self.cfg.bin_dir.display()))?;

        let requested = req.mode.as_deref().unwrap_or("auto");
        let mode = match requested {
            "auto" | "draft" => "draft",
            "final" => "final",
            o => return Err(format!("nieznany mode '{o}' (auto|draft|final)")),
        };
        let lname = model.name.to_lowercase();
        let distilled = ["schnell", "turbo", "lightning", "lcm", "hyper"].iter().any(|k| lname.contains(k));
        let side = if mode == "draft" { 512 } else { 1024 };
        let (w, h) = (req.width.unwrap_or(side), req.height.unwrap_or(side));
        if w % 8 != 0 || h % 8 != 0 || !(64..=4096).contains(&w) || !(64..=4096).contains(&h) {
            return Err("width/height muszą być wielokrotnością 8 w zakresie 64..4096".into());
        }
        if let Some(k) = req.hires_scale {
            if !(1.0 < k && k <= 4.0) || ((w as f32 * k) as u32).max((h as f32 * k) as u32) > 4096 {
                return Err("hires_scale: liczba > 1 i <= 4, wynik nie większy niż 4096 px".into());
            }
        }
        let steps = req.steps.unwrap_or(match (distilled, mode) {
            (true, _) => 4,
            (false, "draft") => 12,
            _ => 25,
        });
        let cfg = if distilled { 1.0 } else { 7.0 };

        let (mut prompt, mut negative) = (req.prompt.clone(), req.negative.clone().unwrap_or_default());
        if let Some(s) = &req.style {
            let styles = self.styles();
            let st = styles.iter().find(|x| x.name.eq_ignore_ascii_case(s)).ok_or_else(|| {
                format!("nieznany styl '{s}'; dostępne: {:?}", styles.iter().map(|x| &x.name).collect::<Vec<_>>())
            })?;
            prompt = format!("{prompt}, {}", st.keywords);
            for l in &st.loras {
                prompt.push_str(&format!(" <lora:{}:{}>", l.name, l.weight));
            }
            negative = match (negative.is_empty(), st.negative.is_empty()) {
                (_, true) => negative,
                (true, false) => st.negative.clone(),
                (false, false) => format!("{negative}, {}", st.negative),
            };
            if references.is_empty() {
                if let Some(r) = &st.reference_image {
                    references.push(RefImage { path: r.clone(), mode: "style".into(), strength: 0.3 });
                }
            }
        }

        let seed = req.seed.unwrap_or_else(|| {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos() as i64 % 2_000_000_000
        });

        let (mut init_image, mut strength) = (None, 0.75f32);
        let mut control: Option<(String, String, f32, Option<String>)> = None;
        if references.len() > 1 {
            warnings.push("użyto tylko pierwszego obrazu referencyjnego (sd.cpp przyjmuje jeden obraz wejściowy)".into());
        }
        if let Some(r) = references.first() {
            if !Path::new(&r.path).is_file() {
                return Err(format!("obraz referencyjny nie istnieje: {}", r.path));
            }
            strength = r.strength.clamp(0.0, 1.0);
            match r.mode.as_str() {
                "img2img" => {}
                "style" => {
                    strength = strength.min(0.35);
                    warnings.push("IP-Adapter nie jest wspierany przez sd.cpp: tryb 'style' wykonano jako img2img o niskiej sile".into());
                }
                "canny" | "depth" | "structure" => {
                    let want = if r.mode == "structure" { "" } else { r.mode.as_str() };
                    let cn = models.iter().find(|m| m.kind == "controlnet" && m.name.to_lowercase().contains(want)).ok_or_else(|| {
                        format!("brak modelu ControlNet '{want}' w {}\\controlnet", self.cfg.models_dir.display())
                    })?;
                    control = Some((cn.path.clone(), r.path.clone(), r.strength, (r.mode != "structure").then(|| r.mode.clone())));
                }
                o => return Err(format!("nieznany tryb referencji '{o}' (img2img|style|canny|depth|structure)")),
            }
            if control.is_none() {
                init_image = Some(r.path.clone());
            }
        }

        let id = format!(
            "a{:x}{:02x}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis(),
            self.counter.fetch_add(1, Ordering::SeqCst) % 256
        );
        let dir = self.cfg.data_dir.join("assets").join(&id);
        let image_path = dir.join("image.png");
        let lora_dir = self.cfg.models_dir.join("loras");

        let job = Job::Gen(GenJob {
            sd_exe: sd_exe.to_string_lossy().into_owned(),
            model_args: self.model_args(model)?,
            profile_args: self.hw.profile_args(),
            prompt: prompt.clone(),
            negative: negative.clone(),
            width: w,
            height: h,
            steps,
            cfg,
            seed,
            init_image,
            strength,
            lora_dir: lora_dir.is_dir().then(|| lora_dir.to_string_lossy().into_owned()),
            out_path: image_path.to_string_lossy().into_owned(),
            timeout_secs: 900,
            control_net: control.as_ref().map(|c| c.0.clone()),
            control_image: control.as_ref().map(|c| c.1.clone()),
            control_strength: control.as_ref().map_or(0.0, |c| c.2),
            control_type: control.as_ref().and_then(|c| c.3.clone()),
            hires_scale: req.hires_scale,
            hires_strength: req.hires_strength.unwrap_or(0.4).clamp(0.05, 1.0),
            tileable: req.tileable.unwrap_or_else(|| req.style.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("texture"))),
            ..Default::default()
        });
        let (secs, it_per_s) = match self.call_worker(job, Duration::from_secs(960)) {
            Outcome::Done { secs, it_per_s, .. } => (secs, it_per_s),
            Outcome::Error { kind, message } => return Err(format!("[{kind}] {message}")),
            _ => return Err("nieoczekiwana odpowiedź workera".into()),
        };

        // Weryfikacja i miniatura; uszkodzony PNG to błąd, nie sukces.
        let img = image::open(&image_path).map_err(|e| format!("wynik nie jest poprawnym obrazem: {e}"))?;
        let thumb_path = dir.join("thumb.png");
        img.thumbnail(256, 256).save(&thumb_path).map_err(|e| e.to_string())?;

        let asset = Asset {
            id,
            created: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(),
            prompt: req.prompt,
            negative,
            style: req.style,
            mode: mode.into(),
            model: model.name.clone(),
            seed,
            width: img.width(),
            height: img.height(),
            steps,
            cfg,
            image_path: image_path.to_string_lossy().into_owned(),
            thumb_path: thumb_path.to_string_lossy().into_owned(),
            pbr: Default::default(),
            mesh: Default::default(),
            tags: req.tags,
            parent_id: req.parent_id,
            refs: references,
        };
        self.add_asset(asset.clone()).map_err(|e| format!("zapis manifestu: {e}"))?;
        let next_step = (requested == "auto").then(|| {
            format!(
                "To szkic. Jeśli pasuje: (a) upscale_asset id={0} (ESRGAN 4x, ta sama kompozycja), albo (b) generate_asset z tym samym promptem i seed={seed}, mode=final, width/height jak szkic i hires_scale=2 (dopracowanie w 2x większej rozdzielczości z zachowaniem kompozycji; parent_id={0}). Samo mode=final z innym rozmiarem zmieni kompozycję. Jeśli szkic nie pasuje, zmień prompt lub seed.",
                asset.id
            )
        });
        Ok(GenReply { asset, it_per_s, secs, warnings, next_step })
    }
}
