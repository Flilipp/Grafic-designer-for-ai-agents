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
    /// obrazy wzorcowe dla modeli edycyjnych (FLUX.2 klein): `-r` w sd-cli, `ref_images` w sd-server
    pub ref_images: Vec<String>,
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

/// Krótkie wideo z obrazu startowego (`sd-cli -M vid_gen`), zapisane jako kolejne klatki PNG.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct AnimateJob {
    pub sd_exe: String,
    pub model_args: Vec<String>,
    pub profile_args: Vec<String>,
    /// flagi próbkowania zależne od modelu (--sampling-method, --flow-shift, --sigmas...)
    pub sample_args: Vec<String>,
    pub prompt: String,
    pub negative: String,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub cfg: f32,
    pub seed: i64,
    pub init_image: String,
    pub video_frames: u32,
    /// folder na klatki `frame_000.png`, `frame_001.png`...
    pub out_dir: String,
    pub timeout_secs: u64,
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
    /// próg gęstości marching cubes (None = domyślny 25); niżej = grubsza bryła, np. dla błyszczących, nasyconych obiektów
    pub threshold: Option<f32>,
    pub timeout_secs: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct CutoutJob {
    pub python: String,
    pub script: String,
    pub model: String,
    pub input: String,
    /// PNG RGBA z maską alfa
    pub output: String,
    pub timeout_secs: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum Job {
    Ping,
    Gen(GenJob),
    Animate(AnimateJob),
    Upscale(UpscaleJob),
    Mesh3d(Mesh3dJob),
    Cutout(CutoutJob),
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

/// Postęp trwającego zadania (krok, liczba kroków): osobna linia przed `Response`.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Progress {
    pub id: u64,
    pub step: u32,
    pub steps: u32,
}

/// `<lora:nazwa:waga>` w prompcie -> (prompt bez znaczników, [(nazwa, waga)]); brak wagi = 1.0.
pub fn parse_lora_tags(prompt: &str) -> (String, Vec<(String, f32)>) {
    let (mut out, mut loras, mut rest) = (String::new(), Vec::new(), prompt);
    while let Some(i) = rest.find("<lora:") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 6..];
        let Some(j) = after.find('>') else {
            out.push_str(&rest[i..]); // niezamknięty znacznik zostaje w tekście
            rest = "";
            break;
        };
        let inner = &after[..j];
        let (name, w) = match inner.rsplit_once(':').and_then(|(n, w)| w.trim().parse::<f32>().ok().map(|w| (n, w))) {
            Some((n, w)) => (n, w),
            None => (inner, 1.0),
        };
        loras.push((name.trim().to_string(), w));
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    (out.trim().to_string(), loras)
}

/// Plik LoRA o danej nazwie (bez rozszerzenia, bez rozróżniania wielkości liter) w katalogu LoRA, także w podfolderze
/// gdy nazwa ma postać `podfolder/nazwa`. Zwraca ścieżkę względną względem katalogu, z ukośnikami `/`.
pub fn find_lora_file(dir: &std::path::Path, name: &str) -> Option<String> {
    const EXTS: [&str; 4] = ["safetensors", "ckpt", "pt", "gguf"];
    let name = name.replace('\\', "/");
    let (sub, stem) = match name.rsplit_once('/') {
        Some((s, n)) => (Some(s), n),
        None => (None, name.as_str()),
    };
    let base = sub.map_or(dir.to_path_buf(), |s| dir.join(s));
    std::fs::read_dir(base).ok()?.flatten().find_map(|e| {
        let p = e.path();
        let ext = p.extension()?.to_str()?.to_lowercase();
        let ok = EXTS.contains(&ext.as_str()) && p.file_stem()?.to_str()?.eq_ignore_ascii_case(stem);
        ok.then(|| match sub {
            Some(s) => format!("{s}/{}", p.file_name().unwrap().to_string_lossy()),
            None => p.file_name().unwrap().to_string_lossy().into_owned(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lora_tags_are_parsed_and_stripped() {
        let (p, l) = parse_lora_tags("a tower <lora:lcm_lora_sdv1_5:0.8> on a hill <lora:style/pixel:1>");
        assert_eq!(p, "a tower  on a hill");
        assert_eq!(l, vec![("lcm_lora_sdv1_5".to_string(), 0.8), ("style/pixel".to_string(), 1.0)]);
    }

    #[test]
    fn lora_without_weight_and_broken_tags() {
        assert_eq!(parse_lora_tags("x <lora:abc>").1, vec![("abc".to_string(), 1.0)]);
        let (p, l) = parse_lora_tags("x <lora:abc");
        assert_eq!((p.as_str(), l.len()), ("x <lora:abc", 0), "niezamknięty znacznik zostaje, bez LoRA");
        assert_eq!(parse_lora_tags("zwykły prompt"), ("zwykły prompt".to_string(), vec![]));
    }

    #[test]
    fn lora_file_lookup_ignores_case_and_extension() {
        let d = std::env::temp_dir().join(format!("truchan-lora-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("MyStyle.safetensors"), b"").unwrap();
        std::fs::write(d.join("sub").join("Deep.ckpt"), b"").unwrap();
        assert_eq!(find_lora_file(&d, "mystyle").as_deref(), Some("MyStyle.safetensors"));
        assert_eq!(find_lora_file(&d, "sub/deep").as_deref(), Some("sub/Deep.ckpt"));
        assert_eq!(find_lora_file(&d, "sub\\deep").as_deref(), Some("sub/Deep.ckpt"));
        assert_eq!(find_lora_file(&d, "nie-ma"), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
