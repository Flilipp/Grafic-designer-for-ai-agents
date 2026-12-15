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

const STYLES: &[(&str, &str, &str)] = &[
    ("realistic", "photorealistic, highly detailed, natural lighting, sharp focus", "cartoon, painting, lowres, blurry, watermark, text"),
    ("fantasy", "fantasy art, epic, painterly, dramatic lighting, highly detailed", "lowres, blurry, watermark, text, photo"),
    ("texture", "seamless texture, flat even lighting, top-down view, high detail material", "perspective, shadows, objects, text, border, vignette"),
    ("concept", "game concept art, clean silhouette, detailed, professional illustration", "lowres, blurry, watermark, text"),
];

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
            ("upscale", "upscale", &["param"][..]),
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
            "queue_pending": self.pending.load(Ordering::SeqCst),
            "assets_in_manifest": self.manifest.lock().unwrap().len(),
            "models": { "checkpoints": count("checkpoint"), "loras": count("lora") },
            "models_dir": self.cfg.models_dir,
            "styles": STYLES.iter().map(|s| s.0).collect::<Vec<_>>(),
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

    pub fn generate(&self, req: GenRequest) -> Result<GenReply, String> {
        if req.prompt.trim().is_empty() {
            return Err("prompt jest pusty".into());
        }
        let mut warnings = Vec::new();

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
        let steps = req.steps.unwrap_or(match (distilled, mode) {
            (true, _) => 4,
            (false, "draft") => 12,
            _ => 25,
        });
        let cfg = if distilled { 1.0 } else { 7.0 };

        let (mut prompt, mut negative) = (req.prompt.clone(), req.negative.clone().unwrap_or_default());
        if let Some(s) = &req.style {
            let (_, kw, neg) = STYLES.iter().find(|x| x.0.eq_ignore_ascii_case(s)).ok_or_else(|| {
                format!("nieznany styl '{s}'; dostępne: {:?}", STYLES.iter().map(|x| x.0).collect::<Vec<_>>())
            })?;
            prompt = format!("{prompt}, {kw}");
            negative = if negative.is_empty() { neg.to_string() } else { format!("{negative}, {neg}") };
        }

        let seed = req.seed.unwrap_or_else(|| {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos() as i64 % 2_000_000_000
        });

        let (mut init_image, mut strength) = (None, 0.75f32);
        if req.references.len() > 1 {
            warnings.push("użyto tylko pierwszego obrazu referencyjnego (sd.cpp przyjmuje jeden obraz wejściowy)".into());
        }
        if let Some(r) = req.references.first() {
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
                o => return Err(format!("tryb referencji '{o}' nie jest jeszcze zaimplementowany (Etap 2: ControlNet)")),
            }
            init_image = Some(r.path.clone());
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
        });
        let (secs, it_per_s) = match self.call_worker(job, Duration::from_secs(960)) {
            Outcome::Done { secs, it_per_s, .. } => (secs, it_per_s),
            Outcome::Error { kind, message } => return Err(format!("[{kind}] {message}")),
            Outcome::Pong => return Err("nieoczekiwana odpowiedź workera".into()),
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
            width: w,
            height: h,
            steps,
            cfg,
            image_path: image_path.to_string_lossy().into_owned(),
            thumb_path: thumb_path.to_string_lossy().into_owned(),
            pbr: Default::default(),
            tags: req.tags,
            parent_id: req.parent_id,
            refs: req.references,
        };
        self.add_asset(asset.clone()).map_err(|e| format!("zapis manifestu: {e}"))?;
        let next_step = (requested == "auto").then(|| {
            format!(
                "To szkic. Jeśli pasuje, wywołaj generate_asset z mode=final, tym samym promptem i seed={seed} (parent_id={}). Jeśli nie, zmień prompt lub seed.",
                asset.id
            )
        });
        Ok(GenReply { asset, it_per_s, secs, warnings, next_step })
    }
}
