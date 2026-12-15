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
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum Job {
    Ping,
    Gen(GenJob),
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Request {
    pub id: u64,
    pub job: Job,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum Outcome {
    Pong,
    Done { out_path: String, secs: f32, it_per_s: Option<f32> },
    /// kind: oom | timeout | sd_failed | no_output | panic | protocol
    Error { kind: String, message: String },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Response {
    pub id: u64,
    pub outcome: Outcome,
}
