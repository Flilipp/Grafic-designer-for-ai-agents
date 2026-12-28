//! Proces roboczy: wykonuje zadania GPU/CPU. Crash lub OOM sd.exe kończy się komunikatem Error,
//! a nie śmiercią aplikacji. Protokół: JSON lines na stdin/stdout.
mod server;

use common::*;
use std::io::{BufRead, Read, Write};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Numer bieżącego zadania, do linii z postępem.
static CURRENT: AtomicU64 = AtomicU64::new(0);

fn main() {
    let mut pool = server::Pool::default();
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Request>(&line) {
            Ok(r) => {
                let id = r.id;
                CURRENT.store(id, Ordering::SeqCst);
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(r.job, &mut pool))).unwrap_or_else(|_| Outcome::Error {
                    kind: "panic".into(),
                    message: "panika w workerze".into(),
                });
                Response { id, outcome }
            }
            Err(e) => Response { id: 0, outcome: Outcome::Error { kind: "protocol".into(), message: e.to_string() } },
        };
        let _ = writeln!(out, "{}", serde_json::to_string(&resp).unwrap());
        let _ = out.flush();
    }
    pool.stop(); // app zamknęła potok: serwer nie ma zostać po workerze
}

fn run(job: Job, pool: &mut server::Pool) -> Outcome {
    match job {
        Job::Ping => Outcome::Pong,
        Job::Gen(g) => gen(g, pool),
        // model wideo potrzebuje całego VRAM: serwer obrazów musi go oddać
        Job::Animate(a) => {
            pool.release_gpu(a.timeout_secs);
            animate(a)
        }
        // upscale i TripoSR potrzebują VRAM: serwer trzymający model musi go oddać
        Job::Upscale(u) => {
            pool.release_gpu(u.timeout_secs);
            upscale(u)
        }
        // wycinanie tła idzie na CPU (ONNX Runtime): nie rusza VRAM, serwer obrazów może dalej działać
        Job::Cutout(c) => cutout(c),
        Job::Mesh3d(m) => {
            pool.release_gpu(m.timeout_secs);
            mesh3d(m)
        }
    }
}

fn err(kind: &str, message: String) -> Outcome {
    Outcome::Error { kind: kind.into(), message }
}

fn gen(g: GenJob, pool: &mut server::Pool) -> Outcome {
    if !std::path::Path::new(&g.sd_exe).is_file() {
        return err("sd_failed", format!("brak pliku sd: {} (uruchom fetch-binaries.ps1)", g.sd_exe));
    }
    if let Some(dir) = std::path::Path::new(&g.out_path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::remove_file(&g.out_path);

    // Najpierw działający serwer (model w pamięci). Każda jego awaria kończy się powrotem do sd-cli.
    let mut fallback_reason = String::new();
    if g.use_server {
        match pool.generate(&g) {
            Ok(secs) => return Outcome::Done { out_path: g.out_path.clone(), secs, it_per_s: None, engine: "server".into() },
            Err(e) if e.starts_with("timeout:") => return err("timeout", e),
            Err(e) => fallback_reason = e.lines().next().unwrap_or("").to_string(),
        }
    }

    let mut cmd = Command::new(&g.sd_exe);
    cmd.args(&g.model_args).args(&g.profile_args).args([
        "-p", &g.prompt, "-n", &g.negative,
        "-W", &g.width.to_string(), "-H", &g.height.to_string(),
        "--steps", &g.steps.to_string(), "--cfg-scale", &g.cfg.to_string(),
        "-s", &g.seed.to_string(), "-o", &g.out_path,
    ]);
    if let Some(i) = &g.init_image {
        cmd.args(["-i", i, "--strength", &g.strength.to_string()]);
    }
    for r in &g.ref_images {
        cmd.args(["-r", r]);
    }
    if let Some(d) = &g.lora_dir {
        cmd.args(["--lora-model-dir", d]);
    }
    if let Some(k) = g.hires_scale {
        cmd.args(["--hires", "--hires-scale", &k.to_string(), "--hires-denoising-strength", &g.hires_strength.to_string()]);
    }
    if g.tileable {
        cmd.arg("--circular");
    }
    if let (Some(cn), Some(ci)) = (&g.control_net, &g.control_image) {
        cmd.args(["--control-net", cn, "--control-image", ci, "--control-strength", &g.control_strength.to_string()]);
        if let Some(t) = &g.control_type {
            cmd.args(["--control-type", t]);
        }
    }
    match exec(cmd, &g.out_path, g.timeout_secs) {
        Outcome::Done { out_path, secs, it_per_s, .. } => {
            let engine = if fallback_reason.is_empty() { "cli".to_string() } else { format!("cli (serwer: {fallback_reason})") };
            Outcome::Done { out_path, secs, it_per_s, engine }
        }
        other => other,
    }
}

fn animate_args(a: &AnimateJob) -> Vec<String> {
    let pattern = std::path::Path::new(&a.out_dir).join("frame_%03d.png");
    let mut v: Vec<String> = vec!["-M".into(), "vid_gen".into()];
    v.extend(a.model_args.iter().chain(&a.profile_args).chain(&a.sample_args).cloned());
    v.extend(
        [
            "-p", &a.prompt, "-n", &a.negative, "-W", &a.width.to_string(), "-H", &a.height.to_string(),
            "--steps", &a.steps.to_string(), "--cfg-scale", &a.cfg.to_string(), "-s", &a.seed.to_string(),
            "--video-frames", &a.video_frames.to_string(), "-i", &a.init_image, "-o", &pattern.to_string_lossy(),
        ]
        .map(String::from),
    );
    v
}

fn animate(a: AnimateJob) -> Outcome {
    if !std::path::Path::new(&a.sd_exe).is_file() {
        return err("sd_failed", format!("brak pliku sd: {} (uruchom fetch-binaries.ps1)", a.sd_exe));
    }
    if let Err(e) = std::fs::create_dir_all(&a.out_dir) {
        return err("sd_failed", format!("{}: {e}", a.out_dir));
    }
    let first = std::path::Path::new(&a.out_dir).join("frame_000.png");
    let _ = std::fs::remove_file(&first);
    let mut cmd = Command::new(&a.sd_exe);
    cmd.args(animate_args(&a));
    match exec_raw(cmd, &first.to_string_lossy(), a.timeout_secs) {
        Ok((log, secs)) => Outcome::Done { out_path: a.out_dir, secs, it_per_s: parse_speed(&log), engine: "cli".into() },
        Err(e) => e,
    }
}

fn upscale(u: UpscaleJob) -> Outcome {
    if !std::path::Path::new(&u.sd_exe).is_file() {
        return err("sd_failed", format!("brak {} (uruchom fetch-binaries.ps1)", u.sd_exe));
    }
    let _ = std::fs::remove_file(&u.output);
    let mut cmd = Command::new(&u.sd_exe);
    cmd.args(["-M", "upscale", "--upscale-model", &u.model_path, "-i", &u.input, "-o", &u.output, "--upscale-repeats", &u.repeats.to_string()]);
    exec(cmd, &u.output, u.timeout_secs)
}

/// Uruchamia proces z limitem czasu. Crash/OOM/timeout zwraca Error, worker żyje dalej.
fn exec(cmd: Command, out_path: &str, timeout_secs: u64) -> Outcome {
    match exec_raw(cmd, out_path, timeout_secs) {
        Ok((log, secs)) => Outcome::Done { out_path: out_path.to_string(), secs, it_per_s: parse_speed(&log), engine: "cli".into() },
        Err(e) => e,
    }
}

fn exec_raw(mut cmd: Command, out_path: &str, timeout_secs: u64) -> Result<(String, f32), Outcome> {
    // CREATE_NO_WINDOW
    cmd.creation_flags(0x0800_0000).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());

    let start = Instant::now();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Err(err("sd_failed", format!("nie można uruchomić procesu: {e}"))),
    };
    // Drenaż potoków w wątkach, inaczej proces potrafi zablokować się na pełnym buforze.
    let progress = Arc::new(AtomicU64::new(0));
    let drain = |mut r: Box<dyn Read + Send>| {
        let progress = progress.clone();
        std::thread::spawn(move || {
            let (mut b, mut chunk) = (Vec::new(), [0u8; 4096]);
            while let Ok(n @ 1..) = r.read(&mut chunk) {
                b.extend_from_slice(&chunk[..n]);
                if let Some((step, steps)) = parse_step(&String::from_utf8_lossy(&b[b.len().saturating_sub(300)..])) {
                    progress.store((step as u64) << 32 | steps as u64, Ordering::SeqCst);
                }
            }
            String::from_utf8_lossy(&b).into_owned()
        })
    };
    let t_out = drain(Box::new(child.stdout.take().unwrap()));
    let t_err = drain(Box::new(child.stderr.take().unwrap()));

    let deadline = start + Duration::from_secs(timeout_secs.max(1));
    let mut sent = 0;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err("timeout", format!("proces przekroczył {timeout_secs} s i został zabity")));
            }
            Ok(None) => {
                let p = progress.load(Ordering::SeqCst);
                if p != sent {
                    sent = p;
                    let line = Progress { id: CURRENT.load(Ordering::SeqCst), step: (p >> 32) as u32, steps: p as u32 };
                    // ten sam wątek trzyma blokadę stdout, więc linia nie wmiesza się w odpowiedź
                    let mut out = std::io::stdout();
                    let _ = writeln!(out, "{}", serde_json::to_string(&line).unwrap()).and_then(|_| out.flush());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(err("sd_failed", e.to_string())),
        }
    };
    let log = format!("{}
{}", t_out.join().unwrap_or_default(), t_err.join().unwrap_or_default());
    let secs = start.elapsed().as_secs_f32();

    if !status.success() || !std::path::Path::new(out_path).is_file() {
        let low = log.to_lowercase();
        let kind = if low.contains("out of memory") || low.contains("failed to allocate") || low.contains("memoryallocation") {
            "oom"
        } else if status.success() {
            "no_output"
        } else {
            "sd_failed"
        };
        let tail: Vec<&str> = log.lines().rev().filter(|l| !l.trim().is_empty()).take(12).collect();
        let tail = tail.into_iter().rev().collect::<Vec<_>>().join("
");
        let tail: String = { let c: Vec<char> = tail.chars().collect(); c[c.len().saturating_sub(1500)..].iter().collect() };
        return Err(err(kind, format!("proces zakończył z kodem {:?}\n{tail}", status.code())));
    }
    Ok((log, secs))
}

fn cutout(c: CutoutJob) -> Outcome {
    for p in [&c.python, &c.script, &c.model, &c.input] {
        if !std::path::Path::new(p).is_file() {
            return err("sd_failed", format!("brak pliku: {p} (uruchom setup-3d.ps1)"));
        }
    }
    let _ = std::fs::remove_file(&c.output);
    let mut cmd = Command::new(&c.python);
    cmd.args(["-u", &c.script, "--input", &c.input, "--output", &c.output, "--model", &c.model]).env("PYTHONIOENCODING", "utf-8");
    match exec_raw(cmd, &c.output, c.timeout_secs) {
        Ok((_, secs)) => Outcome::Done { out_path: c.output, secs, it_per_s: None, engine: "isnet".into() },
        Err(e) => e,
    }
}

fn mesh3d(m: Mesh3dJob) -> Outcome {
    for p in [&m.python, &m.script, &m.input] {
        if !std::path::Path::new(p).is_file() {
            return err("sd_failed", format!("brak pliku: {p} (uruchom setup-3d.ps1)"));
        }
    }
    let glb = std::path::Path::new(&m.out_dir).join("model.glb");
    let _ = std::fs::remove_file(&glb);
    let mut cmd = Command::new(&m.python);
    cmd.args(["-u", &m.script, "--input", &m.input, "--out-dir", &m.out_dir, "--repo", &m.repo])
        .args(["--mc-resolution", &m.mc_resolution.to_string(), "--faces", &m.faces.to_string(), "--texture-res", &m.texture_res.to_string()])
        .args(m.threshold.map(|t| ["--threshold".to_string(), t.to_string()]).into_iter().flatten())
        .env("HF_HOME", &m.hf_home)
        .env("HF_HUB_OFFLINE", "1") // wagi są w cache po setup-3d.ps1: bez zapytań sieciowych przy każdym uruchomieniu
        .env("PYTHONIOENCODING", "utf-8");
    match exec_raw(cmd, &glb.to_string_lossy(), m.timeout_secs) {
        Ok((log, secs)) => match log.lines().rev().find_map(|l| l.strip_prefix("RESULT ")) {
            Some(stats) => Outcome::Mesh { out_dir: m.out_dir, stats: stats.to_string(), secs },
            None => err("no_output", "skrypt 3D nie zwrócił wyniku".into()),
        },
        Err(e) => e,
    }
}

/// Ostatni pełny "| 3/20 - " z paska postępu. Paski ładowania wag i kafelków VAE mają setki pozycji: te pomijamy.
fn parse_step(log: &str) -> Option<(u32, u32)> {
    log.split(['\r', '\n']).rev().find_map(|seg| {
        let (left, _) = seg.rsplit_once(" - ")?;
        let (n, of) = left.rsplit('|').next()?.trim().split_once('/')?;
        let (n, of) = (n.parse::<u32>().ok()?, of.parse::<u32>().ok()?);
        (n <= of && (2..=100).contains(&of)).then_some((n, of))
    })
}

/// Ostatni "X it/s" lub "X s/it" z paska postępu (segmenty rozdzielone \r lub \n).
fn parse_speed(log: &str) -> Option<f32> {
    log.split(['\r', '\n']).rev().find_map(|seg| {
        if let Some(i) = seg.rfind("it/s") {
            seg[..i].split_whitespace().last()?.parse::<f32>().ok()
        } else if let Some(i) = seg.rfind("s/it") {
            let v: f32 = seg[..i].split_whitespace().last()?.parse().ok()?;
            (v > 0.0).then(|| 1.0 / v)
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animate_args_carry_start_frame_and_output_pattern() {
        let a = AnimateJob { init_image: "s.png".into(), video_frames: 33, out_dir: "out".into(), model_args: vec!["--diffusion-model".into(), "w.gguf".into()], ..Default::default() };
        let has = |v: &[String], k: &str, x: &str| v.windows(2).any(|w| w[0] == k && w[1] == x);
        let v = animate_args(&a);
        assert!(has(&v, "-M", "vid_gen") && has(&v, "--diffusion-model", "w.gguf") && has(&v, "-i", "s.png") && has(&v, "--video-frames", "33"));
        assert!(v.iter().any(|x| x.ends_with("frame_%03d.png")));
    }

    #[test]
    fn step_parsing() {
        assert_eq!(parse_step("  |==>   | 1/4 - 3.50s/it\r  |=====>   | 2/4 - 3.50s/it"), Some((2, 4)));
        assert_eq!(parse_step("|==>| 2/4 - 1.0it/s\r|===>| 3/"), Some((2, 4)), "ucięta linia czeka na resztę");
        assert_eq!(parse_step("|####| 300/1127 - 900.00it/s"), None, "ładowanie wag to nie kroki");
        assert_eq!(parse_step("[INFO ] a.cpp:12 - loading 3/4 - x"), None);
    }

    #[test]
    fn speed_parsing() {
        assert_eq!(parse_speed("|==| 4/4 - 3.50it/s"), Some(3.5));
        assert_eq!(parse_speed("|==| 4/4 - 3.50 it/s"), Some(3.5));
        assert_eq!(parse_speed("step 2/4 - 2.00 s/it"), Some(0.5));
        assert_eq!(parse_speed("nic"), None);
    }
}
