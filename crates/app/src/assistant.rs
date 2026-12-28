//! Model językowy, który ogląda obrazy: sprawdza zgodność z opisem i układa plan gry.
//! Działa lokalnie (llama-server i Qwen3-VL 4B na procesorze, więc nie zabiera pamięci karty) albo przez API Cloudflare.
//! Jest opcjonalny: bez niego program działa jak dotąd, tylko nie ocenia zgodności z opisem.
use crate::cloud::{Account, CHAT_MODEL};
use crate::config::Config;
use base64::Engine;
use image::RgbaImage;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Dłuższy bok obrazu pokazywanego modelowi: większy tylko wydłuża liczenie.
const LOOK_SIDE: u32 = 448;
const MAX_CLAIMS: usize = 6;

struct Files {
    exe: PathBuf,
    model: PathBuf,
    vision: PathBuf,
}

fn local_files(cfg: &Config) -> Option<Files> {
    let exe = cfg.bin_dir.join("llama").join("llama-server.exe");
    let mut model = None;
    let mut vision = None;
    for e in std::fs::read_dir(cfg.models_dir.join("assistant")).ok()?.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_lowercase();
        if name.ends_with(".gguf") {
            if name.starts_with("mmproj") { vision = Some(p) } else { model = Some(p) }
        }
    }
    exe.is_file().then_some(Files { exe, model: model?, vision: vision? })
}

struct Local {
    child: Child,
    url: String,
    _job: Option<crate::core::job::Job>,
}

impl Drop for Local {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Local {
    fn start(f: &Files) -> Result<Local, String> {
        use std::os::windows::process::CommandExt;
        // wolny port wybiera system
        let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        let child = Command::new(&f.exe)
            .arg("-m").arg(&f.model).arg("--mmproj").arg(&f.vision)
            .args(["--host", "127.0.0.1", "--port", &port.to_string(), "-c", "8192", "-np", "1", "-ngl", "0", "--no-mmproj-offload", "--no-webui", "--sleep-idle-seconds", "300"])
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("nie można uruchomić {}: {e}", f.exe.display()))?;
        let job = crate::core::job::Job::new_for(std::os::windows::io::AsRawHandle::as_raw_handle(&child));
        let mut s = Local { child, url: format!("http://127.0.0.1:{port}"), _job: job };
        let deadline = Instant::now() + Duration::from_secs(180);
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(5)).build();
        loop {
            crate::jobs::check()?;
            if agent.get(&format!("{}/health", s.url)).call().is_ok() {
                return Ok(s);
            }
            if let Ok(Some(st)) = s.child.try_wait() {
                return Err(format!("llama-server zakończył pracę przy starcie (kod {:?})", st.code()));
            }
            if Instant::now() > deadline {
                return Err("llama-server nie wystartował w 3 minuty".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

#[derive(Default)]
pub struct Assistant {
    local: std::sync::Mutex<Option<Local>>,
}

/// Wynik porównania obrazu z opisem.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub missing: Vec<String>,
}

impl Assistant {
    /// Co odpowie na pytania: "local", "cloudflare" albo nic.
    pub fn engine(cfg: &Config) -> Option<&'static str> {
        if local_files(cfg).is_some() {
            Some("local")
        } else {
            Account::load(&cfg.cloudflare_file).map(|_| "cloudflare")
        }
    }

    /// Zwalnia pamięć po zakończonej pracy; następne pytanie uruchomi model od nowa.
    pub fn release(&self) {
        *self.local.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Zadaje pytanie i zwraca JSON zgodny ze schematem.
    fn ask(&self, cfg: &Config, content: Value, schema: Value, max_tokens: u32) -> Result<Value, String> {
        let mut body = json!({
            "messages": [{"role": "user", "content": content}],
            "temperature": 0,
            "response_format": {"type": "json_schema", "json_schema": {"name": "answer", "strict": true, "schema": schema}},
            "chat_template_kwargs": {"enable_thinking": false},
        });
        let v = if let Some(f) = local_files(cfg) {
            body["max_tokens"] = max_tokens.into();
            let mut local = self.local.lock().unwrap_or_else(|e| e.into_inner());
            if local.as_mut().is_some_and(|l| l.child.try_wait().map_or(true, |s| s.is_some())) {
                *local = None; // proces padł
            }
            if local.is_none() {
                *local = Some(Local::start(&f)?);
            }
            let url = format!("{}/v1/chat/completions", local.as_ref().unwrap().url);
            let r = ureq::AgentBuilder::new().timeout(Duration::from_secs(600)).build().post(&url).set("Content-Type", "application/json").send_string(&body.to_string());
            match r {
                Ok(r) => serde_json::from_reader(r.into_reader()).map_err(|e| e.to_string())?,
                Err(ureq::Error::Status(c, r)) => return Err(format!("llama-server ({c}): {}", r.into_string().unwrap_or_default().chars().take(300).collect::<String>())),
                Err(e) => return Err(format!("llama-server: {e}")),
            }
        } else if let Some(a) = Account::load(&cfg.cloudflare_file) {
            body["model"] = CHAT_MODEL.into();
            // zapas na rozumowanie, gdyby serwer pominął jego wyłączenie
            body["max_completion_tokens"] = (max_tokens + 1500).into();
            a.post(&a.chat_url(), "application/json", body.to_string().as_bytes(), Duration::from_secs(180))?
        } else {
            return Err("brak modelu do czytania opisów: uruchom fetch-game-models.ps1 -Only assistant albo podaj konto Cloudflare w ustawieniach".into());
        };
        let choices = if v["choices"].is_array() { &v["choices"] } else { &v["result"]["choices"] };
        answer(choices[0]["message"]["content"].as_str().unwrap_or(""))
    }

    /// Rozbija opis na cechy, które da się sprawdzić na obrazie.
    pub fn claims(&self, cfg: &Config, description: &str) -> Result<Vec<String>, String> {
        let schema = json!({"type": "object", "properties": {"claims": {"type": "array", "maxItems": MAX_CLAIMS, "items": {"type": "string"}}}, "required": ["claims"], "additionalProperties": false});
        let q = format!(
            "Split this description of a game picture into short statements in English that can be checked by looking at the picture: the subject, held items, clothing, parts, materials, colours. One fact per statement, only facts from the description. Leave out style, quality, mood, camera view and background.\n\nDescription: {description}"
        );
        let v = self.ask(cfg, json!([{"type": "text", "text": q}]), schema, 400)?;
        let list = v["claims"].as_array().into_iter().flatten().filter_map(|c| c.as_str()).map(|c| c.trim().trim_end_matches('.').to_string());
        Ok(list.filter(|c| is_visible_claim(c)).take(MAX_CLAIMS).collect())
    }

    /// Sprawdza na obrazie każdą cechę osobno.
    pub fn look(&self, cfg: &Config, img: &RgbaImage, claims: &[String]) -> Result<Look, String> {
        let keys: Vec<String> = (1..=claims.len()).map(|i| i.to_string()).collect();
        let props: serde_json::Map<String, Value> = keys.iter().map(|k| (k.clone(), json!({"type": "string", "enum": ["yes", "no"]}))).collect();
        let schema = json!({"type": "object", "properties": props, "required": keys, "additionalProperties": false});
        let list: String = claims.iter().zip(&keys).map(|(c, k)| format!("\n{k}. {c}")).collect();
        let q = format!("Look at the picture carefully. For each statement answer yes when it is true for the main object in the picture, otherwise no.{list}");
        let v = self.ask(cfg, json!([{"type": "image_url", "image_url": {"url": data_url(img)?}}, {"type": "text", "text": q}]), schema, 200)?;
        Ok(Look { missing: missing(claims, &v)? })
    }

    /// Dowolne pytanie tekstowe ze schematem odpowiedzi (plan gry).
    pub fn write(&self, cfg: &Config, question: String, schema: Value, max_tokens: u32) -> Result<Value, String> {
        self.ask(cfg, json!([{"type": "text", "text": question}]), schema, max_tokens)
    }
}

/// Odpowiedź bywa opakowana w blok kodu albo poprzedzona tekstem.
fn answer(text: &str) -> Result<Value, String> {
    let json = text.find('{').zip(text.rfind('}')).filter(|(a, b)| a < b).map(|(a, b)| &text[a..=b]).unwrap_or("");
    serde_json::from_str(json).map_err(|_| "model nie zwrócił odpowiedzi w oczekiwanej postaci".into())
}

fn missing(claims: &[String], v: &Value) -> Result<Vec<String>, String> {
    let mut out = vec![];
    for (i, c) in claims.iter().enumerate() {
        match v[(i + 1).to_string()].as_str().map(|a| a.trim().to_lowercase()).as_deref() {
            Some("yes") => {}
            Some("no") => out.push(c.clone()),
            _ => return Err("model nie ocenił wszystkich cech".into()),
        }
    }
    Ok(out)
}

/// Model mimo prośby dopisuje czasem ujęcie, styl albo porównanie z wersją, której nie widzi na obrazie.
fn is_visible_claim(c: &str) -> bool {
    let c = c.to_lowercase();
    let words: Vec<&str> = c.split(|x: char| !x.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    const SKIP: [&str; 24] = [
        "view", "viewed", "style", "styled", "background", "sprite", "game", "isometric", "perspective", "fantasy", "centered", "cartoon", "outlines", "art",
        "taller", "larger", "bigger", "stronger", "smaller", "thicker", "wider", "more", "than", "previous",
    ];
    words.len() > 1 && !words.iter().any(|w| SKIP.contains(w)) && !c.contains("full body")
}

fn data_url(img: &RgbaImage) -> Result<String, String> {
    let flat = image::DynamicImage::ImageRgb8(crate::sprites::flatten(img, [255; 3]));
    let small = if flat.width().max(flat.height()) > LOOK_SIDE { flat.resize(LOOK_SIDE, LOOK_SIDE, image::imageops::FilterType::Triangle) } else { flat };
    let mut b = std::io::Cursor::new(Vec::new());
    small.write_to(&mut b, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(b.into_inner())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::fake;

    fn reply(content: &str) -> (u16, String) {
        (200, json!({"choices": [{"message": {"content": content}}]}).to_string())
    }

    fn cfg(name: &str, url: String) -> Config {
        let dir = std::env::temp_dir().join(format!("truchan-assist-{name}-{}", std::process::id()));
        let c = Config::default_for(&dir);
        Account { account_id: "abc".into(), token: "t".into(), url: Some(url) }.save(&c.cloudflare_file).unwrap();
        c
    }

    #[test]
    fn claims_and_picture_are_checked_through_the_api() {
        let (url, h) = fake::serve(vec![
            reply("```json\n{\"claims\": [\"The subject is a goblin.\", \"The goblin holds a wooden club.\", \"The goblin is shown in side view.\"]}\n```"),
            reply("{\"1\": \"yes\", \"2\": \"no\"}"),
        ]);
        let c = cfg("ok", url);
        let a = Assistant::default();
        let claims = a.claims(&c, "a goblin with a wooden club, side view").unwrap();
        assert_eq!(claims, ["The subject is a goblin", "The goblin holds a wooden club"]);
        let l = a.look(&c, &RgbaImage::from_pixel(900, 600, image::Rgba([1, 2, 3, 255])), &claims).unwrap();
        assert_eq!(l.missing, ["The goblin holds a wooden club"]);
        let got = h.join().unwrap();
        assert!(got[0].0.starts_with("POST /accounts/abc/ai/v1/chat/completions "));
        let body: Value = serde_json::from_slice(&got[1].1).unwrap();
        assert_eq!(body["model"], CHAT_MODEL);
        assert!(body["messages"][0]["content"][0]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));
        let _ = std::fs::remove_dir_all(c.cloudflare_file.parent().unwrap());
    }

    #[test]
    fn unclear_answers_are_errors_not_verdicts() {
        assert!(answer("nie wiem").is_err() && answer("} {").is_err());
        let c = ["a".to_string(), "b".to_string()];
        assert!(missing(&c, &json!({"1": "yes"})).is_err());
        assert_eq!(missing(&c, &json!({"1": "Yes", "2": "no"})).unwrap(), ["b"]);
    }

    #[test]
    fn style_and_comparisons_are_not_claims() {
        for bad in ["The subject is viewed in an isometric view", "The subject is fantasy", "The tower is taller", "Goblin", "The goblin warrior is shown in full body"] {
            assert!(!is_visible_claim(bad), "{bad}");
        }
        for good in ["There is snow on the roof", "The goblin has bare feet", "The subject is a treasure chest"] {
            assert!(is_visible_claim(good), "{good}");
        }
    }
}
