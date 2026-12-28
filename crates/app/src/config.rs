use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
    /// numer konta i klucz API Cloudflare (zakładka Ustawienia); osobny plik, żeby klucz nie trafił do config.json
    #[serde(default = "default_cloudflare")]
    pub cloudflare_file: PathBuf,
}

fn default_true() -> bool {
    true
}

fn default_idle() -> u32 {
    300
}

fn default_cloudflare() -> PathBuf {
    home().join("cloudflare.json")
}

fn default_3d() -> PathBuf {
    home().join("3d")
}

/// Wybór katalogu domowego (modele, binarki sd, dane, środowisko 3D):
/// 1. `TRUCHAN_HOME`,
/// 2. folder z exe, jeśli leży w nim `models` albo `config.json` (uruchomienie z `dist\`),
/// 3. `dist\` w którymś z katalogów nadrzędnych exe (uruchomienie prosto z `target\release\` po `cargo build`),
/// 4. folder z exe.
fn resolve_home(env: Option<PathBuf>, exe_dir: &Path, exists: impl Fn(&Path) -> bool) -> PathBuf {
    if let Some(h) = env {
        return h;
    }
    if exists(&exe_dir.join("models")) || exists(&exe_dir.join("config.json")) {
        return exe_dir.to_path_buf();
    }
    for anc in exe_dir.ancestors().skip(1).take(4) {
        if exists(&anc.join("dist").join("models")) {
            return anc.join("dist");
        }
    }
    exe_dir.to_path_buf()
}

fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_else(|| ".".into())
}

pub fn home() -> PathBuf {
    resolve_home(std::env::var_os("TRUCHAN_HOME").map(PathBuf::from), &exe_dir(), |p| p.exists())
}

impl Config {
    pub fn default_for(home: &Path) -> Self {
        // Worker zawsze z tej samej kompilacji co uruchomiony exe (obok niego); dopiero potem z katalogu domowego.
        let sibling = exe_dir().join("truchan-worker.exe");
        Config {
            models_dir: home.join("models"),
            bin_dir: home.join("bin"),
            data_dir: home.join("data"),
            http_port: 8765,
            worker_exe: if sibling.is_file() { sibling } else { home.join("truchan-worker.exe") },
            three_d_dir: home.join("3d"),
            use_sd_server: true,
            sd_server_idle_secs: 300,
            cloudflare_file: home.join("cloudflare.json"),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn exists_in<'a>(set: &'a [&'a str]) -> impl Fn(&Path) -> bool + 'a {
        move |p: &Path| set.iter().any(|s| Path::new(s) == p)
    }

    #[test]
    fn env_wins() {
        let h = resolve_home(Some("X:/moj".into()), Path::new("D:/p/dist"), |_| true);
        assert_eq!(h, PathBuf::from("X:/moj"));
    }

    #[test]
    fn exe_in_dist_uses_its_own_folder() {
        let h = resolve_home(None, Path::new("D:/p/dist"), exists_in(&["D:/p/dist/models"]));
        assert_eq!(h, PathBuf::from("D:/p/dist"));
    }

    #[test]
    fn exe_in_target_release_finds_dist_next_to_target() {
        // cargo build: exe w D:/p/target/release, modele w D:/p/dist/models
        let h = resolve_home(None, Path::new("D:/p/target/release"), exists_in(&["D:/p/dist/models"]));
        assert_eq!(h, PathBuf::from("D:/p/dist"));
    }

    #[test]
    fn nothing_found_falls_back_to_exe_folder() {
        let h = resolve_home(None, Path::new("D:/p/target/release"), |_| false);
        assert_eq!(h, PathBuf::from("D:/p/target/release"));
    }
}
