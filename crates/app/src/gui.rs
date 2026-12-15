use crate::core::{Core, GenReply, GenRequest, RefImage};
use crate::selftest::{self, Status, TestResult};
use eframe::egui;
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Mutex};

#[derive(PartialEq)]
enum Tab {
    Generate,
    Library,
    Diagnostics,
    Settings,
}

/// Dane z dysku odświeżane co 2 s zamiast w każdej klatce.
struct Cache {
    at: std::time::Instant,
    checkpoints: Vec<String>,
    styles: Vec<String>,
    assets: Vec<crate::core::Asset>,
    model3d: bool,
}

impl Cache {
    fn load(core: &Core) -> Self {
        Cache {
            at: std::time::Instant::now(),
            checkpoints: core.list_models().into_iter().filter(|m| m.kind == "checkpoint").map(|m| m.name).collect(),
            styles: core.styles().into_iter().map(|s| s.name).collect(),
            assets: core.assets(),
            model3d: core.model3d_ready(),
        }
    }
}

pub struct GuiApp {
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
    job_rx: Option<mpsc::Receiver<String>>,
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
            cache: Cache::load(&core),
            core,
            tab: match std::env::var("TRUCHAN_TAB").as_deref() {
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
        let (core, ctx) = (self.core.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(core.generate(req));
            ctx.request_repaint();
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
                            let r = if ops == ["model3d"] {
                                core.generate_model_3d(crate::core::Model3dRequest { asset_id: Some(id.clone()), ..Default::default() }).map(|r| r.asset.mesh.get("glb").cloned().unwrap_or_default())
                            } else if ops.is_empty() { core.upscale(&id, None, 1).map(|r| r.asset.image_path) } else { core.process(&id, &ops, 30.0).map(|r| r.1.join(", ")) };
                            let _ = tx.send(match r {
                                Ok(f) => format!("Zapisano: {f}"),
                                Err(e) => format!("Błąd: {e}"),
                            });
                            ctx2.request_repaint();
                        });
                        self.job_rx = Some(rx);
                        self.status = "Przetwarzanie...".into();
                    }
                });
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
                        ui.label(format!("{} {}x{}{badge}", a.mode, a.width, a.height));
                        ui.label(a.prompt.chars().take(26).collect::<String>());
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
            if let Ok(res) = rx.try_recv() {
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
            if let Ok(msg) = rx.try_recv() {
                self.status = msg;
                self.job_rx = None;
            }
        }
        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Generate, "Generuj");
                ui.selectable_value(&mut self.tab, Tab::Library, "Biblioteka");
                ui.selectable_value(&mut self.tab, Tab::Diagnostics, "Diagnostyka / Testy");
                ui.selectable_value(&mut self.tab, Tab::Settings, "Ustawienia");
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Generate => self.generate_tab(ui, ctx),
            Tab::Library => self.library_tab(ui),
            Tab::Diagnostics => self.diagnostics_tab(ui),
            Tab::Settings => self.settings_tab(ui),
        });
    }
}
