use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    pub models_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub data_dir: PathBuf,
    pub http_port: u16,
    pub worker_exe: PathBuf,
    /// venv z CUDA, klon TripoSR i skrypt (setup-3d.ps1)
    #[serde(default = "default_3d")]
    pub three_d_dir: PathBuf,
    /// sd-server: model ładowany raz zamiast przy każdym obrazie (fallback do sd-cli przy awarii)
    #[serde(default = "default_true")]
    pub use_sd_server: bool,
    /// po tylu sekundach bezczynności serwer zwalnia wagi z VRAM/RAM
    #[serde(default = "default_idle")]
    pub sd_server_idle_secs: u32,
}

fn default_true() -> bool {
    true
}

fn default_idle() -> u32 {
    300
}

fn default_3d() -> PathBuf {
    home().join("3d")
}

/// Katalog domowy: TRUCHAN_HOME albo folder z exe. Nic nie jest zahardcodowane pod jeden komputer.
pub fn home() -> PathBuf {
    if let Some(h) = std::env::var_os("TRUCHAN_HOME") {
        return h.into();
    }
    std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_else(|| ".".into())
}

impl Config {
    pub fn default_for(home: &std::path::Path) -> Self {
        Config {
            models_dir: home.join("models"),
            bin_dir: home.join("bin"),
            data_dir: home.join("data"),
            http_port: 8765,
            worker_exe: home.join("truchan-worker.exe"),
            three_d_dir: home.join("3d"),
            use_sd_server: true,
            sd_server_idle_secs: 300,
        }
    }

    /// `config.json` w katalogu domowym nadpisuje domyślne wartości; brak pliku = domyślne.
    pub fn load() -> Self {
        let h = home();
        let path = h.join("config.json");
        match std::fs::read_to_string(&path) {
            Err(_) => Self::default_for(&h),
            Ok(txt) => serde_json::from_str(&txt).unwrap_or_else(|e| {
                // zepsuty config nie może być ignorowany po cichu
                eprintln!("config.json ({}) jest niepoprawny, używam wartości domyślnych: {e}", path.display());
                Self::default_for(&h)
            }),
        }
    }
}
