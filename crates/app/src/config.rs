use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    pub models_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub data_dir: PathBuf,
    pub http_port: u16,
    pub worker_exe: PathBuf,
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
        }
    }

    /// `config.json` w katalogu domowym nadpisuje domyślne wartości; brak pliku = domyślne.
    pub fn load() -> Self {
        let h = home();
        std::fs::read_to_string(h.join("config.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| Self::default_for(&h))
    }
}
