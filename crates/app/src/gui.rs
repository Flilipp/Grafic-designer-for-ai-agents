use crate::core::{Core, GenReply, GenRequest, RefImage};
use crate::jobs;
use crate::selftest::{self, Status, TestResult};
use eframe::egui;
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Mutex};

#[derive(PartialEq)]
enum Tab {
    Generate,
    GameSets,
    Plan,
    Library,
    Diagnostics,
    Settings,
}

/// Dane z dysku odświeżane co 2 s zamiast w każdej klatce.
struct Cache {
    at: std::time::Instant,
    checkpoints: Vec<String>,
    animation: bool,
    variants: bool,
    styles: Vec<String>,
    assets: Vec<crate::core::Asset>,
    model3d: bool,
    plans: Vec<crate::plan::Plan>,
    assistant: bool,
}

impl Cache {
    fn load(core: &Core) -> Self {
        Cache {
            at: std::time::Instant::now(),
            checkpoints: core.list_models().into_iter().filter(|m| m.kind == "checkpoint").map(|m| m.name).collect(),
            animation: core.animation_ready(),
            variants: core.list_models().iter().any(|m| m.kind == "checkpoint" && crate::core::is_flux2_klein(&m.name)),
            styles: core.styles().into_iter().map(|s| s.name).collect(),
            assets: core.assets(),
            model3d: core.model3d_ready(),
            plans: core.plans(),
            assistant: crate::assistant::Assistant::engine(&core.cfg).is_some(),
        }
    }
}

/// Interaktywny podgląd modelu 3D (renderer programowy, bez GPU): przeciąganie = obrót, kółko = zoom.
struct Viewer {
    title: String,
    mesh: crate::preview::Mesh,
    view: crate::preview::View,
    tex: Option<egui::TextureHandle>,
    dirty: bool,
    /// po zatrzymaniu ruchu rysujemy jeszcze raz w pełnej jakości (supersampling)
    refine: bool,
    auto: bool,
    info: String,
}

/// Pola zakładki „Zestawy do gry”.
struct SetsForm {
    source: String,
    motion: String,
    /// 0 = automatycznie, 1 = pozy, 2 = wideo
    method: usize,
    poses: String,
    keep: String,
    frames: u32,
    fps: f32,
    looped: bool,
    frame_size: u32,
    preset: String,
    variants: String,
    kind: String,
    ground: String,
    over: String,
    tile_size: u32,
    path_width: f32,
    roughness: f32,
    status: String,
    /// obrazy ostatniego wyniku
    shown: Vec<String>,
    rx: Option<mpsc::Receiver<Result<(String, Vec<String>), String>>>,
}

impl Default for SetsForm {
    fn default() -> Self {
        SetsForm {
            source: String::new(), motion: "walking in place, side view".into(), method: 0, poses: String::new(), keep: String::new(), frames: 8, fps: 10.0, looped: true, frame_size: 256,
            preset: String::new(), variants: String::new(), kind: "path".into(), ground: "short green grass".into(), over: "dry dirt".into(),
            tile_size: 128, path_width: 0.5, roughness: 0.5, status: String::new(), shown: vec![], rx: None,
        }
    }
}

/// Pola zakładki „Plan gry”.
#[derive(Default)]
struct PlanForm {
    description: String,
    /// otwarty plan, edytowany w oknie do czasu zapisania
    open: Option<crate::plan::Plan>,
    /// pola list (warianty, pozy) jako tekst, żeby dało się wpisać nowy wiersz
    lines: Vec<String>,
    changed: bool,
    status: String,
    rx: Option<mpsc::Receiver<Result<crate::plan::Plan, String>>>,
}

impl PlanForm {
    fn show(&mut self, p: crate::plan::Plan) {
        self.lines = p.items.iter().map(|i| if i.kind == crate::plan::Kind::Animation { i.poses.join("\n") } else { i.variants.join("\n") }).collect();
        self.description = p.description.clone();
        (self.open, self.changed) = (Some(p), false);
    }
}

pub struct GuiApp {
    plan: PlanForm,
    account: crate::cloud::Account,
    account_status: String,
    sets: SetsForm,
    viewer: Option<Viewer>,
    /// (ścieżka GLB, tytuł) do otwarcia w następnej klatce
    pending_view: Option<(String, String)>,
    cache: Cache,
    core: Arc<Core>,
    tab: Tab,
    prompt: String,
    negative: String,
    mode: String,
    style: String,
    width: u32,
    height: u32,
    auto_size: bool,
    transparent: bool,
    seed: String,
    model: String,
    tags: String,
    refs: Vec<RefImage>,
    status: String,
    last: Option<GenReply>,
    rx: Option<mpsc::Receiver<Result<GenReply, String>>>,
    job_rx: Option<mpsc::Receiver<(String, Option<String>)>>,
    tests: Arc<Mutex<Vec<TestResult>>>,
    tests_running: Arc<AtomicBool>,
    preset: crate::core::StylePreset,
    preset_loras: String,
}

fn uri(p: &str) -> String {
    format!("file://{}", p.replace('\\', "/"))
}

impl GuiApp {
    pub fn new(core: Arc<Core>) -> Self {
        GuiApp {
            plan: PlanForm::default(),
            account: crate::cloud::Account::load(&core.cfg.cloudflare_file).unwrap_or_default(),
            account_status: String::new(),
            sets: SetsForm::default(),
            viewer: None,
            pending_view: std::env::var("TRUCHAN_VIEW").ok().map(|p| (p, "z linii poleceń".to_string())),
            cache: Cache::load(&core),
            core,
            tab: match std::env::var("TRUCHAN_TAB").as_deref() {
                Ok("sets") => Tab::GameSets,
                Ok("plan") => Tab::Plan,
                Ok("library") => Tab::Library,
                Ok("diag") => Tab::Diagnostics,
                Ok("settings") => Tab::Settings,
                _ => Tab::Generate,
            },
            prompt: String::new(),
            negative: String::new(),
            mode: "auto".into(),
            style: String::new(),
            width: 512,
            height: 512,
            auto_size: true,
            transparent: false,
            seed: String::new(),
            model: String::new(),
            tags: String::new(),
            refs: vec![],
            status: String::new(),
            last: None,
            rx: None,
            job_rx: None,
            tests: Default::default(),
            tests_running: Default::default(),
            preset: crate::core::StylePreset { name: String::new(), keywords: String::new(), negative: String::new(), loras: vec![], reference_image: None },
            preset_loras: String::new(),
        }
    }

    fn start_generation(&mut self, ctx: &egui::Context) {
        let req = GenRequest {
            prompt: self.prompt.clone(),
            negative: (!self.negative.is_empty()).then(|| self.negative.clone()),
            mode: Some(self.mode.clone()),
            style: (!self.style.is_empty()).then(|| self.style.clone()),
            width: (!self.auto_size).then_some(self.width),
            height: (!self.auto_size).then_some(self.height),
            seed: self.seed.trim().parse().ok(),
            model: (!self.model.is_empty()).then(|| self.model.clone()),
            transparent: self.transparent.then_some(true),
            references: self.refs.clone(),
            tags: self.tags.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect(),
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        jobs::submit(&self.core, format!("obraz: {}", req.prompt.chars().take(60).collect::<String>()), move |c| {
            let r = c.generate(req);
            let failed = r.as_ref().err().cloned();
            let _ = tx.send(r);
            ctx.request_repaint();
            failed.map_or(Ok(serde_json::Value::Null), Err)
        });
        self.rx = Some(rx);
        self.status = "Generowanie...".into();
    }

    fn generate_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // Drag & drop obrazów referencyjnych
        for f in ctx.input(|i| i.raw.dropped_files.clone()) {
            if let Some(p) = f.path {
                self.refs.push(RefImage { path: p.to_string_lossy().into_owned(), mode: "img2img".into(), strength: 0.6 });
            }
        }
        let models = self.cache.checkpoints.clone();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.label("Prompt");
            ui.add(egui::TextEdit::multiline(&mut self.prompt).desired_rows(3).desired_width(f32::INFINITY));
            ui.label("Negatywny prompt");
            ui.add(egui::TextEdit::singleline(&mut self.negative).desired_width(f32::INFINITY));
            ui.horizontal(|ui| {
                ui.label("tryb");
                egui::ComboBox::from_id_salt("tryb").selected_text(&self.mode).show_ui(ui, |ui| {
                    for m in ["auto", "draft", "final"] {
                        ui.selectable_value(&mut self.mode, m.to_string(), m);
                    }
                });
                ui.label("styl");
                egui::ComboBox::from_id_salt("styl").selected_text(if self.style.is_empty() { "-" } else { &self.style }).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.style, String::new(), "-");
                    for s in self.cache.styles.clone() {
                        ui.selectable_value(&mut self.style, s.clone(), s);
                    }
                });
                ui.label("model");
                egui::ComboBox::from_id_salt("model").selected_text(if self.model.is_empty() { "(pierwszy)" } else { &self.model }).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.model, String::new(), "(pierwszy)");
                    for m in &models {
                        ui.selectable_value(&mut self.model, m.clone(), m);
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.auto_size, "rozdzielczość automatyczna (draft 512 / final 1024)");
                if !self.auto_size {
                    ui.add(egui::DragValue::new(&mut self.width).range(64..=4096).speed(8));
                    ui.label("x");
                    ui.add(egui::DragValue::new(&mut self.height).range(64..=4096).speed(8));
                }
                ui.checkbox(&mut self.transparent, "bez tła (przezroczysty PNG)");
                ui.label("seed");
                ui.add(egui::TextEdit::singleline(&mut self.seed).desired_width(90.0).hint_text("losowy"));
                ui.label("tagi");
                ui.add(egui::TextEdit::singleline(&mut self.tags).desired_width(140.0).hint_text("a, b"));
            });
            ui.separator();
            ui.label("Obrazy referencyjne (przeciągnij pliki na okno; używany jest pierwszy)");
            let mut remove = None;
            for (i, r) in self.refs.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(egui::Image::new(uri(&r.path)).max_height(64.0));
                    ui.vertical(|ui| {
                        ui.label(&r.path);
                        egui::ComboBox::from_id_salt(("refmode", i)).selected_text(&r.mode).show_ui(ui, |ui| {
                            ui.selectable_value(&mut r.mode, "img2img".into(), "img2img");
                            ui.selectable_value(&mut r.mode, "style".into(), "style (img2img, niska siła)");
                            for m in ["canny", "depth", "structure"] {
                                ui.selectable_value(&mut r.mode, m.into(), format!("{m} (ControlNet)"));
                            }
                        });
                        ui.add(egui::Slider::new(&mut r.strength, 0.0..=1.0).text("strength"));
                    });
                    if ui.button("usuń").clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                self.refs.remove(i);
            }
            ui.separator();
            let busy = self.rx.is_some();
            ui.horizontal(|ui| {
                if ui.add_enabled(!busy && !self.prompt.trim().is_empty(), egui::Button::new("Generuj")).clicked() {
                    self.start_generation(ctx);
                }
                if busy {
                    ui.spinner();
                }
                ui.label(&self.status);
            });
            if let Some(r) = &self.last {
                ui.add(egui::Image::new(uri(&r.asset.image_path)).max_height(420.0));
                ui.label(format!("{} | seed {} | {}x{} | {:.1}s | {:?} it/s", r.asset.id, r.asset.seed, r.asset.width, r.asset.height, r.secs, r.it_per_s));
                for w in &r.warnings {
                    ui.colored_label(egui::Color32::YELLOW, w);
                }
                if let Some(n) = &r.next_step {
                    ui.label(n);
                }
                let id = r.asset.id.clone();
                ui.horizontal(|ui| {
                    let mut op: Option<Vec<String>> = None;
                    if ui.button("Upscale x4").clicked() {
                        op = Some(vec![]);
                    }
                    if ui.button("Seamless + PBR").clicked() {
                        op = Some(vec!["seamless".into(), "pbr".into()]);
                    }
                    if ui.button("Wytnij tło (alfa)").clicked() {
                        op = Some(vec!["alpha".into()]);
                    }
                    if ui.add_enabled(self.cache.model3d, egui::Button::new("Model 3D (GLB)")).clicked() {
                        op = Some(vec!["model3d".into()]);
                    }
                    if let Some(ops) = op {
                        // w wątku, żeby okno nie zamarzało na czas upscale/obróbki
                        let (tx, rx) = mpsc::channel();
                        let (core, ctx2, id) = (self.core.clone(), ctx.clone(), id.clone());
                        std::thread::spawn(move || {
                            // (komunikat, ścieżka GLB do otwarcia w podglądzie)
                            let r: Result<(String, Option<String>), String> = if ops == ["model3d"] {
                                core.generate_model_3d(crate::core::Model3dRequest { asset_id: Some(id.clone()), ..Default::default() }).map(|r| {
                                    let g = r.asset.mesh.get("glb").cloned().unwrap_or_default();
                                    (format!("Zapisano: {g}"), Some(g))
                                })
                            } else if ops.is_empty() {
                                core.upscale(&id, None, 1).map(|r| (format!("Zapisano: {}", r.asset.image_path), None))
                            } else {
                                core.process(&id, &ops, 30.0).map(|r| (format!("Zapisano: {}", r.1.join(", ")), None))
                            };
                            let _ = tx.send(r.unwrap_or_else(|e| (format!("Błąd: {e}"), None)));
                            ctx2.request_repaint();
                        });
                        self.job_rx = Some(rx);
                        self.status = "Przetwarzanie...".into();
                    }
                });
            }
        });
    }

    fn run_set(&mut self, ctx: &egui::Context, title: &str, work: impl FnOnce(&Core) -> Result<(String, Vec<String>), String> + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        jobs::submit(&self.core, title, move |c| {
            let r = work(c);
            let failed = r.as_ref().err().cloned();
            let _ = tx.send(r);
            ctx.request_repaint();
            failed.map_or(Ok(serde_json::Value::Null), Err)
        });
        self.sets.rx = Some(rx);
        self.sets.status = "Pracuję...".into();
    }

    fn sets_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use crate::gamesets::{AnimationRequest, TilesetRequest, VariantsRequest};
        let r = match self.sets.rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(r)) => Some(r),
            // zadanie anulowane, zanim się zaczęło
            Some(Err(mpsc::TryRecvError::Disconnected)) => Some(Err(jobs::CANCELLED.into())),
            _ => None,
        };
        if let Some(r) = r {
            self.sets.rx = None;
            match r {
                Ok((msg, shown)) => (self.sets.status, self.sets.shown) = (msg, shown),
                Err(e) => self.sets.status = format!("Błąd: {e}"),
            }
            self.cache = Cache::load(&self.core);
        }
        let with_warnings = |msg: String, w: &[String]| if w.is_empty() { msg } else { format!("{msg}\nUwagi: {}", w.join("; ")) };
        let busy = self.sets.rx.is_some();
        // źródłem jest pojedynczy obraz, nie gotowy zestaw
        let sources: Vec<(String, String)> = self.cache.assets.iter().filter(|a| a.sprites.is_empty()).map(|a| (a.id.clone(), format!("{}{}", a.prompt.chars().take(50).collect::<String>(), if a.transparent { " (bez tła)" } else { "" }))).collect();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                if busy {
                    ui.spinner();
                }
                ui.label(&self.sets.status);
            });
            ui.horizontal_wrapped(|ui| {
                for p in &self.sets.shown {
                    ui.add(egui::Image::new(uri(p)).max_height(260.0));
                }
            });
            ui.separator();
            ui.label("Obraz z biblioteki (do animacji i wariantów)");
            let current = sources.iter().find(|s| s.0 == self.sets.source).map_or("wybierz obraz", |s| s.1.as_str()).to_string();
            egui::ComboBox::from_id_salt("set_source").width(420.0).selected_text(current).show_ui(ui, |ui| {
                for (id, name) in &sources {
                    ui.selectable_value(&mut self.sets.source, id.clone(), name);
                }
            });
            let picked = sources.iter().any(|s| s.0 == self.sets.source);

            ui.separator();
            ui.heading("Animacja klatkowa");
            ui.horizontal(|ui| {
                ui.label("ruch (po angielsku)");
                ui.add(egui::TextEdit::singleline(&mut self.sets.motion).desired_width(320.0));
            });
            ui.horizontal(|ui| {
                ui.label("klatki");
                ui.add(egui::DragValue::new(&mut self.sets.frames).range(2..=32));
                ui.label("kl./s");
                ui.add(egui::DragValue::new(&mut self.sets.fps).range(1.0..=60.0));
                ui.label("rozmiar klatki (px)");
                ui.add(egui::DragValue::new(&mut self.sets.frame_size).range(16..=1024));
                ui.checkbox(&mut self.sets.looped, "pętla");
                let names = ["automatycznie", "z póz (FLUX.2 klein)", "z wideo (Wan 2.2)"];
                egui::ComboBox::from_id_salt("set_method").selected_text(names[self.sets.method]).show_index(ui, &mut self.sets.method, names.len(), |i| names[i]);
                if ui.add_enabled(!busy && picked && (self.cache.animation || self.cache.variants) && !(self.sets.motion.trim().is_empty() && self.sets.poses.trim().is_empty()), egui::Button::new("Zrób animację")).clicked() {
                    let s = &self.sets;
                    let req = AnimationRequest { asset_id: Some(s.source.clone()), motion: s.motion.clone(), frames: Some(s.frames), fps: Some(s.fps), looped: Some(s.looped), method: Some(["auto", "poses", "video"][s.method].into()), poses: s.poses.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(), keep: Some(s.keep.clone()), frame_size: Some(s.frame_size), ..Default::default() };
                    self.run_set(ctx, "animacja", move |c| {
                        let r = c.generate_animation(req)?;
                        Ok((with_warnings(format!("Zapisano: {}", r.preview), &r.warnings), vec![r.asset.sprites["gif"].clone(), r.preview]))
                    });
                }
            });
            ui.label("własne pozy po angielsku, każda klatka w osobnym wierszu (chód, bieg i atak mają gotowe)");
            ui.add(egui::TextEdit::multiline(&mut self.sets.poses).desired_rows(2).hint_text("raising the sword high above the head"));
            ui.horizontal(|ui| {
                ui.label("zachowaj szczegóły (po angielsku)");
                ui.add(egui::TextEdit::singleline(&mut self.sets.keep).desired_width(320.0).hint_text("bare feet on both legs"));
            });
            if !self.cache.animation && !self.cache.variants {
                ui.colored_label(egui::Color32::YELLOW, "Brak modelu do animacji: uruchom fetch-game-models.ps1");
            }

            ui.separator();
            ui.heading("Warianty tego samego obiektu");
            ui.horizontal(|ui| {
                ui.label("gotowy zestaw");
                let names = [("", "-"), ("upgrade_levels", "3 poziomy ulepszeń"), ("directions_4", "4 kierunki"), ("directions_8", "8 kierunków")];
                egui::ComboBox::from_id_salt("set_preset").selected_text(names.iter().find(|n| n.0 == self.sets.preset).map_or("-", |n| n.1)).show_ui(ui, |ui| {
                    for (k, n) in names {
                        ui.selectable_value(&mut self.sets.preset, k.to_string(), n);
                    }
                });
            });
            ui.label("własne warianty po angielsku, każdy w osobnym wierszu");
            ui.add(egui::TextEdit::multiline(&mut self.sets.variants).desired_rows(2).hint_text("made of ice"));
            let list: Vec<String> = self.sets.variants.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
            if ui.add_enabled(!busy && picked && self.cache.variants && !(list.is_empty() && self.sets.preset.is_empty()), egui::Button::new("Zrób warianty")).clicked() {
                let req = VariantsRequest { asset_id: self.sets.source.clone(), variants: list, preset: (!self.sets.preset.is_empty()).then(|| self.sets.preset.clone()), ..Default::default() };
                self.run_set(ctx, "warianty", move |c| {
                    let r = c.generate_variants(req)?;
                    let notes: Vec<String> = r.errors.iter().cloned().chain(r.items.iter().filter(|i| !i.warnings.is_empty()).map(|i| format!("{}: {}", i.asset.id, i.warnings.join("; ")))).collect();
                    Ok((with_warnings(format!("Gotowe warianty: {}", r.items.len()), &notes), r.items.into_iter().map(|i| i.asset.image_path).collect()))
                });
            }
            if !self.cache.variants {
                ui.colored_label(egui::Color32::YELLOW, "Brak modelu FLUX.2 klein: uruchom fetch-game-models.ps1");
            }

            ui.separator();
            ui.heading("Kafelki mapy");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.sets.kind, "path".into(), "droga");
                ui.selectable_value(&mut self.sets.kind, "terrain".into(), "brzeg dwóch terenów");
            });
            ui.horizontal(|ui| {
                ui.label("podłoże");
                ui.add(egui::TextEdit::singleline(&mut self.sets.ground).desired_width(200.0));
                ui.label("droga / drugi teren");
                ui.add(egui::TextEdit::singleline(&mut self.sets.over).desired_width(200.0));
            });
            ui.horizontal(|ui| {
                ui.label("kafelek (px)");
                ui.add(egui::DragValue::new(&mut self.sets.tile_size).range(16..=512));
                ui.add(egui::Slider::new(&mut self.sets.path_width, 0.2..=0.8).text("szerokość drogi"));
                ui.add(egui::Slider::new(&mut self.sets.roughness, 0.0..=1.0).text("nierówność brzegu"));
            });
            let ok = !busy && !self.cache.checkpoints.is_empty() && !self.sets.ground.trim().is_empty() && !self.sets.over.trim().is_empty();
            if ui.add_enabled(ok, egui::Button::new("Zrób kafelki")).clicked() {
                let s = &self.sets;
                let req = TilesetRequest { kind: Some(s.kind.clone()), ground_prompt: Some(s.ground.clone()), over_prompt: Some(s.over.clone()), tile_size: Some(s.tile_size), path_width: Some(s.path_width), roughness: Some(s.roughness), ..Default::default() };
                self.run_set(ctx, "kafelki mapy", move |c| {
                    let r = c.generate_tileset(req)?;
                    let sheet = r.asset.image_path.clone();
                    Ok((with_warnings(format!("Zapisano: {sheet}"), &r.warnings), vec![r.preview, sheet]))
                });
            }
        });
    }

    /// Pasek na dole okna: trwające i czekające zadania z postępem i przyciskiem przerwania.
    fn jobs_panel(&mut self, ctx: &egui::Context) {
        let active: Vec<_> = self.core.jobs.list().into_iter().rev().filter(|j| matches!(j.status, jobs::Status::Running | jobs::Status::Queued)).collect();
        if active.is_empty() {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
        let time = |s: f32| format!("{}:{:02}", s as u32 / 60, s as u32 % 60);
        egui::TopBottomPanel::bottom("jobs").show(ctx, |ui| {
            for j in active.iter().take(4) {
                ui.horizontal(|ui| {
                    if ui.button("Przerwij").clicked() {
                        let _ = self.core.jobs.cancel(&j.id);
                    }
                    if j.status == jobs::Status::Queued {
                        ui.label(format!("czeka: {}", j.title));
                        return;
                    }
                    // część bieżącego obrazu też przesuwa pasek
                    let part = j.inner.map_or(0.0, |(n, of)| n as f32 / of.max(1) as f32);
                    let left = j.left_secs.map_or(String::new(), |s| format!(", zostało ok. {}", time(s)));
                    let text = format!("{} z {} | {}{left}", j.done, j.total, time(j.secs));
                    ui.add(egui::ProgressBar::new(((j.done as f32 + part) / j.total.max(1) as f32).min(1.0)).desired_width(260.0).text(text));
                    ui.label(format!("{} | {}", j.title, j.step));
                });
            }
            if active.len() > 4 {
                ui.label(format!("i jeszcze {} w kolejce", active.len() - 4));
            }
        });
    }

    /// Zapisuje zmiany z okna; None = lista ma błąd (opis w `status`).
    fn save_open_plan(&mut self) -> Option<String> {
        use crate::plan::Kind;
        let p = self.plan.open.as_ref()?;
        if !self.plan.changed {
            return Some(p.id.clone());
        }
        let mut items = p.items.clone();
        for (i, text) in items.iter_mut().zip(&self.plan.lines) {
            let list: Vec<String> = text.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
            match i.kind {
                Kind::Variants => i.variants = list,
                Kind::Animation => i.poses = list,
                _ => {}
            }
        }
        match self.core.make_plan(crate::plan::PlanRequest { id: Some(p.id.clone()), items, style: Some(p.style.clone()), ..Default::default() }) {
            Ok(p) => {
                let id = p.id.clone();
                self.plan.show(p);
                self.plan.status = "Zapisano plan".into();
                Some(id)
            }
            Err(e) => {
                self.plan.status = format!("Błąd: {e}");
                None
            }
        }
    }

    fn plan_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use crate::plan::{Item, Kind, PlanRequest, RunRequest};
        let r = match self.plan.rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(r)) => Some(r),
            Some(Err(mpsc::TryRecvError::Disconnected)) => Some(Err(jobs::CANCELLED.into())),
            _ => None,
        };
        if let Some(r) = r {
            self.plan.rx = None;
            match r {
                Ok(p) => {
                    self.plan.status = format!("Lista ma {} pozycji. Popraw ją, jeśli trzeba, i uruchom.", p.items.len());
                    self.plan.show(p);
                }
                Err(e) => self.plan.status = format!("Błąd: {e}"),
            }
            self.cache = Cache::load(&self.core);
        }
        // zadanie w tle dopisuje wyniki do pliku: pokazujemy je, dopóki użytkownik nie zmienia listy
        if !self.plan.changed {
            if let Some(p) = self.plan.open.as_ref().and_then(|o| self.cache.plans.iter().find(|p| p.id == o.id)).cloned() {
                self.plan.show(p);
            }
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                let current = self.plan.open.as_ref().map_or("nowy plan".to_string(), |p| p.title());
                let mut pick = None;
                egui::ComboBox::from_id_salt("plan_pick").width(420.0).selected_text(current).show_ui(ui, |ui| {
                    if ui.selectable_label(self.plan.open.is_none(), "nowy plan").clicked() {
                        pick = Some(None);
                    }
                    for p in &self.cache.plans {
                        if ui.selectable_label(self.plan.open.as_ref().is_some_and(|o| o.id == p.id), p.title()).clicked() {
                            pick = Some(Some(p.clone()));
                        }
                    }
                });
                match pick {
                    Some(Some(p)) => self.plan.show(p),
                    Some(None) => self.plan = PlanForm::default(),
                    None => {}
                }
            });
            if self.plan.open.is_none() {
                ui.label("Opis gry: jaka to gra, jakie są postacie, budynki, przeciwnicy i mapa (najlepiej po angielsku)");
                ui.add(egui::TextEdit::multiline(&mut self.plan.description).desired_rows(5).desired_width(f32::INFINITY).hint_text("Fantasy tower defense. Archer, mage and cannon towers with 3 levels. Goblins with wooden clubs walk along a road through a meadow."));
                ui.horizontal(|ui| {
                    let ok = self.plan.rx.is_none() && self.cache.assistant && !self.plan.description.trim().is_empty();
                    if ui.add_enabled(ok, egui::Button::new("Ułóż listę grafik")).clicked() {
                        let (tx, rx) = mpsc::channel();
                        let (ctx, description) = (ctx.clone(), self.plan.description.clone());
                        jobs::submit(&self.core, "układanie planu gry", move |c| {
                            let r = c.make_plan(PlanRequest { description, ..Default::default() });
                            let failed = r.as_ref().err().cloned();
                            let _ = tx.send(r);
                            ctx.request_repaint();
                            failed.map_or(Ok(serde_json::Value::Null), Err)
                        });
                        self.plan.rx = Some(rx);
                        self.plan.status = "Układam listę...".into();
                    }
                    if self.plan.rx.is_some() {
                        ui.spinner();
                    }
                    ui.label(&self.plan.status);
                });
                if !self.cache.assistant {
                    ui.colored_label(egui::Color32::YELLOW, "Brak modelu do czytania opisów: podaj konto Cloudflare w ustawieniach albo uruchom fetch-game-models.ps1 -Only assistant");
                }
                return;
            }
            let mut save = false;
            let mut run: Option<RunRequest> = None;
            ui.horizontal(|ui| {
                save = ui.add_enabled(self.plan.changed, egui::Button::new("Zapisz zmiany")).clicked();
                if ui.button("Zrób brakujące grafiki").clicked() {
                    run = Some(RunRequest::default());
                }
                ui.label(&self.plan.status);
            });
            let Some(p) = self.plan.open.as_mut() else { return };
            for w in &p.warnings {
                ui.colored_label(egui::Color32::YELLOW, w);
            }
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label("styl wszystkich grafik");
                changed |= ui.add(egui::TextEdit::singleline(&mut p.style).desired_width(420.0)).changed();
            });
            let assets = &self.cache.assets;
            let mut remove = None;
            for (n, i) in p.items.iter_mut().enumerate() {
                ui.separator();
                let made: Vec<_> = i.ordered().into_iter().filter_map(|id| assets.iter().find(|a| a.id == id)).collect();
                ui.horizontal(|ui| {
                    let kind = match i.kind { Kind::Object => "obiekt", Kind::Variants => "wersje", Kind::Animation => "animacja", Kind::Tileset => "kafelki mapy" };
                    ui.strong(format!("{} ({kind}{})", i.name, if i.source.is_empty() { String::new() } else { format!(" z: {}", i.source) }));
                    if ui.small_button("zrób od nowa").clicked() {
                        run = Some(RunRequest { only: vec![i.name.clone()], redo: true, ..Default::default() });
                    }
                    if ui.small_button("usuń z planu").clicked() {
                        remove = Some(n);
                    }
                });
                ui.horizontal(|ui| {
                    let mut line = |ui: &mut egui::Ui, name: &str, v: &mut String, w: f32| {
                        ui.label(name);
                        changed |= ui.add(egui::TextEdit::singleline(v).desired_width(w)).changed();
                    };
                    match i.kind {
                        Kind::Object => line(ui, "wygląd", &mut i.prompt, 640.0),
                        Kind::Animation => {
                            line(ui, "ruch", &mut i.motion, 260.0);
                            line(ui, "zachowaj", &mut i.keep, 260.0);
                        }
                        Kind::Tileset => {
                            line(ui, "podłoże", &mut i.ground, 240.0);
                            line(ui, "droga / drugi teren", &mut i.over, 240.0);
                        }
                        Kind::Variants => {}
                    }
                });
                if i.kind == Kind::Variants {
                    ui.label("każda wersja w osobnym wierszu");
                    changed |= ui.add(egui::TextEdit::multiline(&mut self.plan.lines[n]).desired_rows(2).desired_width(640.0)).changed();
                }
                if let Some(e) = &i.error {
                    ui.colored_label(egui::Color32::LIGHT_RED, e);
                }
                ui.horizontal_wrapped(|ui| {
                    for a in &made {
                        ui.add(egui::Image::new(uri(a.sprites.get("gif").or(a.sprites.get("preview")).unwrap_or(&a.thumb_path))).max_height(110.0));
                    }
                });
                for q in made.iter().filter_map(|a| a.quality.as_ref()).flat_map(|q| &q.issues) {
                    ui.colored_label(egui::Color32::YELLOW, q);
                }
            }
            if let Some(n) = remove {
                p.items.remove(n);
                self.plan.lines.remove(n);
                changed = true;
            }
            ui.separator();
            if ui.button("Dodaj obiekt").clicked() {
                // na początku, bo wersje i animacje muszą być po swoim obiekcie
                p.items.insert(0, Item { name: format!("object_{}", p.items.len() + 1), ..Default::default() });
                self.plan.lines.insert(0, String::new());
                changed = true;
            }
            self.plan.changed |= changed;
            if save || run.is_some() {
                let id = self.save_open_plan();
                if let (Some(mut r), Some(id)) = (run, id) {
                    r.id = id;
                    let title = format!("plan: {}", self.plan.open.as_ref().map_or(String::new(), |p| p.title()));
                    jobs::submit(&self.core, title, move |c| c.run_plan(r));
                    self.plan.status = "Pracuję, postęp jest na dole okna".into();
                }
                self.cache = Cache::load(&self.core);
            }
        });
    }

    fn library_tab(&mut self, ui: &mut egui::Ui) {
        let assets = self.cache.assets.clone();
        if assets.is_empty() {
            ui.label("Brak zasobów w manifeście.");
        }
        // stała liczba kolumn zależna od szerokości okna (zagnieżdżone `vertical` w `horizontal_wrapped` nie zawija się)
        let cols = ((ui.available_width() / 196.0) as usize).max(1);
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("library").spacing([12.0, 12.0]).show(ui, |ui| {
                for (i, a) in assets.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.add(egui::Image::new(uri(&a.thumb_path)).fit_to_exact_size(egui::vec2(180.0, 180.0)));
                        let badge = match (a.mesh.contains_key("glb"), a.transparent) {
                            (true, _) => " | model 3D",
                            (false, true) => " | bez tła",
                            _ => "",
                        };
                        let badge = match a.mode.as_str() {
                            "animation" | "tileset" => "",
                            _ => badge,
                        };
                        ui.label(format!("{} {}x{}{badge}", a.mode, a.width, a.height));
                        ui.label(a.prompt.chars().take(26).collect::<String>());
                        if let Some(p) = a.sprites.get("gif").or(a.sprites.get("preview")) {
                            if ui.button("Podgląd").clicked() {
                                self.sets.shown = std::iter::once(p.clone()).chain(a.sprites.get("sheet").cloned()).collect();
                                self.sets.status = format!("{} | {}", a.prompt, a.sprites.get("sheet").map_or("", |s| s.as_str()));
                                self.tab = Tab::GameSets;
                            }
                        }
                        if let Some(g) = a.mesh.get("glb") {
                            if ui.button("Podgląd 3D").clicked() {
                                self.pending_view = Some((g.clone(), a.prompt.chars().take(30).collect()));
                            }
                        }
                    });
                    if (i + 1) % cols == 0 {
                        ui.end_row();
                    }
                }
            });
        });
    }

    fn diagnostics_tab(&mut self, ui: &mut egui::Ui) {
        let running = self.tests_running.load(Ordering::SeqCst);
        if ui.add_enabled(!running, egui::Button::new("Uruchom testy")).clicked() {
            self.tests_running.store(true, Ordering::SeqCst);
            let (core, out, flag) = (self.core.clone(), self.tests.clone(), self.tests_running.clone());
            std::thread::spawn(move || {
                *out.lock().unwrap() = selftest::run_all(&core);
                flag.store(false, Ordering::SeqCst);
            });
        }
        if running {
            ui.spinner();
        }
        for t in self.tests.lock().unwrap().iter() {
            let (c, s) = match t.status {
                Status::Pass => (egui::Color32::LIGHT_GREEN, "PASS"),
                Status::Fail => (egui::Color32::LIGHT_RED, "FAIL"),
                Status::Skipped => (egui::Color32::YELLOW, "SKIPPED"),
            };
            ui.colored_label(c, format!("[{s}] {}", t.name));
            ui.label(&t.detail);
        }
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        let h = &self.core.hw;
        ui.label(format!("GPU: {} ({} MB VRAM, cc {})", h.gpu_name.as_deref().unwrap_or("brak karty NVIDIA"), h.vram_mb, h.compute_capability.as_deref().unwrap_or("-")));
        ui.label(format!("CPU: {} wątków, RAM: {} MB", h.cpu_threads, h.ram_mb));
        ui.label(format!("Backend: {:?}, profil: {:?}", h.backend, h.profile));
        ui.label(format!("sd: {}", h.sd_exe(&self.core.cfg.bin_dir).map_or("nie znaleziono (fetch-binaries.ps1)".to_string(), |p| p.display().to_string())));
        ui.separator();
        ui.label(format!("modele: {}", self.core.cfg.models_dir.display()));
        ui.label(format!("dane: {}", self.core.cfg.data_dir.display()));
        ui.label(format!("MCP HTTP: http://127.0.0.1:{}/mcp (SSE: /sse)", self.core.cfg.http_port));
        ui.label("Zmiana ścieżek/portu: edytuj config.json obok exe i uruchom ponownie.");
        ui.separator();
        ui.heading("Generowanie przez API Cloudflare");
        ui.label("Bez modeli na dysku i bez karty graficznej. Opisy i obrazy wzorcowe są wtedy wysyłane do Cloudflare. Darmowe konto ma dzienny limit.");
        ui.horizontal(|ui| {
            ui.label("numer konta (Account ID)");
            ui.add(egui::TextEdit::singleline(&mut self.account.account_id).desired_width(260.0));
        });
        ui.horizontal(|ui| {
            ui.label("klucz API (uprawnienie Workers AI)");
            ui.add(egui::TextEdit::singleline(&mut self.account.token).password(true).desired_width(260.0));
            if ui.button("Zapisz konto").clicked() {
                self.account_status = match self.account.save(&self.core.cfg.cloudflare_file) {
                    Ok(()) if self.account.token.trim().is_empty() => "Usunięto dane konta".into(),
                    Ok(()) => "Zapisano; model cloudflare-flux-2-klein-4b jest na liście modeli".into(),
                    Err(e) => format!("Błąd: {e}"),
                };
                self.cache = Cache::load(&self.core);
            }
        });
        ui.horizontal(|ui| {
            let mut limit = self.account.limit();
            ui.label("dzienny limit jednostek (darmowe jest 10 000)");
            if ui.add(egui::DragValue::new(&mut limit).range(0..=1_000_000).speed(100)).changed() {
                self.account.daily_limit = Some(limit);
            }
            if let Some(a) = crate::cloud::Account::load(&self.core.cfg.cloudflare_file) {
                ui.label(format!("dziś zużyte przez ten program: {:.0} z {}", a.used_today(), a.limit()));
            }
        });
        if self.account.limit() > 10_000 {
            ui.colored_label(egui::Color32::YELLOW, "Powyżej 10 000 na płatnym planie Cloudflare nalicza opłaty.");
        }
        ui.label("Zmiana limitu działa po naciśnięciu „Zapisz konto”.");
        ui.label(&self.account_status);
        ui.separator();
        ui.heading("Profil stylu projektu");
        ui.horizontal(|ui| {
            ui.label("nazwa");
            ui.text_edit_singleline(&mut self.preset.name);
        });
        ui.label("słowa kluczowe (oświetlenie, paleta, klimat)");
        ui.text_edit_multiline(&mut self.preset.keywords);
        ui.label("negatywny prompt");
        ui.text_edit_singleline(&mut self.preset.negative);
        ui.label("LoRA: nazwa:waga, nazwa:waga");
        ui.text_edit_singleline(&mut self.preset_loras);
        ui.label("obraz stylu (opcjonalnie, ścieżka)");
        let mut r = self.preset.reference_image.clone().unwrap_or_default();
        ui.text_edit_singleline(&mut r);
        self.preset.reference_image = (!r.is_empty()).then_some(r);
        if ui.button("Zapisz profil").clicked() {
            self.preset.loras = self
                .preset_loras
                .split(',')
                .filter_map(|p| {
                    let (n, w) = p.trim().split_once(':')?;
                    Some(crate::core::LoraRef { name: n.trim().into(), weight: w.trim().parse().ok()? })
                })
                .collect();
            self.status = match self.core.save_style(&self.preset) {
                Ok(()) => format!("Zapisano styl '{}'", self.preset.name),
                Err(e) => format!("Błąd: {e}"),
            };
        }
        ui.label(&self.status);
    }
}

impl eframe::App for GuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.cache.at.elapsed() > std::time::Duration::from_secs(2) {
            self.cache = Cache::load(&self.core);
        }
        if let Some(rx) = &self.rx {
            let res = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(jobs::CANCELLED.into())),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(res) = res {
                match res {
                    Ok(r) => {
                        self.status = "Gotowe".into();
                        self.last = Some(r);
                        self.cache = Cache::load(&self.core);
                    }
                    Err(e) => self.status = format!("Błąd: {e}"),
                }
                self.rx = None;
            }
        }
        if let Some(rx) = &self.job_rx {
            if let Ok((msg, glb)) = rx.try_recv() {
                self.status = msg;
                self.job_rx = None;
                // świeżo wygenerowany model od razu otwiera się w podglądzie
                if let Some(g) = glb.filter(|g| !g.is_empty()) {
                    self.pending_view = Some((g, "nowy model".into()));
                }
            }
        }
        if let Some((glb, title)) = self.pending_view.take() {
            self.open_viewer(&glb, title);
        }
        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Generate, "Generuj");
                ui.selectable_value(&mut self.tab, Tab::GameSets, "Zestawy do gry");
                ui.selectable_value(&mut self.tab, Tab::Plan, "Plan gry");
                ui.selectable_value(&mut self.tab, Tab::Library, "Biblioteka");
                ui.selectable_value(&mut self.tab, Tab::Diagnostics, "Diagnostyka / Testy");
                ui.selectable_value(&mut self.tab, Tab::Settings, "Ustawienia");
            });
        });
        self.jobs_panel(ctx);
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Generate => self.generate_tab(ui, ctx),
            Tab::GameSets => self.sets_tab(ui, ctx),
            Tab::Plan => self.plan_tab(ui, ctx),
            Tab::Library => self.library_tab(ui),
            Tab::Diagnostics => self.diagnostics_tab(ui),
            Tab::Settings => self.settings_tab(ui),
        });
        self.viewer_window(ctx);
    }
}

impl GuiApp {
    fn open_viewer(&mut self, glb: &str, title: String) {
        match crate::preview::load_glb(glb) {
            Ok(mesh) => {
                let tex = mesh.texture_size().map_or("brak (kolory wierzchołków)".to_string(), |(w, h)| format!("{w}x{h}"));
                let normals = if mesh.has_normals() { "tak" } else { "NIE: silniki pokażą cieniowanie płaskie (fasetki)" };
                let info = format!("{} trójkątów | tekstura: {tex} | normalne w pliku: {normals}", mesh.triangles());
                self.viewer = Some(Viewer { title, mesh, view: Default::default(), tex: None, dirty: true, refine: false, auto: false, info });
            }
            Err(e) => self.status = format!("Podgląd 3D: {e}"),
        }
    }

    fn viewer_window(&mut self, ctx: &egui::Context) {
        const SIZE: u32 = 512;
        let Some(v) = self.viewer.as_mut() else { return };
        let mut open = true;
        egui::Window::new(format!("Podgląd 3D: {}", v.title)).id(egui::Id::new("viewer3d")).open(&mut open).default_size([560.0, 650.0]).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut v.auto, "obracaj");
                if ui.checkbox(&mut v.view.clay, "glina (sama geometria)").changed() {
                    v.dirty = true;
                }
                if ui.button("reset widoku").clicked() {
                    v.view = crate::preview::View { clay: v.view.clay, ..Default::default() };
                    v.dirty = true;
                }
            });
            ui.label(&v.info);
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(SIZE as f32, SIZE as f32), egui::Sense::click_and_drag());
            let mut moving = v.auto;
            if resp.dragged() {
                let d = resp.drag_delta();
                v.view.yaw += d.x * 0.01;
                v.view.pitch = (v.view.pitch + d.y * 0.01).clamp(-1.5, 1.5);
                moving = true;
            }
            if resp.hovered() {
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll != 0.0 {
                    v.view.zoom = (v.view.zoom * (1.0 + scroll * 0.002)).clamp(0.3, 6.0);
                    moving = true;
                }
            }
            if v.auto {
                v.view.yaw += ui.input(|i| i.unstable_dt) * 0.6;
                ctx.request_repaint();
            }
            if moving {
                v.dirty = true;
            }
            // w ruchu rysujemy szybko (bez supersamplingu), po zatrzymaniu raz w pełnej jakości
            if v.dirty || (v.refine && !moving) {
                let img = crate::preview::render(&v.mesh, &v.view, SIZE, if moving { 1 } else { 2 }, [30, 32, 38]);
                let ci = egui::ColorImage::from_rgba_unmultiplied([SIZE as usize, SIZE as usize], img.as_raw());
                match &mut v.tex {
                    Some(t) => t.set(ci, egui::TextureOptions::LINEAR),
                    None => v.tex = Some(ctx.load_texture("viewer3d", ci, egui::TextureOptions::LINEAR)),
                }
                v.refine = moving;
                v.dirty = false;
                if moving {
                    ctx.request_repaint();
                }
            }
            if let Some(t) = &v.tex {
                ui.painter().image(t.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
            }
            ui.label("Przeciągnij myszą, żeby obracać; kółko myszy = zoom.");
        });
        if !open {
            self.viewer = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bez karty i okna: sprawdza, że każda zakładka się rysuje, także z planem i trwającym zadaniem.
    #[test]
    fn every_tab_draws_without_a_window() {
        let dir = std::env::temp_dir().join(format!("truchan-gui-{}", std::process::id()));
        let core = Arc::new(Core::new(crate::config::Config::default_for(&dir)));
        let items = serde_json::from_value(serde_json::json!([
            {"name": "goblin", "prompt": "a goblin"}, {"name": "map", "kind": "tileset", "ground": "grass", "over": "dirt"},
            {"name": "skins", "kind": "variants", "source": "goblin", "variants": ["a", "b"]}, {"name": "walk", "kind": "animation", "source": "goblin", "motion": "walking"}])).unwrap();
        let p = core.make_plan(crate::plan::PlanRequest { description: "gra".into(), items, ..Default::default() }).unwrap();
        let (tx, rx) = mpsc::channel::<()>();
        let job = jobs::submit(&core, "długie zadanie", move |_| {
            jobs::expect(3);
            jobs::inner(1, 4);
            let _ = rx.recv();
            Ok(serde_json::Value::Null)
        });
        while core.jobs.get(&job).unwrap().inner.is_none() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut app = GuiApp::new(core.clone());
        let ctx = egui::Context::default();
        let mut texts = String::new();
        let mut draw = |app: &mut GuiApp| {
            let out = ctx.run(Default::default(), |ctx| {
                app.jobs_panel(ctx);
                egui::CentralPanel::default().show(ctx, |ui| match app.tab {
                    Tab::Generate => app.generate_tab(ui, ctx),
                    Tab::GameSets => app.sets_tab(ui, ctx),
                    Tab::Plan => app.plan_tab(ui, ctx),
                    Tab::Library => app.library_tab(ui),
                    Tab::Diagnostics => app.diagnostics_tab(ui),
                    Tab::Settings => app.settings_tab(ui),
                });
            });
            texts.extend(out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(format!("{}\n", t.galley.text())) } else { None }));
        };
        for t in [Tab::Generate, Tab::GameSets, Tab::Library, Tab::Diagnostics, Tab::Settings, Tab::Plan] {
            app.tab = t;
            draw(&mut app);
        }
        app.plan.show(p.clone());
        draw(&mut app);
        draw(&mut app);
        for t in ["Przerwij", "długie zadanie", "Generowanie przez API Cloudflare", "Ułóż listę grafik", "goblin (obiekt)", "skins (wersje z: goblin)"] {
            assert!(texts.contains(t), "brak napisu '{t}'");
        }
        // zmiana w oknie trafia do planu, a błędna lista zostaje w oknie z opisem błędu
        app.plan.lines[2] = "made of ice\n\nmade of gold".into();
        app.plan.changed = true;
        assert_eq!(app.save_open_plan().as_ref(), Some(&p.id));
        assert_eq!(core.get_plan(&p.id).unwrap().items[2].variants, ["made of ice", "made of gold"]);
        app.plan.lines[2] = String::new();
        app.plan.changed = true;
        assert!(app.save_open_plan().is_none() && app.plan.status.contains("skins"));
        drop(tx);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
