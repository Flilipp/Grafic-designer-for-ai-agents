//! Serwer MCP (JSON-RPC 2.0): stdio oraz HTTP (POST /mcp i legacy SSE: GET /sse + POST /messages).
use crate::core::{Core, GenRequest};
use crate::jobs;
use base64::Engine;
use serde_json::{json, Value};
use std::sync::Arc;

pub fn tools() -> Value {
    let refs = json!({"type":"array","description":"Obrazy referencyjne (używany jest pierwszy)","items":{"type":"object",
        "properties":{"path":{"type":"string"},"mode":{"type":"string","enum":["img2img","style","canny","depth","structure","subject"],"description":"subject = zachowaj ten sam obiekt (FLUX.2 klein; można podać kilka obrazów); style = img2img o niskiej sile (brak IP-Adapter); canny/depth/structure = ControlNet (model w models/controlnet; obraz referencyjny musi być gotową mapą krawędzi/głębi)"},"strength":{"type":"number","minimum":0,"maximum":1}},
        "required":["path"]}});
    let basic = json!([
      {"name":"generate_asset","description":"Generuje obraz z promptu i opcjonalnych referencji. mode=auto zwraca szybki szkic (512px) z podpowiedzią kolejnego kroku; final = pełna rozdzielczość. Wywołanie trwa od sekund do minut.",
       "inputSchema":{"type":"object","properties":{
         "prompt":{"type":"string"},"negative":{"type":"string"},
         "mode":{"type":"string","enum":["auto","draft","final"],"default":"auto"},
         "style":{"type":"string","description":"realistic|fantasy|texture|concept lub własny preset (get_system_capabilities.styles)"},
         "width":{"type":"integer"},"height":{"type":"integer"},"seed":{"type":"integer"},"steps":{"type":"integer"},"transparent":{"type":"boolean","description":"wynik bez tła: PNG RGBA z wyciętym obiektem (model segmentacji ISNet). Do pojedynczych obiektów, postaci, ikon i sprite'ów; oryginał z tłem zostaje jako source.png. Nie dotyczy stylu texture."},"cfg":{"type":"number","description":"guidance; domyślnie 1.0 (modele destylowane) lub 7.0; LoRA w prompcie: <lora:nazwa:waga>"},
         "model":{"type":"string","description":"nazwa z list_models"},"references":refs,
         "tags":{"type":"array","items":{"type":"string"}},"parent_id":{"type":"string"},
         "hires_scale":{"type":"number","description":"1<k<=4: dopracowanie w k razy większej rozdzielczości z zachowaniem kompozycji (szkic -> final)"},"hires_strength":{"type":"number","description":"0.05..1, domyślnie 0.4; niżej = wierniej szkicowi"},"attempts":{"type":"integer","minimum":1,"maximum":5,"description":"ile razy ponowić z innym seedem, gdy kontrola jakości wykryje wadę (działa z transparent); domyślnie 2, przy podanym seed 1"},"checks":{"type":"array","items":{"type":"string"},"description":"cechy po angielsku, które muszą być widoczne, np. ['The goblin holds a wooden club']; bez tego model sam wybierze je z promptu, [] wyłącza sprawdzanie zgodności z opisem (działa, gdy get_system_capabilities.assistant nie jest null)"},"tileable":{"type":"boolean","description":"natywnie bezszwowy wynik (--circular); domyślnie true dla style=texture"}},
         "required":["prompt"]}},
      {"name":"search_existing_assets","description":"Szuka już wygenerowanych grafik w lokalnym manifeście (prompt, tagi, styl). Używaj przed generowaniem, żeby nie duplikować pracy.",
       "inputSchema":{"type":"object","properties":{"query":{"type":"string"},"tag":{"type":"string"},"style":{"type":"string"},"limit":{"type":"integer","default":20}}}},
      {"name":"upscale_asset","description":"Powiększa zasób 4x modelem ESRGAN (nowy zasób z parent_id). Użyj po zatwierdzeniu szkicu.",
       "inputSchema":{"type":"object","properties":{"id":{"type":"string"},"model":{"type":"string","description":"nazwa modelu ESRGAN z list_models (domyślnie pierwszy)"},"repeats":{"type":"integer","enum":[1,2],"default":1,"description":"1 = 4x, 2 = 16x"}},"required":["id"]}},
      {"name":"process_game_asset","description":"Obróbka pod silnik gry: seamless (bezszwowe kafelkowanie), pbr (mapy normal/roughness/height), alpha (wycięcie jednolitego tła do PNG z alfą; prompt powinien dawać jednolite tło). Pliki trafiają do folderu zasobu, ścieżki do manifestu.",
       "inputSchema":{"type":"object","properties":{"id":{"type":"string"},"operations":{"type":"array","items":{"type":"string","enum":["seamless","pbr","alpha"]}},"alpha_tolerance":{"type":"number","default":30}},"required":["id","operations"]}},
      {"name":"save_style_preset","description":"Zapisuje profil stylu projektu (słowa kluczowe, LoRA, opcjonalny obraz stylu), używany potem jako generate_asset.style.",
       "inputSchema":{"type":"object","properties":{"name":{"type":"string"},"keywords":{"type":"string"},"negative":{"type":"string"},"loras":{"type":"array","items":{"type":"object","properties":{"name":{"type":"string"},"weight":{"type":"number"}},"required":["name","weight"]}},"reference_image":{"type":"string"}},"required":["name","keywords"]}},
      {"name":"generate_model_3d","description":"Tworzy model 3D (GLB + OBJ z teksturą albo kolorami wierzchołków, gładkimi normalnymi i szczelną siatką, TripoSR); w odpowiedzi jest arkusz z czterema widokami modelu z opisu tekstowego albo z istniejącego zasobu (asset_id). Obiekt musi dać się wyciąć z jednolitego tła; przy prompcie aplikacja sama generuje obraz na białym tle. Trwa od kilkudziesięciu sekund do kilku minut.",
       "inputSchema":{"type":"object","properties":{"prompt":{"type":"string","description":"opis jednego obiektu, np. 'wooden treasure chest'"},"asset_id":{"type":"string"},"seed":{"type":"integer"},"model":{"type":"string"},"faces":{"type":"integer","description":"docelowa liczba trójkątów, domyślnie 20000, 0 = bez redukcji"},"resolution":{"type":"integer","description":"marching cubes 64..512, domyślnie 384"},"threshold":{"type":"number","description":"próg gęstości marching cubes, domyślnie 25; obniż (3-10), gdy bryła wychodzi wydrążona lub chuda (np. błyszczące, nasycone obiekty)"},"texture_res":{"type":"integer","description":"tekstura 256..4096, domyślnie 1024; 0 = kolory wierzchołków"},"alpha_tolerance":{"type":"number","default":40},"tags":{"type":"array","items":{"type":"string"}}}}},
      {"name":"generate_animation","description":"Animacja klatkowa postaci lub obiektu: z obrazu (asset_id) albo opisu (prompt) robi serię klatek PNG bez tła, arkusz sprite'ów (sheet.png), opis JSON (układ Aseprite) i GIF. Metoda poses: FLUX.2 klein rysuje każdą klatkę jako nową pozę tej samej postaci (gotowe pozy ma chód, bieg i atak (nazwij broń w motion), dla innych ruchów podaj `poses`); najlepiej trzyma wygląd. Metoda video: Wan 2.2 TI2V 5B (get_system_capabilities.animation_ready), dla płynnych ruchów i efektów. asset.quality to wynik automatycznej kontroli (passed, issues). W odpowiedzi jest arkusz: sprawdź, czy ruch i sylwetka są poprawne, bo tego automat nie ocenia.",
       "inputSchema":{"type":"object","properties":{"asset_id":{"type":"string","description":"obraz postaci, najlepiej z transparent=true i całą sylwetką w kadrze"},"prompt":{"type":"string","description":"opis postaci po angielsku, gdy nie ma asset_id"},"motion":{"type":"string","description":"jeden powtarzalny ruch po angielsku, np. 'walking in place, side view', 'idle breathing', 'swinging a sword'"},"method":{"type":"string","enum":["auto","poses","video"],"default":"auto","description":"auto = poses dla chodu, biegu, ataku i własnej listy poses, inaczej video"},"poses":{"type":"array","items":{"type":"string"},"minItems":2,"maxItems":16,"description":"pozy po angielsku, jedna na klatkę; opisz ręce, nogi i tułów, a @source wstawia obraz źródłowy bez zmian, np. ['raising the club high above the head with both hands', 'swinging the club down in front of the body']"},"keep":{"type":"string","description":"tylko poses: szczegóły po angielsku, które mają zostać w każdej klatce, gdy model je zmienia, np. 'bare feet on both legs'"},"frames":{"type":"integer","default":8,"minimum":2,"maximum":64,"description":"tylko video; w metodzie poses klatek jest tyle, ile póz"},"fps":{"type":"number","default":10},"loop":{"type":"boolean","default":true,"description":"powtarzalny ruch zszyty w pętlę; false dla ataku albo śmierci"},"frame_size":{"type":"integer","default":256,"description":"dłuższy bok klatki w px, 16..1024"},"attempts":{"type":"integer","minimum":1,"maximum":5,"description":"ile razy ponowić z innym seedem, gdy kontrola jakości wykryje wadę; domyślnie 2, przy podanym seed 1"},"video_frames":{"type":"integer","default":33,"description":"długość wideo źródłowego (24 kl./s), postać 4n+1, 5..121; więcej = dłuższy ruch i dłuższe liczenie"},"steps":{"type":"integer"},"cfg":{"type":"number"},"seed":{"type":"integer"},"model":{"type":"string","description":"nazwa modelu wideo z list_models"},"tags":{"type":"array","items":{"type":"string"}}}}},
      {"name":"generate_variants","description":"Ten sam obiekt w kilku wersjach z zachowaniem wyglądu: skiny, poziomy ulepszeń wieży, widoki z różnych stron. Wymaga modelu FLUX.2 klein. Każdy wariant to osobny zasób z parent_id. asset.quality mówi, czy wariant naprawdę różni się od wzorca; zgodność z opisem oceń na miniaturze.",
       "inputSchema":{"type":"object","properties":{"asset_id":{"type":"string"},"variants":{"type":"array","items":{"type":"string"},"description":"po angielsku, np. ['made of ice', 'golden, with red flags']; razem z presetem najwyżej 16"},"preset":{"type":"string","enum":["upgrade_levels","directions_4","directions_8"]},"seed":{"type":"integer"},"model":{"type":"string"},"attempts":{"type":"integer","minimum":1,"maximum":5,"description":"ile razy ponowić z innym seedem, gdy kontrola jakości wykryje wadę; domyślnie 2, przy podanym seed 1"},"transparent":{"type":"boolean","description":"domyślnie jak w zasobie źródłowym"},"tags":{"type":"array","items":{"type":"string"}}},"required":["asset_id"]}},
      {"name":"generate_tileset","description":"16 pasujących do siebie kafelków mapy z dwóch tekstur: kind=path (droga: proste, zakręty, skrzyżowania, końce) albo kind=terrain (brzeg dwóch terenów, np. trawa i woda). Zwraca arkusz, osobne pliki, JSON z numeracją i przykładową mapę. Nie wymaga dodatkowych modeli.",
       "inputSchema":{"type":"object","properties":{"kind":{"type":"string","enum":["path","terrain"],"default":"path"},"ground_asset_id":{"type":"string"},"ground_prompt":{"type":"string","description":"podłoże, np. 'short green grass'"},"over_asset_id":{"type":"string"},"over_prompt":{"type":"string","description":"droga albo drugi teren, np. 'dry dirt', 'clear water'"},"tile_size":{"type":"integer","default":128,"description":"16..512"},"path_width":{"type":"number","default":0.5,"description":"szerokość drogi jako część kafelka, 0.2..0.8"},"roughness":{"type":"number","default":0.5,"description":"0 = gładki brzeg, 1 = postrzępiony"},"edge":{"type":"number","default":0.3,"description":"przyciemnienie wzdłuż brzegu, 0..1"},"seed":{"type":"integer"},"model":{"type":"string"},"tags":{"type":"array","items":{"type":"string"}}}}},
      {"name":"get_system_capabilities","description":"Stan sprzętu (GPU/VRAM/profil), workera, kolejki i liczba modeli.","inputSchema":{"type":"object","properties":{}}},
      {"name":"list_models","description":"Lokalne modele: checkpointy, LoRA, VAE, enkodery tekstu, upscalery.","inputSchema":{"type":"object","properties":{}}}
    ]);
    let Value::Array(mut all) = basic else { unreachable!() };
    all.extend(plan_and_job_tools());
    Value::Array(all)
}

/// Osobno, bo jedna lista przekracza limit zagnieżdżenia makra `json!`.
fn plan_and_job_tools() -> Vec<Value> {
    let Value::Array(v) = json!([
      {"name":"make_game_plan","description":"Plan grafik do całej gry. Z samego `description` listę układa model językowy (get_system_capabilities.assistant; trwa do kilku minut, najlepiej po angielsku). Jako agent możesz ułożyć lepszą listę i podać ją w `items` (wtedy model nie jest potrzebny). Z `id` zmieniasz istniejący plan: gotowe obrazy zostają przy pozycjach, które się nie zmieniły. Niczego jeszcze nie rysuje; potem użyj run_game_plan.",
       "inputSchema":{"type":"object","properties":{"description":{"type":"string","description":"opis gry"},"style":{"type":"string","description":"wspólny styl po angielsku, np. 'hand-painted fantasy cartoon, bold outlines'"},"id":{"type":"string"},
         "items":{"type":"array","maxItems":60,"description":"kolejność ma znaczenie: obiekt musi być przed swoimi wersjami i animacjami","items":{"type":"object","properties":{
           "name":{"type":"string"},"kind":{"type":"string","enum":["object","variants","animation","tileset"]},
           "prompt":{"type":"string","description":"object: wygląd po angielsku, bez stylu; dla postaci dodaj 'full body, side view'"},
           "source":{"type":"string","description":"variants, animation: name wcześniejszego obiektu"},
           "variants":{"type":"array","items":{"type":"string"},"description":"variants: widoczne zmiany, np. ['made of ice']"},
           "motion":{"type":"string","description":"animation: jak w generate_animation"},"poses":{"type":"array","items":{"type":"string"}},"keep":{"type":"string"},"loop":{"type":"boolean"},
           "ground":{"type":"string","description":"tileset: podłoże"},"over":{"type":"string","description":"tileset: droga albo drugi teren"},"tiles":{"type":"string","enum":["path","terrain"]}},"required":["name","kind"]}}}}},
      {"name":"get_game_plan","description":"Stan planu gry: pozycje, ich status (todo|partial|done|failed), pliki, błędy i uwagi kontroli jakości. Bez `id` lista planów.","inputSchema":{"type":"object","properties":{"id":{"type":"string"}}}},
      {"name":"run_game_plan","description":"Robi w tle brakujące grafiki z planu, jedna po drugiej; od razu zwraca numer zadania do get_jobs i cancel_job. Po przerwie, błędzie albo wyczerpaniu limitu API uruchom ponownie: zrobi tylko to, czego brakuje.","inputSchema":{"type":"object","properties":{"id":{"type":"string"},"only":{"type":"array","items":{"type":"string"},"description":"tylko te pozycje (name)"},"redo":{"type":"boolean","description":"zrób od nowa także gotowe pozycje"},"attempts":{"type":"integer","minimum":1,"maximum":5}},"required":["id"]}},
      {"name":"start_job","description":"Uruchamia w tle inne narzędzie i od razu zwraca numer zadania, więc długie generowanie nie blokuje rozmowy. Zadania idą po kolei. Znikają po zamknięciu programu, ale gotowe obrazy zostają w bibliotece.","inputSchema":{"type":"object","properties":{"tool":{"type":"string","enum":BACKGROUND},"arguments":{"type":"object"}},"required":["tool","arguments"]}},
      {"name":"get_jobs","description":"Postęp zadań w tle: status (queued|running|done|failed|cancelled), ukończone i wszystkie obrazy (done/total), bieżący krok, czas, szacowany czas do końca (left_secs) i wynik. Bez `id` wszystkie, od najnowszego. Nie odpytuj częściej niż co kilkanaście sekund.","inputSchema":{"type":"object","properties":{"id":{"type":"string"}}}},
      {"name":"cancel_job","description":"Przerywa zadanie w tle. Obrazy ukończone przed przerwaniem zostają.","inputSchema":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}}
    ]) else { unreachable!() };
    v
}

/// Narzędzia, które trwają długo i mogą iść do kolejki.
const BACKGROUND: [&str; 8] = ["generate_asset", "generate_animation", "generate_variants", "generate_tileset", "generate_model_3d", "upscale_asset", "process_game_asset", "make_game_plan"];

/// Wynik narzędzia bez obrazów: te agent ogląda przez ścieżki z odpowiedzi.
fn background_result(out: Value) -> Result<Value, String> {
    let body = out["content"][0]["text"].as_str().and_then(|t| serde_json::from_str::<Value>(t).ok()).unwrap_or_default();
    if out["isError"] == true { Err(body["error"].as_str().unwrap_or("nieznany błąd").into()) } else { Ok(body) }
}

fn reply(r: Result<Value, String>) -> Value {
    match r {
        Ok(v) => text(&v, false),
        Err(e) => text(&json!({"error": e}), true),
    }
}

/// Narzędzia, które potrzebują kolejki; reszta jest w `call_tool`.
fn call_with_jobs(core: &Arc<Core>, name: &str, args: Value) -> Value {
    let id = args["id"].as_str().unwrap_or("").to_string();
    let started = |job: String| json!({"job_id": job, "next_step": "sprawdzaj postęp przez get_jobs z tym id"});
    match name {
        "start_job" => {
            let tool = args["tool"].as_str().unwrap_or("").to_string();
            if !BACKGROUND.contains(&tool.as_str()) {
                return reply(Err(format!("nie można uruchomić w tle narzędzia '{tool}'; dostępne: {}", BACKGROUND.join(", "))));
            }
            let a = args["arguments"].clone();
            let title = ["prompt", "motion", "description", "asset_id", "id"].iter().find_map(|k| a[*k].as_str()).unwrap_or("").chars().take(60).collect::<String>();
            reply(Ok(started(jobs::submit(core, format!("{tool}: {title}"), move |c| background_result(call_tool(c, &tool, a))))))
        }
        "run_game_plan" => match serde_json::from_value::<crate::plan::RunRequest>(args) {
            Err(e) => reply(Err(format!("niepoprawne argumenty: {e}"))),
            Ok(req) => reply(core.get_plan(&req.id).map(|p| started(jobs::submit(core, format!("plan: {}", p.title()), move |c| c.run_plan(req))))),
        },
        "get_jobs" if id.is_empty() => reply(Ok(json!(core.jobs.list()))),
        "get_jobs" => reply(core.jobs.get(&id).map(|j| json!(j)).ok_or_else(|| format!("nie ma zadania '{id}'"))),
        "cancel_job" => reply(core.jobs.cancel(&id).map(|j| json!(j))),
        _ => call_tool(core, name, args),
    }
}

fn text(v: &Value, is_error: bool) -> Value {
    json!({"content":[{"type":"text","text":serde_json::to_string_pretty(v).unwrap()}],"isError":is_error})
}

/// Dokłada obraz do odpowiedzi, żeby agent widział wynik bez czytania pliku.
fn attach(out: &mut Value, path: &str) {
    if let Ok(b) = std::fs::read(path) {
        let data = base64::engine::general_purpose::STANDARD.encode(b);
        out["content"].as_array_mut().unwrap().push(json!({"type":"image","data":data,"mimeType":"image/png"}));
    }
}

fn set_reply(r: Result<crate::gamesets::SetReply, String>) -> Value {
    match r {
        Ok(r) => {
            let mut out = text(&json!(r), false);
            attach(&mut out, &r.preview);
            out
        }
        Err(e) => text(&json!({"error": e}), true),
    }
}

fn call_tool(core: &Core, name: &str, args: Value) -> Value {
    match name {
        "get_system_capabilities" => text(&core.capabilities(), false),
        "list_models" => text(&json!(core.list_models()), false),
        "search_existing_assets" => {
            let g = |k: &str| args.get(k).and_then(|v| v.as_str());
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
            text(&json!(core.search(g("query").unwrap_or(""), g("tag"), g("style"), limit)), false)
        }
        "upscale_asset" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let repeats = args.get("repeats").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            match core.upscale(id, args.get("model").and_then(|v| v.as_str()), repeats) {
                Ok(r) => text(&json!(r), false),
                Err(e) => text(&json!({"error": e}), true),
            }
        }
        "process_game_asset" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let ops: Vec<String> = args.get("operations").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let tol = args.get("alpha_tolerance").and_then(|v| v.as_f64()).unwrap_or(30.0) as f32;
            match core.process(id, &ops, tol) {
                Ok((a, files)) => text(&json!({"asset": a, "created_files": files}), false),
                Err(e) => text(&json!({"error": e}), true),
            }
        }
        "generate_model_3d" => match serde_json::from_value::<crate::core::Model3dRequest>(args) {
            Err(e) => text(&json!({"error": format!("niepoprawne argumenty: {e}")}), true),
            Ok(req) => match core.generate_model_3d(req) {
                Ok(r) => {
                    let mut out = text(&json!(r), false);
                    // arkusz z czterema widokami: agent widzi model bez otwierania GLB
                    if let Some(Ok(b)) = r.preview.as_ref().map(std::fs::read) {
                        let data = base64::engine::general_purpose::STANDARD.encode(b);
                        out["content"].as_array_mut().unwrap().push(json!({"type":"image","data":data,"mimeType":"image/png"}));
                    }
                    out
                }
                Err(e) => text(&json!({"error": e}), true),
            },
        },
        "generate_animation" => match serde_json::from_value(args) {
            Err(e) => text(&json!({"error": format!("niepoprawne argumenty: {e}")}), true),
            Ok(req) => set_reply(core.generate_animation(req)),
        },
        "generate_tileset" => match serde_json::from_value(args) {
            Err(e) => text(&json!({"error": format!("niepoprawne argumenty: {e}")}), true),
            Ok(req) => set_reply(core.generate_tileset(req)),
        },
        "generate_variants" => match serde_json::from_value(args) {
            Err(e) => text(&json!({"error": format!("niepoprawne argumenty: {e}")}), true),
            Ok(req) => match core.generate_variants(req) {
                Err(e) => text(&json!({"error": e}), true),
                Ok(r) => {
                    let mut out = text(&json!(r), false);
                    r.items.iter().for_each(|i| attach(&mut out, &i.asset.thumb_path));
                    out
                }
            },
        },
        "make_game_plan" => match serde_json::from_value(args) {
            Err(e) => text(&json!({"error": format!("niepoprawne argumenty: {e}")}), true),
            Ok(req) => reply(core.make_plan(req).map(|p| core.plan_status(&p))),
        },
        "get_game_plan" => match args["id"].as_str() {
            Some(id) => reply(core.get_plan(id).map(|p| core.plan_status(&p))),
            None => {
                let short = |p: &crate::plan::Plan| { let s = core.plan_status(p); json!({"id": p.id, "description": p.description, "done": s["done"], "total": s["total"]}) };
                text(&json!(core.plans().iter().map(short).collect::<Vec<_>>()), false)
            }
        },
        "save_style_preset" => match serde_json::from_value::<crate::core::StylePreset>(args) {
            Err(e) => text(&json!({"error": format!("niepoprawne argumenty: {e}")}), true),
            Ok(p) => match core.save_style(&p) {
                Ok(()) => text(&json!({"saved": p.name}), false),
                Err(e) => text(&json!({"error": e}), true),
            },
        },
        "generate_asset" => match serde_json::from_value::<GenRequest>(args) {
            Err(e) => text(&json!({"error": format!("niepoprawne argumenty: {e}")}), true),
            Ok(req) => match core.generate(req) {
                Err(e) => text(&json!({"error": e}), true),
                Ok(r) => {
                    let mut out = text(&json!(r), false);
                    // Miniatura w odpowiedzi: agent widzi wynik bez czytania pliku.
                    if let Ok(b) = std::fs::read(&r.asset.thumb_path) {
                        let data = base64::engine::general_purpose::STANDARD.encode(b);
                        out["content"].as_array_mut().unwrap().push(json!({"type":"image","data":data,"mimeType":"image/png"}));
                    }
                    out
                }
            },
        },
        _ => text(&json!({"error": format!("nieznane narzędzie '{name}'")}), true),
    }
}

/// Obsługa jednej wiadomości JSON-RPC. `None` dla powiadomień (bez odpowiedzi).
pub fn handle(core: &Arc<Core>, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method")?.as_str()?;
    let reply = |r: Result<Value, (i32, String)>| {
        let id = id.clone()?; // brak id = powiadomienie
        Some(match r {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err((code, message)) => json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}),
        })
    };
    match method {
        "initialize" => reply(Ok(json!({
            "protocolVersion": req["params"]["protocolVersion"].as_str().unwrap_or("2025-03-26"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "truchan", "version": env!("CARGO_PKG_VERSION")}
        }))),
        "ping" => reply(Ok(json!({}))),
        "tools/list" => reply(Ok(json!({"tools": tools()}))),
        "tools/call" => {
            let p = &req["params"];
            let name = p["name"].as_str().unwrap_or("");
            reply(Ok(call_with_jobs(core, name, p.get("arguments").cloned().unwrap_or(json!({})))))
        }
        m if m.starts_with("notifications/") => None,
        m => reply(Err((-32601, format!("nieznana metoda: {m}")))),
    }
}

/// Pojedyncza wiadomość albo tablica (batch JSON-RPC). `None` gdy same powiadomienia.
pub fn handle_any(core: &Arc<Core>, req: &Value) -> Option<Value> {
    match req.as_array() {
        Some(items) if items.is_empty() => Some(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"pusty batch"}})),
        Some(items) => {
            let out: Vec<Value> = items.iter().filter_map(|r| handle(core, r)).collect();
            (!out.is_empty()).then(|| Value::Array(out))
        }
        None => handle(core, req),
    }
}

/// Transport stdio: jedna wiadomość JSON na linię.
pub fn serve_stdio(core: Arc<Core>) {
    use std::io::{BufRead, Write};
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(&line) {
            Ok(v) => handle_any(&core, &v),
            Err(e) => Some(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":e.to_string()}})),
        };
        if let Some(r) = resp {
            let _ = writeln!(out, "{r}");
            let _ = out.flush();
        }
    }
}

// ---------- HTTP ----------
use axum::{
    extract::{Query, Request, State},
    http::{header, StatusCode},
    middleware::{from_fn_with_state, Next},
    response::{sse::Event, IntoResponse, Response, Sse},
    routing::{get, post},
    Json, Router,
};
use std::{collections::HashMap, convert::Infallible, sync::Mutex};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio_stream::{wrappers::UnboundedReceiverStream, StreamExt};

struct Http {
    core: Arc<Core>,
    sessions: Mutex<HashMap<String, UnboundedSender<(String, String)>>>,
    next: std::sync::atomic::AtomicU64,
}

/// Ochrona przed DNS rebinding i żądaniami ze stron WWW: serwer nie ma uwierzytelniania, więc przyjmujemy
/// wyłącznie nagłówek Host równy adresowi lokalnemu oraz brak (albo lokalny) Origin.
async fn local_only(State(port): State<u16>, req: Request, next: Next) -> Response {
    // w osobnym bloku: pożyczka `req` nie może przeżyć `.await` (Body nie jest Sync, future przestałby być Send)
    let (host_ok, origin_ok) = {
        let h = |name| req.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        (
            h(header::HOST).is_some_and(|v| v == format!("127.0.0.1:{port}") || v == format!("localhost:{port}")),
            h(header::ORIGIN).is_none_or(|o| o.starts_with("http://127.0.0.1") || o.starts_with("http://localhost")),
        )
    };
    if host_ok && origin_ok {
        next.run(req).await
    } else {
        StatusCode::FORBIDDEN.into_response()
    }
}

async fn run_handle(core: Arc<Core>, v: Value) -> Option<Value> {
    tokio::task::spawn_blocking(move || handle_any(&core, &v)).await.ok().flatten()
}

async fn post_mcp(State(s): State<Arc<Http>>, Json(v): Json<Value>) -> impl IntoResponse {
    match run_handle(s.core.clone(), v).await {
        Some(r) => Json(r).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

async fn sse(State(s): State<Arc<Http>>) -> Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>> {
    let sid = s.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst).to_string();
    let (tx, rx) = unbounded_channel();
    let _ = tx.send(("endpoint".into(), format!("/messages?sessionId={sid}")));
    s.sessions.lock().unwrap().insert(sid, tx);
    Sse::new(UnboundedReceiverStream::new(rx).map(|(e, d)| Ok(Event::default().event(e).data(d))))
}

async fn post_msg(State(s): State<Arc<Http>>, Query(q): Query<HashMap<String, String>>, Json(v): Json<Value>) -> StatusCode {
    let Some(sid) = q.get("sessionId").cloned() else { return StatusCode::NOT_FOUND };
    let Some(tx) = s.sessions.lock().unwrap().get(&sid).cloned() else { return StatusCode::NOT_FOUND };
    let st = s.clone();
    tokio::spawn(async move {
        if let Some(r) = run_handle(st.core.clone(), v).await {
            // zamknięty strumień SSE: usuwamy sesję, żeby mapa nie rosła w nieskończoność
            if tx.send(("message".into(), r.to_string())).is_err() {
                st.sessions.lock().unwrap().remove(&sid);
            }
        }
    });
    StatusCode::ACCEPTED
}

/// Nasłuchuje wyłącznie na 127.0.0.1.
pub async fn serve_http(core: Arc<Core>, port: u16) -> anyhow::Result<()> {
    let st = Arc::new(Http { core, sessions: Default::default(), next: Default::default() });
    let app = Router::new().route("/mcp", post(post_mcp)).route("/sse", get(sse)).route("/messages", post(post_msg)).layer(from_fn_with_state(port, local_only)).with_state(st);
    let l = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    axum::serve(l, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn core() -> Arc<Core> {
        let dir = std::env::temp_dir().join("truchan-test-mcp");
        Arc::new(Core::new(Config::default_for(&dir)))
    }

    #[test]
    fn initialize_list_and_unknown() {
        let c = core();
        let r = handle(&c, &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})).unwrap();
        assert_eq!(r["result"]["serverInfo"]["name"], "truchan");
        let r = handle(&c, &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).unwrap();
        let names: Vec<_> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["generate_asset", "search_existing_assets", "upscale_asset", "process_game_asset", "save_style_preset", "generate_model_3d", "generate_animation", "generate_variants", "generate_tileset", "get_system_capabilities", "list_models", "make_game_plan", "get_game_plan", "run_game_plan", "start_job", "get_jobs", "cancel_job"]);
        let listed = |n: &&str| names.contains(n);
        assert!(BACKGROUND.iter().all(listed));
        assert!(handle(&c, &json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
        let r = handle(&c, &json!({"jsonrpc":"2.0","id":3,"method":"nope"})).unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn batch_and_notifications() {
        let c = core();
        let b = json!([{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"},{"jsonrpc":"2.0","id":2,"method":"tools/list"}]);
        let r = handle_any(&c, &b).unwrap();
        assert_eq!(r.as_array().unwrap().len(), 2);
        assert!(handle_any(&c, &json!([{"jsonrpc":"2.0","method":"notifications/initialized"}])).is_none());
        assert_eq!(handle_any(&c, &json!([])).unwrap()["error"]["code"], -32600);
    }

    #[test]
    fn reference_only_needs_path() {
        let r: crate::core::GenRequest = serde_json::from_value(json!({"prompt":"x","references":[{"path":"a.png"}]})).unwrap();
        assert_eq!(r.references[0].mode, "img2img");
        assert!((r.references[0].strength - 0.6).abs() < 1e-6);
    }

    #[test]
    fn background_job_returns_at_once_and_reports_the_error() {
        let c = core();
        let call = |name: &str, args: Value| {
            let r = handle(&c, &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})).unwrap();
            (serde_json::from_str::<Value>(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap(), r["result"]["isError"] == true)
        };
        let id = call("start_job", json!({"tool":"generate_asset","arguments":{"prompt":"x"}})).0["job_id"].as_str().unwrap().to_string();
        let job = (0..300).map(|_| { std::thread::sleep(std::time::Duration::from_millis(10)); call("get_jobs", json!({"id": id})).0 }).find(|j| j["status"] != "queued" && j["status"] != "running").unwrap();
        assert!(job["status"] == "failed" && job["error"].as_str().unwrap().contains("brak modeli"), "{job}");
        assert!(call("start_job", json!({"tool":"start_job","arguments":{}})).1, "zadanie nie uruchamia zadań");
        assert!(call("cancel_job", json!({"id": id})).1 && call("run_game_plan", json!({"id":"brak"})).1);
    }

    #[test]
    fn generate_without_models_is_a_tool_error_not_a_crash() {
        let c = core();
        let r = handle(&c, &json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"generate_asset","arguments":{"prompt":"x"}}})).unwrap();
        assert_eq!(r["result"]["isError"], true);
    }
}
