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

// ---------- Job Object: zabicie workera zabija też jego potomków (sd.exe, python) ----------

pub(crate) mod job {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    struct Basic {
        per_process_time: i64,
        per_job_time: i64,
        limit_flags: u32,
        min_ws: usize,
        max_ws: usize,
        active_limit: u32,
        affinity: usize,
        priority: u32,
        scheduling: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Extended {
        basic: Basic,
        io: [u64; 6],
        process_mem: usize,
        job_mem: usize,
        peak_process: usize,
        peak_job: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *mut c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, code: u32) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
    }

    /// Zamknięcie ostatniego uchwytu (także gdy aplikacja się wywróci) zabija cały job.
    pub struct Job(usize);

    impl Job {
        /// None, gdy system odmówi (np. zagnieżdżone joby): wtedy działamy bez tej ochrony.
        pub fn new_for(process: *mut c_void) -> Option<Job> {
            unsafe {
                let h = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                if h.is_null() {
                    return None;
                }
                let mut info = Extended::default();
                info.basic.limit_flags = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                let ok = SetInformationJobObject(h, 9, &mut info as *mut _ as *mut c_void, std::mem::size_of::<Extended>() as u32) != 0
                    && AssignProcessToJobObject(h, process) != 0;
                if ok {
                    Some(Job(h as usize))
                } else {
                    CloseHandle(h);
                    None
                }
            }
        }

        pub fn terminate(&self) {
            unsafe {
                TerminateJobObject(self.0 as *mut c_void, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0 as *mut c_void);
            }
        }
    }
}

// ---------- Worker ----------

struct Worker {
    exe: PathBuf,
    child: Option<(Child, ChildStdin, mpsc::Receiver<String>, Option<job::Job>)>,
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
        let job = job::Job::new_for(std::os::windows::io::AsRawHandle::as_raw_handle(&c));
        self.child = Some((c, stdin, rx, job));
        Ok(())
    }

    fn kill(&mut self) {
        if let Some((mut c, _, _, job)) = self.child.take() {
            if let Some(j) = &job {
                j.terminate(); // także sd.exe / python pod workerem
            }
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
        let (_, stdin, rx, _) = self.child.as_mut().unwrap();
        if writeln!(stdin, "{line}").and_then(|_| stdin.flush()).is_err() {
            self.kill();
            return err("worker_crashed", "worker nie żyje; zostanie uruchomiony ponownie przy następnym zadaniu".into());
        }
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if crate::jobs::cancelled() {
                self.kill(); // razem z trwającym sd-cli albo pythonem
                return err("cancelled", crate::jobs::CANCELLED.into());
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left.min(Duration::from_millis(200))) {
                Ok(l) => match serde_json::from_str::<Response>(&l) {
                    Ok(r) if r.id == id => return r.outcome,
                    Ok(_) => continue,
                    Err(_) => {
                        if let Ok(p) = serde_json::from_str::<Progress>(&l) {
                            if p.id == id {
                                crate::jobs::inner(p.step, p.steps);
                            }
                        }
                    }
                },
                Err(mpsc::RecvTimeoutError::Timeout) if std::time::Instant::now() < deadline => {}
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
    /// animacja klatkowa albo zestaw kafelków: sheet, json, gif/preview, frames/tiles (folder)
    #[serde(default)]
    pub sprites: std::collections::BTreeMap<String, String>,
    /// obraz ma przezroczyste tło (PNG RGBA); oryginał z tłem leży w `source_path`
    #[serde(default)]
    pub transparent: bool,
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub parent_id: Option<String>,
    #[serde(default)]
    pub refs: Vec<RefImage>,
    /// wynik automatycznej kontroli jakości; brak = nie sprawdzano
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<crate::quality::Quality>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RefImage {
    pub path: String,
    /// img2img | style | canny | depth | structure | subject (ten sam obiekt; wymaga modelu FLUX.2 klein)
    #[serde(default = "default_ref_mode")]
    pub mode: String,
    #[serde(default = "default_ref_strength")]
    pub strength: f32,
}

fn default_ref_mode() -> String {
    "img2img".into()
}

fn default_ref_strength() -> f32 {
    0.6
}

#[derive(Serialize, Clone, Debug)]
pub struct ModelInfo {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub size_mb: u64,
}

impl ModelInfo {
    pub fn is_cloud(&self) -> bool {
        self.path.starts_with(crate::cloud::PREFIX)
    }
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
    /// wynik bez tła (PNG RGBA): obiekt wycinany modelem segmentacji, oryginał zostaje jako source.png
    pub transparent: Option<bool>,
    /// guidance (cfg); domyślnie 1.0 dla modeli destylowanych, 7.0 dla pozostałych (LCM-LoRA: ok. 1.5)
    pub cfg: Option<f32>,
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
    /// 1..5: ile razy ponowić z innym seedem, gdy kontrola jakości wykryje wadę (tylko z `transparent`);
    /// domyślnie 2, a przy podanym seedzie 1
    pub attempts: Option<u32>,
    /// cechy, które muszą być widoczne, po angielsku, np. "holding a wooden club"; brak = model sam wybierze je z opisu,
    /// pusta lista = bez sprawdzania zgodności
    pub checks: Option<Vec<String>>,
    /// tekst, z którego wybrać cechy, gdy `prompt` jest poleceniem edycji
    #[serde(skip)]
    pub check_text: Option<String>,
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
    /// rozdzielczość marching cubes 64..512 (domyślnie 384)
    pub resolution: Option<u32>,
    /// próg gęstości marching cubes (domyślnie 25); obniż (np. 3-10), gdy bryła wychodzi chuda lub wydrążona
    pub threshold: Option<f32>,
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
    /// PNG z czterema widokami modelu (do wglądu bez otwierania GLB)
    pub preview: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct GenReply {
    pub asset: Asset,
    pub it_per_s: Option<f32>,
    pub secs: f32,
    pub warnings: Vec<String>,
    pub next_step: Option<String>,
    /// "server" (model w pamięci) albo "cli" (+ powód powrotu do sd-cli)
    pub engine: String,
    /// metoda wycięcia tła przy `transparent` (isnet albo color-key)
    pub cutout: Option<String>,
}

pub struct Core {
    pub cfg: Config,
    pub hw: Hw,
    worker: Mutex<Worker>,
    manifest: Mutex<Store>,
    pending: AtomicUsize,
    counter: AtomicU64,
    pub jobs: crate::jobs::Jobs,
    pub assistant: crate::assistant::Assistant,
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

/// FLUX.2 klein: generuje i przerabia obrazy na podstawie wzorca (kilka obrazów referencyjnych).
pub fn is_flux2_klein(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("klein") && ["flux2", "flux-2", "flux.2", "flux_2"].iter().any(|k| n.contains(k))
}

fn is_flux2_file(name: &str) -> bool {
    ["flux2", "flux-2", "flux.2", "flux_2"].iter().any(|k| name.to_lowercase().contains(k))
}

/// VAE dla FLUX.1: dokładnie `ae`, potem inny plik, ale nigdy VAE modeli Wan ani FLUX.2 (inna liczba kanałów).
fn flux1_vae(all: &[ModelInfo]) -> Option<String> {
    let vaes: Vec<&ModelInfo> = all.iter().filter(|x| x.kind == "vae" && !is_flux2_file(&x.name) && !x.name.to_lowercase().contains("wan")).collect();
    let by = |f: &dyn Fn(&str) -> bool| vaes.iter().find(|x| f(&x.name.to_lowercase())).map(|x| x.path.clone());
    by(&|n| n == "ae").or_else(|| by(&|n| n.contains("ae"))).or_else(|| by(&|_| true))
}

fn klein_args(m: &ModelInfo, all: &[ModelInfo]) -> Result<Vec<String>, String> {
    // klein 4B czyta opis przez Qwen3 4B, klein 9B przez Qwen3 8B
    let size = if m.name.to_lowercase().contains("9b") { "8b" } else { "4b" };
    let vae = all.iter().find(|x| x.kind == "vae" && is_flux2_file(&x.name)).ok_or("FLUX.2 klein wymaga pliku flux2-vae w models\\vae (fetch-game-models.ps1)")?;
    let llm = all
        .iter()
        .find(|x| x.kind == "text_encoder" && { let n = x.name.to_lowercase(); n.contains("qwen") && !n.contains("vl") && n.contains(size) })
        .ok_or_else(|| format!("FLUX.2 klein wymaga enkodera Qwen3 {} w models\\text_encoders (fetch-game-models.ps1)", size.to_uppercase()))?;
    Ok(["--diffusion-model", &m.path, "--vae", &vae.path, "--llm", &llm.path].map(String::from).to_vec())
}

/// Heurystyka: czy opis wygląda na polski. Modele (FLUX, SD) rozumieją praktycznie tylko angielski i przy polskim
/// opisie rysują coś zupełnie innego, więc lepiej ostrzec niż milczeć. Polskie znaki albo typowe polskie słowa.
/// Liczba prób: podana (1..5) albo 2; przy podanym seedzie 1, bo wtedy chodzi o ten konkretny wynik.
pub fn attempts_or(attempts: Option<u32>, seed: Option<i64>) -> Result<u32, String> {
    match attempts {
        Some(n) if (1..=5).contains(&n) => Ok(n),
        Some(_) => Err("attempts: 1..5".into()),
        None => Ok(if seed.is_some_and(|s| s >= 0) { 1 } else { 2 }),
    }
}

pub fn looks_polish(text: &str) -> bool {
    const COMMON: [&str; 28] = [
        "drewniana", "drewniany", "skrzynka", "dom", "domek", "kot", "pies", "miecz", "zamek", "las", "woda", "czerwony", "niebieski", "zielony",
        "mały", "mała", "duży", "duża", "stary", "stara", "człowiek", "kobieta", "mężczyzna", "samochód", "drzewo", "góra", "rycerz", "smok",
    ];
    let t = text.to_lowercase();
    t.chars().any(|c| "ąćęłńóśźż".contains(c)) || t.split(|c: char| !c.is_alphabetic()).any(|w| COMMON.contains(&w))
}

/// Windows: ścieżki bez rozróżniania wielkości liter i separatorów (`D:\Gotuje` == `d:/gotuje`).
fn is_strictly_under(path: &Path, root: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let (p, r) = (norm(path), norm(root));
    p.len() > r.len() && p.starts_with(&r) && p.as_bytes()[r.len()] == b'\\'
}

struct Store {
    items: Vec<Asset>,
    stamp: Option<(std::time::SystemTime, u64)>,
}

/// Blokada między procesami: plik tworzony atomowo (`create_new`). Zapomniana blokada starsza niż 30 s jest usuwana.
pub(crate) struct FileLock(PathBuf);

impl FileLock {
    pub(crate) fn acquire(path: &Path) -> Result<FileLock, String> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(_) => return Ok(FileLock(path.to_path_buf())),
                // Windows zwraca "odmowa dostępu" (5), gdy plik jest świeżo usunięty przez inny proces (usuwanie oczekuje): to też ponawiamy
                Err(e) if matches!(e.kind(), std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied) => {
                    let stale = std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d > Duration::from_secs(30));
                    if stale {
                        let _ = std::fs::remove_file(path);
                    } else if std::time::Instant::now() > deadline {
                        return Err("manifest jest zablokowany przez inny proces".into());
                    } else {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Core {
    pub fn new(cfg: Config) -> Self {
        let hw = Hw::detect();
        let core = Core {
            worker: Mutex::new(Worker { exe: cfg.worker_exe.clone(), child: None, next_id: 0 }),
            cfg,
            hw,
            manifest: Mutex::new(Store { items: Vec::new(), stamp: None }),
            pending: AtomicUsize::new(0),
            counter: AtomicU64::new(0),
            jobs: Default::default(),
            assistant: Default::default(),
        };
        core.sweep_empty_asset_dirs();
        core
    }

    fn manifest_path(&self) -> PathBuf {
        self.cfg.data_dir.join("manifest.json")
    }

    /// Wczytuje manifest z dysku, jeśli zmienił go inny proces (GUI, agent przez stdio, serwer HTTP).
    /// Uszkodzony plik jest kopiowany obok, a nie nadpisywany pustą listą.
    /// `force`: czytaj zawsze (przy zapisie), bo czas modyfikacji ma ziarno zegara systemowego i dwa zapisy
    /// w tym samym tiku wyglądają jak brak zmiany.
    fn sync(&self, st: &mut Store, force: bool) {
        let p = self.manifest_path();
        let stamp = std::fs::metadata(&p).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        if !force && stamp == st.stamp {
            return;
        }
        st.stamp = stamp;
        match std::fs::read_to_string(&p) {
            Err(_) => st.items.clear(), // brak pliku = pusta biblioteka
            Ok(txt) => match serde_json::from_str::<Vec<Asset>>(&txt) {
                Ok(v) => st.items = v,
                Err(e) => {
                    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    let bak = self.cfg.data_dir.join(format!("manifest.json.corrupt-{stamp}"));
                    eprintln!("manifest.json jest uszkodzony ({e}); kopia: {}", bak.display());
                    let _ = std::fs::copy(&p, &bak);
                }
            },
        }
    }

    fn read<R>(&self, f: impl FnOnce(&[Asset]) -> R) -> R {
        let mut st = self.manifest.lock().unwrap();
        self.sync(&mut st, false);
        f(&st.items)
    }

    /// Zmiana manifestu: blokada pliku między procesami, świeży odczyt, zmiana, atomowy zapis.
    fn mutate<R>(&self, f: impl FnOnce(&mut Vec<Asset>) -> Result<R, String>) -> Result<R, String> {
        std::fs::create_dir_all(&self.cfg.data_dir).map_err(|e| e.to_string())?;
        let _lock = FileLock::acquire(&self.cfg.data_dir.join("manifest.lock"))?;
        let mut st = self.manifest.lock().unwrap();
        self.sync(&mut st, true);
        let r = f(&mut st.items)?;
        let tmp = self.cfg.data_dir.join("manifest.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&st.items).unwrap()).map_err(|e| e.to_string())?;
        // rename może chwilowo dostać "odmowę dostępu", gdy inny proces właśnie czyta albo skanuje plik
        let mut renamed = std::fs::rename(&tmp, self.manifest_path());
        for _ in 0..50 {
            if renamed.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            renamed = std::fs::rename(&tmp, self.manifest_path());
        }
        renamed.map_err(|e| e.to_string())?;
        st.stamp = std::fs::metadata(self.manifest_path()).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        Ok(r)
    }

    /// Puste foldery zasobów po przerwanych generacjach (np. ubita aplikacja) nie mają wpisu w manifeście.
    fn sweep_empty_asset_dirs(&self) {
        let Ok(rd) = std::fs::read_dir(self.cfg.data_dir.join("assets")) else { return };
        for e in rd.flatten() {
            let _ = std::fs::remove_dir(e.path()); // remove_dir usuwa wyłącznie puste foldery
        }
    }

    pub fn call_worker(&self, job: Job, timeout: Duration) -> Outcome {
        self.pending.fetch_add(1, Ordering::SeqCst);
        // czekanie na wolnego workera też da się przerwać
        let r = loop {
            match self.worker.try_lock() {
                Ok(mut w) => break w.call(job, timeout),
                Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner().call(job, timeout),
                Err(std::sync::TryLockError::WouldBlock) if crate::jobs::cancelled() => break Outcome::Error { kind: "cancelled".into(), message: crate::jobs::CANCELLED.into() },
                Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(30)),
            }
        };
        self.pending.fetch_sub(1, Ordering::SeqCst);
        r
    }

    pub fn list_models(&self) -> Vec<ModelInfo> {
        let mut v = Vec::new();
        for (dir, kind, exts) in [
            ("checkpoints", "checkpoint", &["safetensors", "gguf", "ckpt"][..]),
            ("video", "video", &["safetensors", "gguf"][..]),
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
        if crate::cloud::Account::load(&self.cfg.cloudflare_file).is_some() {
            v.push(ModelInfo { name: crate::cloud::IMAGE_NAME.into(), path: format!("{}{}", crate::cloud::PREFIX, crate::cloud::IMAGE_MODEL), kind: "checkpoint".into(), size_mb: 0 });
        }
        // model przez API na końcu: gdy ten sam jest na dysku, pierwszeństwo ma lokalny
        v.sort_by(|a, b| (&a.kind, a.is_cloud(), &a.name).cmp(&(&b.kind, b.is_cloud(), &b.name)));
        v
    }

    pub fn capabilities(&self) -> Value {
        let models = self.list_models();
        let count = |k: &str| models.iter().filter(|m| m.kind == k).count();
        json!({
            "hardware": self.hw,
            "sd_exe": self.hw.sd_exe(&self.cfg.bin_dir).map(|p| p.to_string_lossy().into_owned()),
            "worker_exe_exists": self.cfg.worker_exe.is_file(),
            "animation_ready": self.animation_ready(),
            "model3d_ready": self.model3d_ready(),
            // kto sprawdza zgodność z opisem i układa plan gry: local, cloudflare albo null
            "assistant": crate::assistant::Assistant::engine(&self.cfg),
            "cloudflare_api": models.iter().any(|m| m.is_cloud()),
            // zużycie dzisiaj i limit, na którym program sam się zatrzyma (darmowy przydział to 10 000)
            "cloudflare_usage": crate::cloud::Account::load(&self.cfg.cloudflare_file).map(|a| json!({"used": a.used_today().round(), "limit": a.limit()})),
            "jobs_active": self.jobs.list().iter().filter(|j| matches!(j.status, crate::jobs::Status::Queued | crate::jobs::Status::Running)).count(),
            "sd_server": { "enabled": self.cfg.use_sd_server, "available": self.sd_server_available(), "idle_unload_secs": self.cfg.sd_server_idle_secs },
            "queue_pending": self.pending.load(Ordering::SeqCst),
            "assets_in_manifest": self.read(|m| m.len()),
            "models": { "checkpoints": count("checkpoint"), "loras": count("lora"), "video": count("video"), "subject_reference": models.iter().filter(|m| m.kind == "checkpoint" && is_flux2_klein(&m.name)).count() },
            "models_dir": self.cfg.models_dir,
            "styles": self.styles().iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
        })
    }

    pub fn search(&self, query: &str, tag: Option<&str>, style: Option<&str>, limit: usize) -> Vec<Asset> {
        let words: Vec<String> = query.to_lowercase().split_whitespace().map(String::from).collect();
        let mut v: Vec<Asset> = self.read(|m| m.to_vec()).into_iter()
            .filter(|a| {
                let hay = format!("{} {} {}", a.prompt, a.tags.join(" "), a.style.clone().unwrap_or_default()).to_lowercase();
                words.iter().all(|w| hay.contains(w))
                    && tag.map_or(true, |t| a.tags.iter().any(|x| x.eq_ignore_ascii_case(t)))
                    && style.map_or(true, |s| a.style.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(s)))
            })
            .collect();
        v.sort_by(|a, b| b.created.cmp(&a.created));
        v.truncate(limit);
        v
    }

    pub fn assets(&self) -> Vec<Asset> {
        let mut v = self.read(|m| m.to_vec());
        v.sort_by(|a, b| b.created.cmp(&a.created));
        v
    }

    /// Usuwa sam wpis z manifestu, pliki zostają.
    pub fn delete_asset_entry(&self, id: &str) -> Result<(), String> {
        self.mutate(|m| {
            m.retain(|a| a.id != id);
            Ok(())
        })
    }

    /// Usuwa zasób z manifestu i jego folder (tylko wewnątrz data/assets).
    pub fn delete_asset(&self, id: &str) -> Result<(), String> {
        let a = self.mutate(|m| {
            let pos = m.iter().position(|a| a.id == id).ok_or_else(|| format!("nie ma zasobu '{id}'"))?;
            Ok(m.remove(pos))
        })?;
        let root = self.cfg.data_dir.join("assets");
        // animacja trzyma obraz w podfolderze, więc najpierw folder o nazwie id
        let own = root.join(&a.id);
        if let Some(dir) = if own.is_dir() { Some(own.as_path()) } else { Path::new(&a.image_path).parent() } {
            if is_strictly_under(dir, &root) {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
        Ok(())
    }

    pub fn add_asset(&self, a: Asset) -> Result<(), String> {
        self.mutate(|m| {
            m.push(a);
            Ok(())
        })
    }

    /// Argumenty modelu dla sd.cpp. .gguf = diffusion-model (Flux) z towarzyszami z vae/ i text_encoders/.
    pub(crate) fn model_args(&self, m: &ModelInfo) -> Result<Vec<String>, String> {
        if is_flux2_klein(&m.name) {
            return klein_args(m, &self.list_models());
        }
        if !m.path.to_lowercase().ends_with(".gguf") {
            return Ok(vec!["-m".into(), m.path.clone()]);
        }
        let all = self.list_models();
        let find = |kind: &str, needle: &str| all.iter().find(|x| x.kind == kind && x.name.to_lowercase().contains(needle)).map(|x| x.path.clone());
        let vae = flux1_vae(&all).ok_or("model .gguf wymaga VAE w models\\vae")?;
        let clip = find("text_encoder", "clip_l").ok_or("model .gguf wymaga clip_l w models\\text_encoders")?;
        // "umt5" (enkoder modeli wideo Wan) też zawiera "t5", a do FLUX.1 nie pasuje
        let t5 = all.iter().find(|x| x.kind == "text_encoder" && { let n = x.name.to_lowercase(); n.contains("t5") && !n.contains("umt5") }).map(|x| x.path.clone()).ok_or("model .gguf wymaga t5xxl w models\\text_encoders")?;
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
        self.read(|m| m.iter().find(|a| a.id == id).cloned())
    }

    pub(crate) fn update_asset(&self, id: &str, f: impl FnOnce(&mut Asset)) -> Result<Asset, String> {
        self.mutate(|m| {
            let a = m.iter_mut().find(|a| a.id == id).ok_or_else(|| format!("nie ma zasobu '{id}'"))?;
            f(a);
            Ok(a.clone())
        })
    }

    /// ops: seamless -> pbr -> alpha (kolejność wymuszona; PBR liczone z wersji bezszwowej, jeśli powstała).
    pub fn process(&self, id: &str, ops: &[String], tolerance: f32) -> Result<(Asset, Vec<String>), String> {
        use crate::postprocess as pp;
        let asset = self.get_asset(id).ok_or_else(|| format!("nie ma zasobu '{id}'"))?;
        if ops.is_empty() || ops.iter().any(|o| !["seamless", "pbr", "alpha"].contains(&o.as_str())) {
            return Err("operations: niepusta lista z: seamless, pbr, alpha".into());
        }
        if asset.transparent && ops.iter().any(|o| o == "alpha" || o == "seamless") {
            return Err("zasób ma już przezroczyste tło: alpha jest zbędne, a seamless nie dotyczy pojedynczych obiektów".into());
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
        let side = src.width.max(src.height) as u64 * 4u64.pow(repeats);
        if side > 8192 {
            return Err(format!("wynik miałby {side} px po dłuższym boku (limit 8192); użyj repeats=1 albo mniejszego zasobu"));
        }
        let new_id = format!("{}u{:x}", src.id, self.counter.fetch_add(1, Ordering::SeqCst));
        let out_dir = self.cfg.data_dir.join("assets").join(&new_id);
        let out = out_dir.join("image_upscaled.png");
        std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
        // ESRGAN powiększa tylko RGB: dla zasobu z przezroczystością podajemy RGB, a alfę skalujemy osobno
        let upscale_input = if src.transparent {
            let rgb_in = out_dir.join("_rgb_in.png");
            image::open(&src.image_path).map_err(|e| e.to_string())?.to_rgb8().save(&rgb_in).map_err(|e| e.to_string())?;
            rgb_in.to_string_lossy().into_owned()
        } else {
            src.image_path.clone()
        };
        let job = Job::Upscale(UpscaleJob {
            sd_exe: sd_exe.to_string_lossy().into_owned(),
            model_path: m.path.clone(),
            input: upscale_input.clone(),
            output: out.to_string_lossy().into_owned(),
            repeats,
            timeout_secs: 600,
        });
        let secs = match self.call_worker(job, Duration::from_secs(660)) {
            Outcome::Done { secs, .. } => secs,
            Outcome::Error { kind, message } => return Err(format!("[{kind}] {message}")),
            _ => return Err("nieoczekiwana odpowiedź workera".into()),
        };
        if src.transparent {
            let up = image::open(&out).map_err(|e| format!("wynik nie jest poprawnym obrazem: {e}"))?.to_rgb8();
            let alpha = image::open(&src.image_path).map_err(|e| e.to_string())?.to_rgba8();
            crate::postprocess::apply_alpha_resized(&up, &alpha).save(&out).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_file(out_dir.join("_rgb_in.png"));
        }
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
            mesh: Default::default(),
            sprites: Default::default(),
            source_path: None,
            parent_id: Some(src.id.clone()),
            ..src
        };
        self.add_asset(asset.clone()).map_err(|e| format!("zapis manifestu: {e}"))?;
        Ok(GenReply { asset, it_per_s: None, secs, warnings: vec![], next_step: None, engine: "cli".into(), cutout: None })
    }

    /// Czy obok sd-cli leży sd-server (wszystkie warianty z wydania go zawierają).
    pub fn sd_server_available(&self) -> bool {
        self.hw.sd_exe(&self.cfg.bin_dir).is_some_and(|p| p.with_file_name("sd-server.exe").is_file())
    }

    /// Wycina obiekt z tła: model segmentacji (ISNet, CPU) gdy jest zainstalowany, inaczej kolor tła + zalewanie od krawędzi
    /// (działa tylko dla jednolitego tła). Zwraca obraz RGBA i nazwę metody.
    pub fn cutout_rgba(&self, rgb: &image::RgbImage, workdir: &Path, tolerance: f32) -> (image::RgbaImage, String) {
        let (python, _, _, _) = self.model3d_paths();
        let script = self.cfg.three_d_dir.join("cutout.py");
        let model = self.cfg.three_d_dir.join("models").join("isnet-general-use.onnx");
        if python.is_file() && script.is_file() && model.is_file() {
            let (inp, out) = (workdir.join("_cut_in.png"), workdir.join("_cut_out.png"));
            if rgb.save(&inp).is_ok() {
                let job = Job::Cutout(CutoutJob {
                    python: python.to_string_lossy().into_owned(),
                    script: script.to_string_lossy().into_owned(),
                    model: model.to_string_lossy().into_owned(),
                    input: inp.to_string_lossy().into_owned(),
                    output: out.to_string_lossy().into_owned(),
                    timeout_secs: 180,
                });
                let done = matches!(self.call_worker(job, Duration::from_secs(200)), Outcome::Done { .. });
                let res = if done { image::open(&out).ok().map(|i| i.to_rgba8()) } else { None };
                let _ = std::fs::remove_file(&inp);
                let _ = std::fs::remove_file(&out);
                if let Some(rgba) = res {
                    return (rgba, "isnet".into());
                }
            }
        }
        let mut cut = crate::postprocess::remove_background(rgb, tolerance, true);
        crate::postprocess::clean_alpha(&mut cut, 2);
        (cut, "color-key (tylko jednolite tło; zainstaluj setup-3d.ps1 dla modelu segmentacji)".into())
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
                    transparent: Some(true),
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

        // zasób z przezroczystym tłem ma już maskę; inny obraz wycinamy tą samą metodą co `transparent`
        let mut cut = if asset.transparent {
            image::open(&asset.image_path).map_err(|e| e.to_string())?.to_rgba8()
        } else {
            let rgb = image::open(&asset.image_path).map_err(|e| e.to_string())?.to_rgb8();
            self.cutout_rgba(&rgb, &dir, req.alpha_tolerance.unwrap_or(40.0)).0
        };
        crate::postprocess::clean_alpha(&mut cut, 2);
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
            mc_resolution: req.resolution.unwrap_or(384).clamp(64, 512),
            faces: req.faces.unwrap_or(20000),
            texture_res: match req.texture_res.unwrap_or(1024) { 0 => 0, n => n.clamp(256, 4096) },
            threshold: req.threshold.map(|t| t.clamp(0.5, 100.0)),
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
        // Arkusz z czterema widokami: agent AI (MCP) widzi wynik bez otwierania pliku; błąd renderu nie psuje generacji
        let preview = crate::preview::load_glb(&glb.to_string_lossy())
            .map(|m| crate::preview::contact_sheet(&m, 320, false))
            .ok()
            .and_then(|sheet| {
                let p = out_dir.join("preview.png");
                sheet.save(&p).ok().map(|_| p.to_string_lossy().into_owned())
            });
        if let Some(p) = &preview {
            asset = self.update_asset(&asset.id, |a| {
                a.mesh.insert("preview".into(), p.clone());
            })?;
        }
        Ok(Model3dReply { asset, stats, secs, preview })
    }

    /// Generacja z kontrolą jakości: obiekt bez tła, który wyszedł ucięty albo podwójny, jest robiony ponownie.
    pub fn generate(&self, req: GenRequest) -> Result<GenReply, String> {
        let attempts = attempts_or(req.attempts, req.seed)?;
        crate::jobs::expect(1);
        crate::jobs::step(req.prompt.chars().take(80).collect::<String>());
        let r = self.generate_checked(req, attempts, |_, _| Default::default(), |_, _| ())?;
        crate::jobs::advance();
        Ok(r)
    }

    /// `check` dokłada własne wymagania, `adjust` zmienia zlecenie przed kolejną próbą (numer od 1).
    pub(crate) fn generate_checked(
        &self,
        req: GenRequest,
        attempts: u32,
        check: impl Fn(&Asset, &image::RgbaImage) -> crate::quality::Verdict,
        adjust: impl Fn(u32, &mut GenRequest),
    ) -> Result<GenReply, String> {
        use crate::quality;
        let mut secs = 0.0;
        // Cechy z opisu wybieramy raz, przy pierwszej próbie. Awaria modelu sprawdzającego nie może zepsuć generacji.
        let (claims, trouble) = (std::cell::OnceCell::<Vec<String>>::new(), std::cell::RefCell::new(None::<String>));
        let describe = |img: &image::RgbaImage| -> quality::Verdict {
            let mut v = quality::Verdict::default();
            if crate::assistant::Assistant::engine(&self.cfg).is_none() || trouble.borrow().is_some() || crate::jobs::cancelled() {
                return v;
            }
            let run = || -> Result<Vec<String>, String> {
                let claims = match claims.get() {
                    Some(c) => c,
                    None => {
                        let c = match &req.checks {
                            Some(c) => c.iter().map(|c| c.trim().to_string()).filter(|c| !c.is_empty()).collect(),
                            None => self.assistant.claims(&self.cfg, req.check_text.as_deref().unwrap_or(&req.prompt))?,
                        };
                        claims.get_or_init(|| c)
                    }
                };
                if claims.is_empty() { Ok(vec![]) } else { Ok(self.assistant.look(&self.cfg, img, claims)?.missing) }
            };
            match run() {
                Ok(missing) => missing.iter().for_each(|m| v.add(format!("obraz nie zgadza się z opisem, brakuje: {m}"), 1.0)),
                Err(e) => *trouble.borrow_mut() = Some(e),
            }
            v
        };
        let run = |i: u32| {
            let mut r = req.clone();
            if i > 0 {
                r.seed = r.seed.filter(|s| *s >= 0).map(|s| quality::seed_for(s, i));
                adjust(i, &mut r);
            }
            let out = self.generate_once(r)?;
            secs += out.secs;
            let mut v = quality::Verdict::default();
            if out.asset.transparent {
                let img = image::open(&out.asset.image_path).map_err(|e| e.to_string())?.to_rgba8();
                v = quality::check_object(&img).join(check(&out.asset, &img)).join(describe(&img));
            } else if req.transparent == Some(true) && !out.warnings.is_empty() && !req.style.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("texture")) {
                v.add("nie udało się wyciąć tła".into(), 5.0);
            } else {
                v = describe(&image::open(&out.asset.image_path).map_err(|e| e.to_string())?.to_rgba8());
            }
            Ok((out, v))
        };
        let (mut out, mut q) = quality::best_of(attempts, run, |r: GenReply| {
            let _ = self.delete_asset(&r.asset.id);
        })?;
        out.secs = secs;
        if let Some(e) = trouble.take() {
            out.warnings.push(format!("nie sprawdzono zgodności z opisem: {e}"));
        } else {
            q.checked = claims.into_inner().unwrap_or_default();
        }
        if req.transparent == Some(true) || !q.checked.is_empty() {
            out.warnings.extend(q.issues.iter().map(|i| format!("kontrola jakości (prób: {}): {i}", q.attempts)));
            out.asset = self.update_asset(&out.asset.id, |a| a.quality = Some(q))?;
        }
        Ok(out)
    }

    fn generate_once(&self, req: GenRequest) -> Result<GenReply, String> {
        if req.prompt.trim().is_empty() {
            return Err("prompt jest pusty".into());
        }
        crate::jobs::check()?;
        let mut warnings = Vec::new();
        let mut references = req.references.clone();
        // "subject" (ten sam obiekt) to osobny mechanizm modeli edycyjnych, nie obraz startowy
        let (subject, others): (Vec<_>, Vec<_>) = references.into_iter().partition(|r| r.mode == "subject");
        references = others;
        if let Some(r) = subject.iter().find(|r| !Path::new(&r.path).is_file()) {
            return Err(format!("obraz referencyjny nie istnieje: {}", r.path));
        }

        let models = self.list_models();
        let checkpoints: Vec<&ModelInfo> = models.iter().filter(|m| m.kind == "checkpoint").collect();
        let model = match &req.model {
            Some(n) => checkpoints.iter().find(|m| m.name.eq_ignore_ascii_case(n)).copied().ok_or_else(|| {
                format!("nie ma modelu '{n}'; dostępne: {:?}", checkpoints.iter().map(|m| &m.name).collect::<Vec<_>>())
            })?,
            None if !subject.is_empty() => checkpoints.iter().find(|m| is_flux2_klein(&m.name)).copied().ok_or_else(|| {
                format!("zachowanie tego samego obiektu wymaga modelu FLUX.2 klein w {} (uruchom fetch-game-models.ps1)", self.cfg.models_dir.join("checkpoints").display())
            })?,
            // klein służy do wariantów: jego dodanie nie zmienia modelu domyślnego
            None => checkpoints
                .iter()
                .find(|m| !is_flux2_klein(&m.name))
                .or(checkpoints.first())
                .copied()
                .ok_or_else(|| {
                    format!(
                        "brak modeli w {} (patrz README). Aplikacja bierze pliki z katalogu domowego {}: uruchom dist\\truchan.exe albo ustaw zmienną TRUCHAN_HOME",
                        self.cfg.models_dir.join("checkpoints").display(),
                        self.cfg.models_dir.parent().unwrap_or(&self.cfg.models_dir).display()
                    )
                })?,
        };
        let cloud = if model.is_cloud() { crate::cloud::Account::load(&self.cfg.cloudflare_file) } else { None };
        let sd_exe = self
            .hw
            .sd_exe(&self.cfg.bin_dir)
            .or(cloud.is_some().then(PathBuf::new))
            .ok_or_else(|| {
                format!(
                    "brak sd.exe w {} (uruchom fetch-binaries.ps1; katalog domowy aplikacji: {})",
                    self.cfg.bin_dir.display(),
                    self.cfg.bin_dir.parent().unwrap_or(&self.cfg.bin_dir).display()
                )
            })?;

        let requested = req.mode.as_deref().unwrap_or("auto");
        let mode = match requested {
            "auto" | "draft" => "draft",
            "final" => "final",
            o => return Err(format!("nieznany mode '{o}' (auto|draft|final)")),
        };
        if !subject.is_empty() && !is_flux2_klein(&model.name) {
            return Err(format!("model '{}' nie obsługuje referencji 'subject'; użyj FLUX.2 klein", model.name));
        }
        let lname = model.name.to_lowercase();
        let klein = is_flux2_klein(&model.name) && !lname.contains("base");
        let distilled = ["schnell", "turbo", "lightning", "lcm", "hyper"].iter().any(|k| lname.contains(k)) || klein;
        let sd15 = ["sd15", "sd-1", "v1-5", "sd1.5", "sd_1"].iter().any(|k| lname.contains(k));
        let side = match (mode, sd15) {
            ("draft", _) => 512,
            ("final", true) => 768, // SD 1.5 powyżej ~768 px zaczyna powielać obiekty
            _ => 1024,
        };
        let (w, h) = (req.width.unwrap_or(side), req.height.unwrap_or(side));
        if w % 8 != 0 || h % 8 != 0 || !(64..=4096).contains(&w) || !(64..=4096).contains(&h) {
            return Err("width/height muszą być wielokrotnością 8 w zakresie 64..4096".into());
        }
        if let Some(k) = req.hires_scale {
            let (hw_, hh_) = ((w as f32 * k).round() as u32, (h as f32 * k).round() as u32);
            if !(1.0 < k && k <= 4.0) || hw_.max(hh_) > 4096 || hw_ % 8 != 0 || hh_ % 8 != 0 {
                return Err("hires_scale: liczba > 1 i <= 4; wynik musi być wielokrotnością 8 i nie większy niż 4096 px".into());
            }
        }
        let steps = req.steps.unwrap_or(match (distilled, mode) {
            (true, _) => 4,
            (false, "draft") => 12,
            _ => 25,
        });
        let cfg = req.cfg.unwrap_or(if distilled { 1.0 } else { 7.0 }).clamp(0.0, 30.0);
        if looks_polish(&req.prompt) {
            warnings.push("prompt wygląda na polski: modele (FLUX, SD) rozumieją najlepiej angielski i przy polskim opisie często rysują coś zupełnie innego. Przetłumacz opis na angielski (np. 'a small wooden box').".into());
        }
        if cfg <= 1.0 && req.negative.as_deref().is_some_and(|n| !n.trim().is_empty()) {
            warnings.push("negatywny prompt jest ignorowany przy cfg 1.0 (modele destylowane, np. FLUX schnell). Opisz to, czego nie chcesz, w głównym prompcie albo użyj modelu z cfg > 1 (np. SD 1.5 lub SDXL) i parametru cfg.".into());
        }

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
            if references.is_empty() && subject.is_empty() {
                if let Some(r) = &st.reference_image {
                    references.push(RefImage { path: r.clone(), mode: "style".into(), strength: 0.3 });
                }
            }
        }

        let mut transparent = req.transparent.unwrap_or(false);
        if transparent && req.style.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("texture")) {
            warnings.push("transparent pominięte dla stylu texture (tekstura wypełnia cały kadr)".into());
            transparent = false;
        }
        if transparent && !prompt.to_lowercase().contains("background") {
            // wycinanie działa najlepiej na wyraźnie oddzielonym obiekcie
            prompt.push_str(", isolated on a plain white background, no shadow, no floor");
        }

        // Brakująca LoRA jest po cichu pomijana przez sd (CLI i serwer): użytkownik ma o tym wiedzieć.
        {
            let lora_dir = self.cfg.models_dir.join("loras");
            for (name, _) in common::parse_lora_tags(&prompt).1 {
                if common::find_lora_file(&lora_dir, &name).is_none() {
                    warnings.push(format!("LoRA '{name}' nie istnieje w {}: pominięta", lora_dir.display()));
                }
            }
        }

        let mut seed = match req.seed {
            Some(s) if s >= 0 => s,
            // brak lub ujemny seed: losujemy sami, żeby w manifeście został powtarzalny seed (sd losowałby po cichu)
            _ => std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos() as i64 % 2_000_000_000,
        };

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
                    if model.path.to_lowercase().ends_with(".gguf") || cloud.is_some() {
                        return Err("ControlNet działa tylko z checkpointami SD 1.5/SDXL (.safetensors), nie z FLUX; podaj parametr model".into());
                    }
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
        // model nie zna przezroczystości: wzorzec bez tła dostaje białe tło
        let mut ref_images = Vec::new();
        for (i, r) in subject.iter().enumerate() {
            let img = image::open(&r.path).map_err(|e| format!("{}: {e}", r.path))?;
            if img.color().has_alpha() {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let p = dir.join(format!("reference_{i}.png"));
                crate::sprites::flatten(&img.to_rgba8(), [255; 3]).save(&p).map_err(|e| e.to_string())?;
                ref_images.push(p.to_string_lossy().into_owned());
            } else {
                ref_images.push(r.path.clone());
            }
        }
        let lora_dir = self.cfg.models_dir.join("loras");
        let tileable = req.tileable.unwrap_or_else(|| req.style.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("texture")));

        let outcome = if let Some(account) = cloud {
            if req.hires_scale.is_some() {
                return Err("hires_scale nie działa przez API; podaj większe width/height (do 1920)".into());
            }
            if let Some(i) = init_image {
                warnings.push("API nie zna siły zmian (strength): obraz posłużył jako wzorzec obiektu".into());
                ref_images.push(i);
            }
            let t = std::time::Instant::now();
            let saved = account.image(&common::parse_lora_tags(&prompt).0, w, h, seed, &ref_images).and_then(|(img, used)| {
                seed = used;
                // API nie robi tekstur bez szwów samo
                let img = if tileable { crate::postprocess::seamless(&img) } else { img };
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                img.save(&image_path).map_err(|e| e.to_string())
            });
            match saved {
                Ok(()) => Outcome::Done { out_path: String::new(), secs: t.elapsed().as_secs_f32(), it_per_s: None, engine: "cloudflare".into() },
                Err(message) => Outcome::Error { kind: "api".into(), message },
            }
        } else {
            self.call_worker(Job::Gen(GenJob {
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
                ref_images,
                lora_dir: lora_dir.is_dir().then(|| lora_dir.to_string_lossy().into_owned()),
                out_path: image_path.to_string_lossy().into_owned(),
                timeout_secs: 900,
                control_net: control.as_ref().map(|c| c.0.clone()),
                control_image: control.as_ref().map(|c| c.1.clone()),
                control_strength: control.as_ref().map_or(0.0, |c| c.2),
                control_type: control.as_ref().and_then(|c| c.3.clone()),
                use_server: self.cfg.use_sd_server,
                server_idle_secs: self.cfg.sd_server_idle_secs,
                hires_scale: req.hires_scale,
                hires_strength: req.hires_strength.unwrap_or(0.4).clamp(0.05, 1.0),
                tileable,
                ..Default::default()
            }), Duration::from_secs(960))
        };
        let (secs, it_per_s, engine) = match outcome {
            Outcome::Done { secs, it_per_s, engine, .. } => (secs, it_per_s, engine),
            Outcome::Error { kind, message } => {
                let _ = std::fs::remove_dir_all(&dir); // zostałby w nim sam obraz wzorcowy
                return Err(format!("[{kind}] {message}"));
            }
            _ => return Err("nieoczekiwana odpowiedź workera".into()),
        };

        // Weryfikacja i miniatura; uszkodzony PNG to błąd, nie sukces.
        let mut img = image::open(&image_path).map_err(|e| format!("wynik nie jest poprawnym obrazem: {e}"))?;

        // Bez tła: oryginał zostaje jako source.png, a image.png dostaje kanał alfa. Nieudane wycięcie nie psuje
        // generacji: zostaje obraz z tłem i ostrzeżenie.
        let (mut has_alpha, mut source_path, mut cutout) = (false, None, None);
        if transparent {
            let (rgba, method) = self.cutout_rgba(&img.to_rgb8(), &dir, 40.0);
            let fg = rgba.pixels().filter(|p| p.0[3] > 8).count() as f32 / (rgba.width() * rgba.height()) as f32;
            if (0.005..=0.97).contains(&fg) {
                let source = dir.join("source.png");
                std::fs::rename(&image_path, &source).map_err(|e| e.to_string())?;
                rgba.save(&image_path).map_err(|e| e.to_string())?;
                img = image::DynamicImage::ImageRgba8(rgba);
                (has_alpha, source_path, cutout) = (true, Some(source.to_string_lossy().into_owned()), Some(method));
            } else {
                warnings.push(format!("nie udało się wyciąć tła (obiekt zajmuje {:.0}% kadru, metoda {method}); zostawiono obraz z tłem. Spróbuj prompta z jednym obiektem lub innego seeda", fg * 100.0));
            }
        }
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
            sprites: Default::default(),
            transparent: has_alpha,
            source_path,
            tags: req.tags,
            parent_id: req.parent_id,
            refs: subject.into_iter().chain(references).collect(),
            quality: None,
        };
        self.add_asset(asset.clone()).map_err(|e| format!("zapis manifestu: {e}"))?;
        let next_step = (requested == "auto").then(|| {
            format!(
                "To szkic. Jeśli pasuje: (a) upscale_asset id={0} (ESRGAN 4x, ta sama kompozycja), albo (b) generate_asset z tym samym promptem i seed={seed}, mode=final, width/height jak szkic i hires_scale=2 (dopracowanie w 2x większej rozdzielczości z zachowaniem kompozycji; parent_id={0}). Samo mode=final z innym rozmiarem zmieni kompozycję. Jeśli szkic nie pasuje, zmień prompt lub seed.",
                asset.id
            )
        });
        Ok(GenReply { asset, it_per_s, secs, warnings, next_step, engine, cutout })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("truchan-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn asset(id: &str) -> Asset {
        Asset {
            id: id.into(), created: 1, prompt: "p".into(), negative: String::new(), style: None, mode: "draft".into(), model: "m".into(),
            seed: 1, width: 8, height: 8, steps: 1, cfg: 1.0, image_path: String::new(), thumb_path: String::new(),
            pbr: Default::default(), mesh: Default::default(), sprites: Default::default(), transparent: false, source_path: None, tags: vec![], parent_id: None, refs: vec![], quality: None,
        }
    }

    #[test]
    fn two_processes_do_not_lose_assets() {
        let dir = tmp("concurrent");
        let cfg = Config::default_for(&dir);
        let (a, b) = (std::sync::Arc::new(Core::new(cfg.clone())), std::sync::Arc::new(Core::new(cfg)));
        let hs: Vec<_> = (0..8)
            .map(|t| {
                let c = if t % 2 == 0 { a.clone() } else { b.clone() };
                std::thread::spawn(move || (0..10).for_each(|i| c.add_asset(asset(&format!("t{t}-{i}"))).unwrap()))
            })
            .collect();
        hs.into_iter().for_each(|h| h.join().unwrap());
        assert_eq!(a.assets().len(), 80);
        assert_eq!(b.assets().len(), 80, "drugi proces widzi zapisy pierwszego");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn mi(kind: &str, name: &str) -> ModelInfo {
        ModelInfo { name: name.into(), path: format!("{name}.x"), kind: kind.into(), size_mb: 1 }
    }

    #[test]
    fn companion_files_of_different_models_are_not_mixed_up() {
        let all = [mi("vae", "ae"), mi("vae", "flux2-vae"), mi("vae", "wan2.2_vae"), mi("text_encoder", "qwen_3_4b"), mi("text_encoder", "umt5-xxl")];
        assert_eq!(flux1_vae(&all).as_deref(), Some("ae.x"));
        assert_eq!(flux1_vae(&all[1..]), None, "VAE innych modeli nie pasuje do FLUX.1");
        let a = klein_args(&mi("checkpoint", "flux-2-klein-4b-Q8_0"), &all).unwrap();
        assert_eq!(a, ["--diffusion-model", "flux-2-klein-4b-Q8_0.x", "--vae", "flux2-vae.x", "--llm", "qwen_3_4b.x"]);
        let small = [mi("vae", "flux2-vae"), mi("text_encoder", "Qwen3-4B-Q4_K_M")];
        assert!(klein_args(&mi("checkpoint", "flux-2-klein-4b-Q4_0"), &small).is_ok(), "mniejsze pliki z -Small");
        assert!(klein_args(&mi("checkpoint", "flux-2-klein-9b"), &all).is_err(), "9B potrzebuje Qwen3 8B");
        assert!(is_flux2_klein("FLUX.2-klein-4B") && !is_flux2_klein("flux1-schnell-Q4") && !is_flux2_klein("flux-3-image-klein"));
    }

    #[test]
    fn polish_prompts_are_detected_but_english_ones_are_not() {
        assert!(looks_polish("Drewniana skrzynka mała"), "z polskimi znakami");
        assert!(looks_polish("drewniana skrzynka"), "bez polskich znaków, ale typowe słowa");
        assert!(looks_polish("Zielony Smok nad jeziorem"));
        assert!(!looks_polish("a small wooden box"));
        assert!(!looks_polish("mossy cobblestone ground, top-down view"));
        assert!(!looks_polish("a man in a domed hall"), "'dom' jako część słowa nie liczy się");
        assert!(!looks_polish(""));
    }

    #[test]
    fn windows_path_comparison_ignores_case_and_separators() {
        let root = Path::new(r"D:\gotuje\proj\data\assets");
        assert!(is_strictly_under(Path::new(r"D:\Gotuje\proj\data\assets\a1"), root));
        assert!(is_strictly_under(Path::new("d:/gotuje/proj/data/assets/a1"), root));
        assert!(!is_strictly_under(root, root), "sam katalog główny nie jest 'pod' sobą");
        assert!(!is_strictly_under(Path::new(r"D:\gotuje\proj\data\assets2\a1"), root), "prefiks nazwy to nie podkatalog");
        assert!(!is_strictly_under(Path::new(r"D:\inne\a1"), root));
    }

    #[test]
    fn corrupt_manifest_is_backed_up_not_silently_erased() {
        let home = tmp("corrupt");
        let cfg = Config::default_for(&home);
        let dir = cfg.data_dir.clone();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("manifest.json"), "{ to nie jest json").unwrap();
        let c = Core::new(cfg);
        assert!(c.assets().is_empty());
        let backups = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("manifest.json.corrupt")).count();
        assert_eq!(backups, 1, "uszkodzony plik trafia do kopii");
        c.add_asset(asset("x")).unwrap();
        assert_eq!(c.assets().len(), 1);
        let _ = std::fs::remove_dir_all(&home);
    }
}
