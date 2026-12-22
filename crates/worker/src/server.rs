//! Działający `sd-server`: model ładuje się raz, kolejne obrazy to ułamek sekundy zamiast ładowania przy każdym wywołaniu.
//!
//! - jeden serwer na konfigurację modelu (zmiana modelu, kafelkowania albo ControlNet = restart),
//! - nasłuch tylko na 127.0.0.1, losowy klucz API w pliku (nie w linii poleceń),
//! - rejestr w katalogu tymczasowym pozwala drugiemu procesowi (GUI + agent) podłączyć się do tego samego serwera
//!   zamiast ładować drugą kopię modelu do VRAM,
//! - każdy błąd serwera kończy się powrotem do sd-cli w `main.rs`.
use base64::Engine;
use common::GenJob;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Wszystko, co jest ustawiane przy starcie serwera (opcje kontekstu) i wymusza restart po zmianie.
#[derive(Serialize, Deserialize, PartialEq, Clone, Debug)]
struct Key {
    server_exe: String,
    model_args: Vec<String>,
    profile_args: Vec<String>,
    lora_dir: Option<String>,
    tileable: bool,
    control_net: Option<String>,
    idle_secs: u32,
}

#[derive(Serialize, Deserialize)]
struct Registry {
    pid: u32,
    port: u16,
    token: String,
    key: Key,
}

struct Handle {
    port: u16,
    token: String,
    key: Key,
    /// Some = własny proces (wolno zabić), None = podłączony do serwera innego procesu
    child: Option<Child>,
}

#[derive(Default)]
pub struct Pool {
    cur: Option<Handle>,
}

fn registry_path() -> PathBuf {
    std::env::temp_dir().join("truchan-sd-server.json")
}

fn key_of(g: &GenJob) -> Result<Key, String> {
    let server_exe = Path::new(&g.sd_exe).with_file_name("sd-server.exe");
    if !server_exe.is_file() {
        return Err(format!("brak {}", server_exe.display()));
    }
    Ok(Key {
        server_exe: server_exe.to_string_lossy().into_owned(),
        model_args: g.model_args.clone(),
        profile_args: g.profile_args.clone(),
        lora_dir: g.lora_dir.clone(),
        tileable: g.tileable,
        control_net: g.control_net.clone(),
        idle_secs: g.server_idle_secs,
    })
}

#[link(name = "advapi32")]
extern "system" {
    // RtlGenRandom
    fn SystemFunction036(buf: *mut u8, len: u32) -> u8;
}

fn random_token() -> Result<String, String> {
    let mut b = [0u8; 16];
    if unsafe { SystemFunction036(b.as_mut_ptr(), b.len() as u32) } == 0 {
        return Err("brak losowości systemowej".into());
    }
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(2)).timeout_read(Duration::from_secs(60)).timeout_write(Duration::from_secs(60)).build()
}

fn get(h_port: u16, token: &str, path: &str) -> Result<Value, String> {
    agent()
        .get(&format!("http://127.0.0.1:{h_port}{path}"))
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(|e| e.to_string())?
        .into_json::<Value>()
        .map_err(|e| e.to_string())
}

fn alive(port: u16, token: &str) -> bool {
    get(port, token, "/v1/models").is_ok()
}

fn log_tail(log: &Path) -> String {
    let t = std::fs::read(log).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let lines: Vec<&str> = t.lines().rev().filter(|l| !l.trim().is_empty()).take(8).collect();
    lines.into_iter().rev().collect::<Vec<_>>().join("\n")
}

mod os {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
        fn GetExitCodeProcess(h: *mut c_void, code: *mut u32) -> i32;
        fn TerminateProcess(h: *mut c_void, code: u32) -> i32;
        fn WaitForSingleObject(h: *mut c_void, ms: u32) -> u32;
        fn QueryFullProcessImageNameW(h: *mut c_void, flags: u32, buf: *mut u16, size: *mut u32) -> i32;
    }

    const QUERY_LIMITED: u32 = 0x1000;
    const TERMINATE: u32 = 0x0001;
    const SYNCHRONIZE: u32 = 0x0010_0000;

    pub fn is_alive(pid: u32) -> bool {
        unsafe {
            let h = OpenProcess(QUERY_LIMITED, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code) != 0 && code == 259; // STILL_ACTIVE
            CloseHandle(h);
            ok
        }
    }

    /// Nazwa pliku exe procesu (małymi literami); chroni przed zabiciem obcego procesu po ponownym użyciu PID.
    pub fn image_name(pid: u32) -> Option<String> {
        unsafe {
            let h = OpenProcess(QUERY_LIMITED, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0;
            CloseHandle(h);
            ok.then(|| String::from_utf16_lossy(&buf[..len as usize]).rsplit(['\\', '/']).next().unwrap_or("").to_lowercase())
        }
    }

    /// Kończy proces i czeka, aż zniknie (zwalnia VRAM). `true` = proces nie żyje.
    pub fn terminate_and_wait(pid: u32, wait_ms: u32) -> bool {
        unsafe {
            let h = OpenProcess(TERMINATE | SYNCHRONIZE | QUERY_LIMITED, 0, pid);
            if h.is_null() {
                return !is_alive(pid);
            }
            TerminateProcess(h, 1);
            let done = WaitForSingleObject(h, wait_ms) == 0;
            CloseHandle(h);
            done
        }
    }
}

/// Blokada między procesami (plik z PID właściciela). Blokada po martwym procesie jest odbierana.
struct TempLock(PathBuf);

impl TempLock {
    fn acquire(name: &str, timeout_secs: u64) -> Result<TempLock, String> {
        let path = std::env::temp_dir().join(name);
        let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = write!(f, "{}", std::process::id());
                    return Ok(TempLock(path));
                }
                // Windows: "odmowa dostępu" tuż po usunięciu pliku przez inny proces też oznacza "spróbuj za chwilę"
                Err(e) if matches!(e.kind(), std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied) => {
                    let owner = std::fs::read_to_string(&path).ok().and_then(|t| t.trim().parse::<u32>().ok());
                    if owner.is_some_and(|pid| !os::is_alive(pid)) {
                        let _ = std::fs::remove_file(&path);
                    } else if Instant::now() > deadline {
                        return Err(format!("timeout: GPU przełącza inny proces (blokada {name})"));
                    } else {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

impl Drop for TempLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn active_dir() -> PathBuf {
    std::env::temp_dir().join("truchan-sd-active")
}

/// Znacznik "ten proces ma teraz zlecenie na serwerze": inni nie przełączą modelu, dopóki istnieje.
struct Active(PathBuf);

impl Active {
    fn begin() -> Active {
        Active::begin_in(&active_dir())
    }

    fn begin_in(dir: &Path) -> Active {
        let _ = std::fs::create_dir_all(dir);
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let path = dir.join(format!("{}_{n}", std::process::id()));
        let _ = std::fs::write(&path, b"");
        Active(path)
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Czy jakiś INNY żywy proces ma zlecenie na serwerze. Znaczniki po martwych procesach są sprzątane.
fn others_active() -> bool {
    others_active_in(&active_dir())
}

fn others_active_in(dir: &Path) -> bool {
    let me = std::process::id();
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    let mut busy = false;
    for e in rd.flatten() {
        let pid = e.file_name().to_string_lossy().split('_').next().and_then(|p| p.parse::<u32>().ok());
        match pid {
            Some(pid) if pid == me => {}
            Some(pid) if os::is_alive(pid) => busy = true,
            _ => {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    busy
}

fn wait_others_idle(timeout_secs: u64) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    while others_active() {
        if Instant::now() > deadline {
            return Err("timeout: GPU zajęte przez zlecenie innego procesu".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

fn read_registry() -> Option<Registry> {
    std::fs::read_to_string(registry_path()).ok().and_then(|t| serde_json::from_str::<Registry>(&t).ok())
}

/// Zabija serwer zarejestrowany przez inny proces (zwalnia VRAM). Tylko gdy odpowiada naszym kluczem z rejestru
/// i proces to naprawdę sd-server.exe.
fn kill_foreign_server() {
    if let Some(r) = read_registry() {
        if r.pid != std::process::id() && alive(r.port, &r.token) && os::image_name(r.pid).is_some_and(|n| n == "sd-server.exe") {
            os::terminate_and_wait(r.pid, 15_000);
        }
        if !alive(r.port, &r.token) {
            let _ = std::fs::remove_file(registry_path());
        }
    }
}

/// Ciało zlecenia dla natywnego API `POST /sdcpp/v1/img_gen`.
fn build_body(g: &GenJob, read_b64: impl Fn(&str) -> Result<String, String>) -> Result<Value, String> {
    // sd-cli stosuje <lora:nazwa:waga> z promptu, sd-server ignoruje znaczniki i chce pola `lora` z plikiem względem --lora-model-dir
    let (prompt, tags) = common::parse_lora_tags(&g.prompt);
    let loras: Vec<Value> = match &g.lora_dir {
        Some(dir) => tags
            .iter()
            .filter_map(|(name, w)| common::find_lora_file(Path::new(dir), name).map(|path| json!({ "path": path, "multiplier": w })))
            .collect(),
        None => vec![],
    };
    let mut body = json!({
        "prompt": prompt,
        "negative_prompt": g.negative,
        "width": g.width,
        "height": g.height,
        "seed": g.seed,
        "sample_params": { "sample_steps": g.steps, "guidance": { "txt_cfg": g.cfg } },
    });
    if !loras.is_empty() {
        body["lora"] = json!(loras);
    }
    if let Some(i) = &g.init_image {
        body["init_image"] = json!(read_b64(i)?);
        body["strength"] = json!(g.strength);
    }
    if !g.ref_images.is_empty() {
        body["ref_images"] = json!(g.ref_images.iter().map(|r| read_b64(r)).collect::<Result<Vec<_>, _>>()?);
    }
    if let (Some(_), Some(ci)) = (&g.control_net, &g.control_image) {
        body["control_image"] = json!(read_b64(ci)?);
        body["control_strength"] = json!(g.control_strength);
        if let Some(t) = &g.control_type {
            body["control_type"] = json!(t);
        }
    }
    if let Some(k) = g.hires_scale {
        body["hires"] = json!({ "enabled": true, "scale": k, "denoising_strength": g.hires_strength });
    }
    Ok(body)
}

fn file_b64(path: &str) -> Result<String, String> {
    std::fs::read(path).map(|b| base64::engine::general_purpose::STANDARD.encode(b)).map_err(|e| format!("{path}: {e}"))
}

impl Pool {
    pub fn stop(&mut self) {
        if let Some(mut h) = self.cur.take() {
            if let Some(c) = h.child.as_mut() {
                let _ = c.kill();
                let _ = c.wait();
                // rejestr kasujemy tylko gdy wskazuje na nas
                if let Some(r) = std::fs::read_to_string(registry_path()).ok().and_then(|t| serde_json::from_str::<Registry>(&t).ok()) {
                    if r.token == h.token {
                        let _ = std::fs::remove_file(registry_path());
                    }
                }
            }
        }
    }

    fn start(&mut self, g: &GenJob, key: Key) -> Result<(), String> {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
            l.local_addr().map_err(|e| e.to_string())?.port()
        };
        let token = random_token()?;
        let tmp = std::env::temp_dir();
        let key_file = tmp.join(format!("truchan-sd-key-{port}.txt"));
        std::fs::write(&key_file, &token).map_err(|e| e.to_string())?;
        let log = tmp.join("truchan-sd-server.log");
        let out = std::fs::File::create(&log).map_err(|e| e.to_string())?;

        let mut cmd = Command::new(&key.server_exe);
        cmd.args(&key.model_args).args(&key.profile_args);
        cmd.args(["--listen-port", &port.to_string(), "--api-key-file"]).arg(&key_file);
        cmd.args(["--no-media-view", "--weight-residency-ttl", &key.idle_secs.to_string(), "--output-dir"]).arg(tmp.join("truchan-sd-out"));
        if let Some(d) = &key.lora_dir {
            cmd.args(["--lora-model-dir", d]);
        }
        if key.tileable {
            cmd.arg("--circular");
        }
        if let Some(cn) = &key.control_net {
            cmd.args(["--control-net", cn]);
        }
        let _ = g; // opcje generowania przychodzą w zleceniu, nie przy starcie
        cmd.creation_flags(0x0800_0000).stdin(Stdio::null()).stdout(out.try_clone().map_err(|e| e.to_string())?).stderr(out);
        let mut child = cmd.spawn().map_err(|e| format!("nie można uruchomić sd-server: {e}"))?;

        let deadline = Instant::now() + Duration::from_secs(240);
        let ready = loop {
            if let Ok(Some(st)) = child.try_wait() {
                break Err(format!("sd-server zakończył się (kod {:?}):\n{}", st.code(), log_tail(&log)));
            }
            if alive(port, &token) {
                break Ok(());
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("sd-server nie wystartował w 240 s:\n{}", log_tail(&log)));
            }
            std::thread::sleep(Duration::from_millis(250));
        };
        let _ = std::fs::remove_file(&key_file); // klucz jest potrzebny tylko przy starcie
        ready?;

        let reg = Registry { pid: child.id(), port, token: token.clone(), key: key.clone() };
        let _ = std::fs::write(registry_path(), serde_json::to_string(&reg).unwrap());
        self.cur = Some(Handle { port, token, key, child: Some(child) });
        Ok(())
    }

    fn healthy_for(&mut self, key: &Key) -> Option<bool> {
        let h = self.cur.as_mut()?;
        let dead = match h.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(Some(_))),
            None => !alive(h.port, &h.token),
        };
        if dead {
            self.cur = None; // nie ma czego zabijać
            return None;
        }
        Some(h.key == *key)
    }

    fn attach_registered(&mut self, key: &Key) -> bool {
        if let Some(r) = read_registry() {
            if r.key == *key && alive(r.port, &r.token) {
                self.cur = Some(Handle { port: r.port, token: r.token, key: key.clone(), child: None });
                return true;
            }
        }
        false
    }

    /// Zapewnia serwer dla danego klucza: własny, podłączony od innego procesu albo nowy. Zwrócony znacznik
    /// aktywności trzeba trzymać do końca zlecenia: do tego czasu żaden inny proces nie przełączy modelu.
    fn ensure(&mut self, g: &GenJob) -> Result<Active, String> {
        let key = key_of(g)?;
        match self.healthy_for(&key) {
            Some(true) => return Ok(Active::begin()),
            Some(false) => {} // mamy serwer z innym modelem: przełączenie poniżej
            None => {
                if self.attach_registered(&key) {
                    return Ok(Active::begin());
                }
            }
        }
        // Przełączenie modelu: jeden proces naraz; czekamy aż inni skończą zlecenia, żeby nikomu nie zabić pracy w toku.
        let _switch = TempLock::acquire("truchan-sd-switch.lock", g.timeout_secs)?;
        if self.cur.is_none() && self.attach_registered(&key) {
            return Ok(Active::begin());
        }
        wait_others_idle(g.timeout_secs)?;
        self.stop();
        kill_foreign_server();
        self.start(g, key)?;
        Ok(Active::begin()) // jeszcze pod blokadą przełączania
    }

    /// Zwalnia GPU dla zadań poza serwerem (upscale, TripoSR): zatrzymuje własny i zarejestrowany serwer,
    /// ale dopiero gdy inni skończą swoje zlecenia.
    pub fn release_gpu(&mut self, timeout_secs: u64) {
        let Ok(_switch) = TempLock::acquire("truchan-sd-switch.lock", timeout_secs) else { return };
        let _ = wait_others_idle(timeout_secs);
        self.stop();
        kill_foreign_server();
    }

    /// Generuje obraz na serwerze i zapisuje PNG do `g.out_path`. Zwraca czas w sekundach.
    pub fn generate(&mut self, g: &GenJob) -> Result<f32, String> {
        let t0 = Instant::now();
        match self.try_generate(g, t0) {
            Err(e) if e.starts_with("transport:") => {
                // serwer (np. podłączony od zamkniętego procesu) zniknął: jedno ponowne podejście ze świeżym serwerem
                self.stop();
                self.try_generate(g, t0)
            }
            r => r,
        }
    }

    fn try_generate(&mut self, g: &GenJob, t0: Instant) -> Result<f32, String> {
        let _active = self.ensure(g)?;
        let h = self.cur.as_ref().unwrap();
        let (port, token) = (h.port, h.token.clone());
        let body = build_body(g, file_b64)?;
        let post = agent()
            .post(&format!("http://127.0.0.1:{port}/sdcpp/v1/img_gen"))
            .set("Authorization", &format!("Bearer {token}"))
            .send_json(body);
        let job: Value = match post {
            Ok(r) => r.into_json().map_err(|e| format!("transport: {e}"))?,
            Err(ureq::Error::Status(code, r)) => return Err(format!("serwer odrzucił zlecenie ({code}): {}", r.into_string().unwrap_or_default())),
            Err(e) => return Err(format!("transport: {e}")),
        };
        let id = job["id"].as_str().ok_or("serwer nie zwrócił id zlecenia")?.to_string();

        let deadline = t0 + Duration::from_secs(g.timeout_secs.max(1));
        loop {
            let s = get(port, &token, &format!("/sdcpp/v1/jobs/{id}")).map_err(|e| format!("transport: {e}"))?;
            match s["status"].as_str().unwrap_or("") {
                "completed" => {
                    let b64 = s["result"]["images"][0]["b64_json"].as_str().ok_or("wynik bez obrazu")?;
                    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| e.to_string())?;
                    if let Some(dir) = Path::new(&g.out_path).parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    std::fs::write(&g.out_path, bytes).map_err(|e| e.to_string())?;
                    return Ok(t0.elapsed().as_secs_f32());
                }
                "failed" | "cancelled" => return Err(format!("zlecenie nieudane: {}", s["error"])),
                _ => {}
            }
            if Instant::now() > deadline {
                self.stop(); // zawieszone zlecenie: restart serwera przy następnym obrazie
                return Err(format!("timeout: serwer nie ukończył w {} s", g.timeout_secs));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job() -> GenJob {
        GenJob { prompt: "p".into(), negative: "n".into(), width: 64, height: 64, steps: 4, cfg: 1.0, seed: 7, strength: 0.5, ..Default::default() }
    }

    #[test]
    fn body_plain_txt2img() {
        let b = build_body(&job(), |_| unreachable!()).unwrap();
        assert_eq!(b["seed"], 7);
        assert_eq!(b["sample_params"]["sample_steps"], 4);
        assert!(b.get("init_image").is_none() && b.get("hires").is_none() && b.get("control_image").is_none());
    }

    #[test]
    fn body_img2img_hires_and_control() {
        let mut g = job();
        g.init_image = Some("a.png".into());
        g.hires_scale = Some(2.0);
        g.hires_strength = 0.4;
        g.control_net = Some("cn.safetensors".into());
        g.control_image = Some("edges.png".into());
        g.control_type = Some("canny".into());
        let b = build_body(&g, |p| Ok(format!("B64({p})"))).unwrap();
        assert_eq!(b["init_image"], "B64(a.png)");
        assert_eq!(b["strength"], 0.5);
        assert_eq!(b["hires"]["scale"], 2.0);
        assert_eq!(b["control_image"], "B64(edges.png)");
        assert_eq!(b["control_type"], "canny");
    }

    #[test]
    fn body_carries_reference_images() {
        let mut g = job();
        g.ref_images = vec!["a.png".into(), "b.png".into()];
        let b = build_body(&g, |p| Ok(format!("B64({p})"))).unwrap();
        assert_eq!(b["ref_images"], json!(["B64(a.png)", "B64(b.png)"]));
        assert!(b.get("init_image").is_none());
    }

    #[test]
    fn lora_tags_become_the_lora_field_and_leave_the_prompt() {
        let dir = std::env::temp_dir().join(format!("truchan-body-lora-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("lcm.safetensors"), b"").unwrap();
        let mut g = job();
        g.prompt = "tower <lora:lcm:0.7> <lora:brak:1>".into();
        g.lora_dir = Some(dir.to_string_lossy().into_owned());
        let b = build_body(&g, |_| unreachable!()).unwrap();
        assert_eq!(b["prompt"], "tower", "oba znaczniki (także brakującej LoRA) znikają z promptu");
        let l = b["lora"].as_array().unwrap();
        assert_eq!(l.len(), 1, "nieistniejąca LoRA jest pomijana");
        assert_eq!(l[0]["path"], "lcm.safetensors");
        assert!((l[0]["multiplier"].as_f64().unwrap() - 0.7).abs() < 1e-6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_image_is_an_error_not_a_panic() {
        let mut g = job();
        g.init_image = Some("nie-ma.png".into());
        assert!(build_body(&g, file_b64).is_err());
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("truchan-worker-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn own_marker_does_not_block_us_but_a_live_foreign_one_does() {
        let dir = scratch("active");
        let _mine = Active::begin_in(&dir);
        assert!(!others_active_in(&dir), "własny znacznik nie blokuje");
        // żywy obcy proces: dziecko, które chwilę śpi
        let mut child = Command::new("cmd").args(["/c", "ping", "-n", "6", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        std::fs::write(dir.join(format!("{}_1", child.id())), b"").unwrap();
        assert!(others_active_in(&dir), "żywy obcy proces blokuje przełączanie");
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!others_active_in(&dir), "po śmierci procesu znacznik przestaje blokować");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "stary znacznik został posprzątany, został tylko nasz");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marker_is_removed_when_job_ends() {
        let dir = scratch("drop");
        {
            let _a = Active::begin_in(&dir);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_is_exclusive_and_reclaimed_from_dead_owner() {
        let name = format!("truchan-test-lock-{}.lock", std::process::id());
        let first = TempLock::acquire(&name, 1).unwrap();
        assert!(TempLock::acquire(&name, 1).is_err(), "druga blokada w tym samym czasie nie przechodzi");
        drop(first);
        assert!(TempLock::acquire(&name, 1).is_ok(), "po zwolnieniu można ją wziąć");
        // blokada po martwym procesie (PID, którego nie ma) jest odbierana
        let path = std::env::temp_dir().join(&name);
        std::fs::write(&path, "4294967290").unwrap();
        assert!(TempLock::acquire(&name, 1).is_ok());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn process_helpers_report_identity() {
        let me = std::process::id();
        assert!(os::is_alive(me));
        assert!(os::image_name(me).is_some_and(|n| n.ends_with(".exe")));
        assert!(!os::is_alive(4294967290));
    }

    #[test]
    fn token_is_random_hex() {
        let (a, b) = (random_token().unwrap(), random_token().unwrap());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}
