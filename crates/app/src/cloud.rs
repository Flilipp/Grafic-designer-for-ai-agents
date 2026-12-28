//! Generowanie przez API Cloudflare Workers AI: ten sam FLUX.2 klein 4B, ale na serwerze, bez modeli na dysku
//! i bez karty graficznej. Konto i klucz podaje użytkownik; opis i obrazy wzorcowe trafiają wtedy do Cloudflare.
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// Początek ścieżki modelu, który działa przez API.
pub const PREFIX: &str = "cloudflare:";
pub const IMAGE_MODEL: &str = "@cf/black-forest-labs/flux-2-klein-4b";
pub const IMAGE_NAME: &str = "cloudflare-flux-2-klein-4b";
/// Model, który czyta tekst i ogląda obrazy (plan gry, zgodność z opisem).
pub const CHAT_MODEL: &str = "@cf/google/gemma-4-26b-a4b-it";
/// Początek błędu o wyczerpanym dziennym limicie: plan gry zatrzymuje się na nim, zamiast oznaczać resztę jako nieudaną.
pub const LIMIT: &str = "[limit]";
/// API przyjmuje obrazy wzorcowe mniejsze niż 512x512.
const MAX_REFERENCE: u32 = 504;
const MAX_REFERENCES: usize = 4;

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Account {
    pub account_id: String,
    pub token: String,
    /// inny adres API, np. własny pośrednik
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Klucz nie może trafić do dziennika ani komunikatu.
impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Account({}...)", self.account_id.chars().take(4).collect::<String>())
    }
}

impl Account {
    /// Zmienne środowiskowe mają pierwszeństwo przed plikiem. None = API nie jest ustawione.
    pub fn load(file: &Path) -> Option<Account> {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let mut a = std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str::<Account>(&t).ok()).unwrap_or_default();
        if let (Some(id), Some(token)) = (env("CLOUDFLARE_ACCOUNT_ID"), env("CLOUDFLARE_API_TOKEN")) {
            (a.account_id, a.token) = (id, token);
        }
        (a.account_id, a.token) = (a.account_id.trim().into(), a.token.trim().into());
        // numer konta trafia do adresu
        let ok = !a.token.is_empty() && !a.account_id.is_empty() && a.account_id.chars().all(|c| c.is_ascii_alphanumeric());
        ok.then_some(a)
    }

    /// Puste pola usuwają zapisane dane.
    pub fn save(&self, file: &Path) -> Result<(), String> {
        if self.account_id.trim().is_empty() && self.token.trim().is_empty() {
            return if file.exists() { std::fs::remove_file(file).map_err(|e| e.to_string()) } else { Ok(()) };
        }
        if !self.account_id.trim().chars().all(|c| c.is_ascii_alphanumeric()) || self.account_id.trim().is_empty() || self.token.trim().is_empty() {
            return Err("podaj numer konta (same litery i cyfry) i klucz API".into());
        }
        if let Some(d) = file.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::write(file, serde_json::to_string_pretty(self).unwrap()).map_err(|e| e.to_string())
    }

    fn base(&self) -> String {
        format!("{}/accounts/{}/ai", self.url.as_deref().unwrap_or("https://api.cloudflare.com/client/v4").trim_end_matches('/'), self.account_id)
    }

    pub fn chat_url(&self) -> String {
        format!("{}/v1/chat/completions", self.base())
    }

    /// Wysyła żądanie; chwilowe przeciążenie ponawia, resztę błędów zamienia na zrozumiały opis.
    pub fn post(&self, url: &str, content_type: &str, body: &[u8], timeout: Duration) -> Result<Value, String> {
        // systemowy pośrednik nie dotyczy własnego adresu http, np. w sieci lokalnej
        let agent = ureq::AgentBuilder::new().timeout(timeout).try_proxy_from_env(url.starts_with("https://")).build();
        let mut tries = 0;
        loop {
            crate::jobs::check()?;
            let r = agent.post(url).set("Authorization", &format!("Bearer {}", self.token)).set("Content-Type", content_type).send_bytes(body);
            let (code, text) = match r {
                Ok(r) => return read(r).and_then(|t| serde_json::from_str(&t).map_err(|e| format!("API Cloudflare zwróciło niezrozumiałą odpowiedź: {e}"))),
                Err(ureq::Error::Status(code, r)) => (code, read(r).unwrap_or_default()),
                Err(e) => return Err(format!("brak połączenia z API Cloudflare: {e}")),
            };
            let busy = matches!(code, 408 | 500 | 502 | 503 | 504) || (code == 429 && !out_of_quota(&text));
            if busy && tries < 3 {
                tries += 1;
                for _ in 0..tries * 20 {
                    crate::jobs::check()?;
                    std::thread::sleep(Duration::from_millis(200));
                }
                continue;
            }
            return Err(explain(code, &text));
        }
    }

    /// Obraz w rozdzielczości `w` x `h`. Kroków jest zawsze 4, tyle ustala API.
    pub fn image(&self, prompt: &str, w: u32, h: u32, seed: i64, references: &[String]) -> Result<image::RgbImage, String> {
        let (aw, ah) = api_size(w, h)?;
        let mut form = Form::new();
        form.text("prompt", prompt);
        form.text("width", &aw.to_string());
        form.text("height", &ah.to_string());
        form.text("seed", &seed.to_string());
        for (i, r) in references.iter().take(MAX_REFERENCES).enumerate() {
            form.png(&format!("input_image_{i}"), &reference(r)?);
        }
        let (content_type, body) = form.finish();
        let v = self.post(&format!("{}/run/{IMAGE_MODEL}", self.base()), &content_type, &body, Duration::from_secs(180))?;
        let b64 = v["result"]["image"].as_str().or(v["image"].as_str()).ok_or("API Cloudflare nie zwróciło obrazu")?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|e| format!("API Cloudflare zwróciło uszkodzony obraz: {e}"))?;
        let img = image::load_from_memory(&bytes).map_err(|e| format!("API Cloudflare zwróciło uszkodzony obraz: {e}"))?.to_rgb8();
        Ok(if img.dimensions() == (w, h) { img } else { image::imageops::resize(&img, w, h, image::imageops::FilterType::Lanczos3) })
    }
}

fn read(r: ureq::Response) -> Result<String, String> {
    use std::io::Read;
    let mut b = Vec::new();
    // `into_string` kończy na 10 MB, a duży obraz w base64 bywa większy
    r.into_reader().take(64 << 20).read_to_end(&mut b).map_err(|e| format!("przerwane połączenie z API: {e}"))?;
    String::from_utf8(b).map_err(|e| e.to_string())
}

fn codes(text: &str) -> Vec<i64> {
    let v: Value = serde_json::from_str(text).unwrap_or_default();
    v["errors"].as_array().into_iter().flatten().filter_map(|e| e["code"].as_i64()).collect()
}

fn out_of_quota(text: &str) -> bool {
    // kody 3036 i 4006 oznaczają dzienny limit; opis sprawdzamy na wypadek zmiany numeru
    codes(text).iter().any(|c| [3036, 4006].contains(c)) || text.to_lowercase().contains("daily free allocation")
}

fn explain(code: u16, text: &str) -> String {
    if out_of_quota(text) {
        return format!("{LIMIT} wyczerpany darmowy dzienny limit API Cloudflare; odnawia się o północy UTC (1:00 w Polsce zimą, 2:00 latem)");
    }
    let v: Value = serde_json::from_str(text).unwrap_or_default();
    let msg = v["errors"][0]["message"].as_str().or(v["error"]["message"].as_str()).unwrap_or(text).chars().take(300).collect::<String>();
    match code {
        401 | 403 => format!("API Cloudflare odrzuciło dostęp ({code}): sprawdź numer konta i klucz z uprawnieniem Workers AI. {msg}"),
        429 => format!("API Cloudflare jest teraz przeciążone, spróbuj później. {msg}"),
        _ => format!("błąd API Cloudflare ({code}): {msg}"),
    }
}

/// API liczy każdy obraz jak co najmniej 1 megapiksel, więc małe obrazy zamawiamy większe i zmniejszamy: za tę samą cenę są dokładniejsze.
fn api_size(w: u32, h: u32) -> Result<(u32, u32), String> {
    let mut k = 1;
    while w * h * (k + 1) * (k + 1) <= 1024 * 1024 {
        k += 1;
    }
    let (aw, ah) = (w * k, h * k);
    if !(256..=1920).contains(&aw) || !(256..=1920).contains(&ah) {
        return Err(format!("API Cloudflare nie zrobi obrazu {w}x{h}; boki mogą mieć od 256 do 1920 px"));
    }
    Ok((aw, ah))
}

fn reference(path: &str) -> Result<Vec<u8>, String> {
    let img = image::open(path).map_err(|e| format!("{path}: {e}"))?.to_rgb8();
    let img = image::DynamicImage::ImageRgb8(img);
    let img = if img.width().max(img.height()) > MAX_REFERENCE { img.resize(MAX_REFERENCE, MAX_REFERENCE, image::imageops::FilterType::Lanczos3) } else { img };
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Formularz multipart/form-data.
struct Form {
    boundary: String,
    body: Vec<u8>,
}

impl Form {
    fn new() -> Form {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        Form { boundary: format!("----form{n:032x}"), body: Vec::new() }
    }

    fn part(&mut self, header: &str, data: &[u8]) {
        self.body.extend(format!("--{}\r\nContent-Disposition: form-data; {header}\r\n\r\n", self.boundary).bytes());
        self.body.extend(data);
        self.body.extend(b"\r\n");
    }

    fn text(&mut self, name: &str, value: &str) {
        self.part(&format!("name=\"{name}\""), value.as_bytes());
    }

    fn png(&mut self, name: &str, data: &[u8]) {
        self.part(&format!("name=\"{name}\"; filename=\"{name}.png\"\r\nContent-Type: image/png"), data);
    }

    fn finish(mut self) -> (String, Vec<u8>) {
        self.body.extend(format!("--{}--\r\n", self.boundary).bytes());
        (format!("multipart/form-data; boundary={}", self.boundary), self.body)
    }
}

/// Mały serwer HTTP udający API w testach: każde żądanie dostaje kolejną odpowiedź z listy, a na końcu zwraca, co przyszło.
#[cfg(test)]
pub mod fake {
    use std::io::{BufRead, BufReader, Read, Write};

    pub fn serve(replies: Vec<(u16, String)>) -> (String, std::thread::JoinHandle<Vec<(String, Vec<u8>)>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            replies
                .into_iter()
                .map(|(code, body)| {
                    let (mut s, _) = l.accept().unwrap();
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let (mut head, mut len) = (String::new(), 0);
                    loop {
                        let mut line = String::new();
                        r.read_line(&mut line).unwrap();
                        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                            len = n.trim().parse().unwrap();
                        }
                        if line.trim().is_empty() {
                            break;
                        }
                        head.push_str(&line);
                    }
                    let mut b = vec![0; len];
                    r.read_exact(&mut b).unwrap();
                    write!(s, "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                    (head, b)
                })
                .collect()
        });
        (url, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(url: String) -> Account {
        Account { account_id: "abc123".into(), token: "tajny".into(), url: Some(url) }
    }

    fn png(w: u32, h: u32) -> String {
        let mut b = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(w, h, image::Rgb([10, 200, 30])).write_to(&mut b, image::ImageFormat::Png).unwrap();
        base64::engine::general_purpose::STANDARD.encode(b.into_inner())
    }

    #[test]
    fn image_request_has_the_documented_fields_and_small_references() {
        let (url, h) = fake::serve(vec![(200, format!("{{\"result\":{{\"image\":\"{}\"}},\"success\":true}}", png(1024, 1024)))]);
        let f = std::env::temp_dir().join(format!("truchan-ref-{}.png", std::process::id()));
        image::RgbImage::new(1024, 700).save(&f).unwrap();
        let img = account(url).image("a goblin", 512, 512, 7, &[f.to_string_lossy().into_owned()]).unwrap();
        assert_eq!(img.dimensions(), (512, 512), "wynik ma zamówiony rozmiar");
        let (head, body) = h.join().unwrap().remove(0);
        assert!(head.starts_with("POST /accounts/abc123/ai/run/@cf/black-forest-labs/flux-2-klein-4b ") && head.contains("Bearer tajny"), "{head}");
        let text = String::from_utf8_lossy(&body);
        for part in ["name=\"prompt\"\r\n\r\na goblin\r\n", "name=\"width\"\r\n\r\n1024\r\n", "name=\"height\"\r\n\r\n1024\r\n", "name=\"seed\"\r\n\r\n7\r\n", "name=\"input_image_0\""] {
            assert!(text.contains(part), "brak {part}");
        }
        let start = body.windows(8).position(|w| w == b"\x89PNG\r\n\x1a\n").unwrap();
        let r = image::load_from_memory(&body[start..]).unwrap();
        assert!(r.width() < 512 && r.height() < 512 && r.width() > 400);
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn errors_are_explained_and_the_key_is_never_shown() {
        let quota = r#"{"errors":[{"code":3036,"message":"you have used up your daily free allocation of 10,000 neurons"}]}"#;
        let (url, h) = fake::serve(vec![(429, quota.into())]);
        let e = account(url).image("x", 512, 512, 1, &[]).unwrap_err();
        assert!(e.starts_with(LIMIT), "limit nie jest ponawiany: {e}");
        h.join().unwrap();
        let (url, h) = fake::serve(vec![(401, r#"{"errors":[{"code":10000,"message":"Authentication error"}]}"#.into())]);
        let a = account(url);
        let e = a.image("x", 512, 512, 1, &[]).unwrap_err();
        assert!(e.contains("klucz") && !e.contains("tajny") && !format!("{a:?}").contains("tajny"));
        h.join().unwrap();
    }

    #[test]
    fn small_images_are_ordered_bigger_for_the_same_price() {
        assert_eq!(api_size(512, 512), Ok((1024, 1024)));
        assert_eq!(api_size(768, 768), Ok((768, 768)));
        assert_eq!(api_size(256, 512), Ok((512, 1024)));
        assert!(api_size(4096, 4096).is_err() && api_size(64, 4096).is_err());
    }

    #[test]
    fn account_is_saved_checked_and_removed() {
        let f = std::env::temp_dir().join(format!("truchan-cf-{}.json", std::process::id()));
        assert!(Account { account_id: "../x".into(), token: "t".into(), url: None }.save(&f).is_err());
        Account { account_id: " abc ".into(), token: "t\n".into(), url: None }.save(&f).unwrap();
        let a = Account::load(&f).unwrap();
        assert_eq!((a.account_id.as_str(), a.token.as_str()), ("abc", "t"));
        Account::default().save(&f).unwrap();
        assert!(!f.exists());
    }
}
