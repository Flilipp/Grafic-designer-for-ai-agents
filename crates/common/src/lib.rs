//! Protokół app <-> worker: jedna linia JSON na wiadomość (stdin/stdout workera).
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct GenJob {
    pub sd_exe: String,
    /// np. ["-m", ścieżka] albo ["--diffusion-model", ..., "--vae", ..., "--clip_l", ..., "--t5xxl", ...]
    pub model_args: Vec<String>,
    /// flagi z profilu sprzętowego (--vae-tiling, --offload-to-cpu...)
    pub profile_args: Vec<String>,
    pub prompt: String,
    pub negative: String,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub cfg: f32,
    pub seed: i64,
    pub init_image: Option<String>,
    pub strength: f32,
    pub lora_dir: Option<String>,
    pub out_path: String,
    pub timeout_secs: u64,
    /// ControlNet (opcjonalnie): model, gotowy obraz sterujący (mapa krawędzi/głębi), siła, typ (--control-type)
    pub control_net: Option<String>,
    pub control_image: Option<String>,
    pub control_strength: f32,
    pub control_type: Option<String>,
    /// --circular: natywnie kafelkowalny wynik
    pub tileable: bool,
    /// --hires: drugi przebieg w większej rozdzielczości (zachowuje kompozycję szkicu)
    pub hires_scale: Option<f32>,
    pub hires_strength: f32,
    /// używaj działającego sd-server (model ładowany raz) zamiast uruchamiać sd-cli przy każdym obrazie
    pub use_server: bool,
    /// po tylu sekundach bezczynności serwer zwalnia wagi z VRAM/RAM (proces zostaje)
    pub server_idle_secs: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct UpscaleJob {
    /// ten sam sd-cli, tryb `-M upscale` (ESRGAN na tym samym backendzie co generowanie, czyli CUDA)
    pub sd_exe: String,
    pub model_path: String,
    pub input: String,
    pub output: String,
    pub repeats: u32,
    pub timeout_secs: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Mesh3dJob {
    /// python z venv (CUDA), skrypt tools/tripo_run.py i klon TripoSR
    pub python: String,
    pub script: String,
    pub repo: String,
    pub hf_home: String,
    /// PNG RGBA (obiekt na przezroczystym tle)
    pub input: String,
    pub out_dir: String,
    pub mc_resolution: u32,
    /// 0 = bez redukcji trójkątów
    pub faces: u32,
    /// rozdzielczość tekstury; 0 = kolory wierzchołków
    pub texture_res: u32,
    pub timeout_secs: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum Job {
    Ping,
    Gen(GenJob),
    Upscale(UpscaleJob),
    Mesh3d(Mesh3dJob),
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Request {
    pub id: u64,
    pub job: Job,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum Outcome {
    Pong,
    /// engine: "server" (sd-server, model w pamięci) albo "cli" (+ powód powrotu do sd-cli)
    Done { out_path: String, secs: f32, it_per_s: Option<f32>, #[serde(default)] engine: String },
    /// stats = JSON z linii `RESULT ...` skryptu 3D
    Mesh { out_dir: String, stats: String, secs: f32 },
    /// kind: oom | timeout | sd_failed | no_output | panic | protocol
    Error { kind: String, message: String },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Response {
    pub id: u64,
    pub outcome: Outcome,
}
