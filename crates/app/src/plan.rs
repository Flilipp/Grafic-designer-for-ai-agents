//! Plan gry: z opisu gry powstaje lista grafik, a program robi je po kolei. Plan leży w `data/plans/<id>.json`
//! i pamięta gotowe obrazy, więc po przerwie albo błędzie robi tylko to, czego brakuje.
use crate::core::{attempts_or, looks_polish, Asset, Core, GenRequest};
use crate::gamesets::{AnimationRequest, TilesetRequest, VariantsRequest};
use crate::{cloud, jobs};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

const MAX_ITEMS: usize = 60;
/// Klucz wyniku pozycji, która daje jeden zasób.
const MAIN: &str = "main";

#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Object,
    Variants,
    Animation,
    Tileset,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Item {
    pub name: String,
    pub kind: Kind,
    /// object: wygląd po angielsku
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    /// variants, animation: nazwa wcześniejszego obiektu
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<String>,
    /// animation: ruch, własne pozy i szczegóły do zachowania
    #[serde(skip_serializing_if = "String::is_empty")]
    pub motion: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub poses: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub keep: String,
    #[serde(rename = "loop", skip_serializing_if = "Option::is_none")]
    pub looped: Option<bool>,
    /// tileset: podłoże, drugi teren i rodzaj (path | terrain)
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ground: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub over: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tiles: String,
    /// gotowe zasoby: "main" albo opis wariantu -> id zasobu
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub results: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Item {
    fn keys(&self) -> Vec<String> {
        if self.kind == Kind::Variants { self.variants.clone() } else { vec![MAIN.into()] }
    }

    /// Gotowe zasoby w kolejności z planu (poziom 2 przed 3).
    pub fn ordered(&self) -> Vec<String> {
        self.keys().iter().filter_map(|k| self.results.get(k).cloned()).collect()
    }

    /// Ile obrazów trzeba zrobić, do paska postępu.
    fn images(&self) -> u32 {
        match self.kind {
            Kind::Object => 1,
            Kind::Variants => self.variants.len() as u32,
            Kind::Animation => crate::gamesets::pose_count(&self.motion, &self.poses).max(1),
            Kind::Tileset => 2,
        }
    }
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Plan {
    pub id: String,
    pub created: u64,
    pub description: String,
    /// wspólny styl, dopisywany do każdego obiektu
    pub style: String,
    pub items: Vec<Item>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl Plan {
    pub fn title(&self) -> String {
        if self.description.is_empty() { self.id.clone() } else { self.description.chars().take(60).collect() }
    }
}

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct PlanRequest {
    /// opis gry; bez `items` listę układa model
    pub description: String,
    pub items: Vec<Item>,
    pub style: Option<String>,
    /// istniejący plan do zmiany: `items` i `style` zastępują stare, a gotowe obrazy zostają, gdy pozycja się nie zmieniła
    pub id: Option<String>,
}

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct RunRequest {
    pub id: String,
    /// tylko te pozycje (nazwy); puste = wszystkie
    pub only: Vec<String>,
    /// zrób od nowa także gotowe pozycje (stare obrazy zostają w bibliotece)
    pub redo: bool,
    pub attempts: Option<u32>,
}

const QUESTION: &str = r#"You plan the graphics for a video game. Read the description and list what has to be drawn. Write everything in English, also when the description is in another language.

style: the art style in 4 to 8 words, for example "hand-painted fantasy cartoon, bold outlines". No camera view.
objects: every character, enemy, building and item that the description names, each one once. Add others only when the game cannot work without them.
- name: short, lower case, underscores.
- looks: 10 to 25 words about what can be seen: body or shape, materials, colours, clothing, what it holds. Describe level 1. Write a tower as a tall building with walls and a roof or a platform at the top, for example "tall round tower of grey stone, narrow arrow slits, wooden platform with a red banner". No style, no view, no actions, no game rules, never write what is missing.
- levels: when the description says that a thing has levels or can be upgraded, two texts for that thing: what is visibly added to it at level 2 and at level 3, for example "adds a second storey and iron bands". It stays the same thing. Enemies and other things: an empty list.
- moves: every movement that the description names for a character: walk, run, attack. Enemies that march need walk, fighters need attack. Empty for buildings and items.
- weapon: what a character fights with, for example "a wooden club", or an empty text.
maps: the ground of the map, never listed among objects. kind path is a road on the ground, kind terrain is the edge between two grounds, such as grass and water. ground and over are plain materials, for example "short green grass" and "dry brown dirt".

Description of the game: "#;

#[derive(Deserialize, Default)]
#[serde(default)]
struct Draft {
    style: String,
    objects: Vec<DraftObject>,
    maps: Vec<DraftMap>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DraftObject {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    looks: String,
    levels: Vec<String>,
    moves: Vec<String>,
    weapon: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DraftMap {
    kind: String,
    ground: String,
    over: String,
}

fn draft_schema() -> Value {
    let s = |n: u32| json!({"type": "string", "maxLength": n});
    json!({"type": "object", "additionalProperties": false, "required": ["style", "objects", "maps"], "properties": {
        "style": s(120),
        "objects": {"type": "array", "minItems": 1, "maxItems": 10, "items": {"type": "object", "additionalProperties": false, "required": ["name", "type", "looks", "levels", "moves", "weapon"], "properties": {
            "name": s(30), "type": {"type": "string", "enum": ["character", "building", "item"]}, "looks": s(200),
            "levels": {"type": "array", "maxItems": 2, "items": s(110)},
            "moves": {"type": "array", "maxItems": 3, "items": {"type": "string", "enum": ["walk", "run", "attack"]}},
            "weapon": s(40)}}},
        "maps": {"type": "array", "minItems": 1, "maxItems": 3, "items": {"type": "object", "additionalProperties": false, "required": ["kind", "ground", "over"], "properties": {
            "kind": {"type": "string", "enum": ["path", "terrain"]}, "ground": s(60), "over": s(60)}}}
    }})
}

fn slug(name: &str) -> String {
    let s: String = name.trim().to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    s.split('_').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("_")
}

/// Bronie, dla których gotowe pozy ataku (zamach i uderzenie) mają sens.
fn is_hand_weapon(w: &str) -> bool {
    const HAND: [&str; 17] = ["club", "sword", "axe", "hammer", "mace", "staff", "spear", "dagger", "knife", "pickaxe", "stick", "blade", "flail", "scythe", "shovel", "wrench", "bat"];
    w.to_lowercase().split(|c: char| !c.is_alphabetic()).any(|x| HAND.contains(&x))
}

/// Odpowiedź modelu -> pozycje planu. Kolejność: obiekty, mapy, a potem wersje i animacje, które obiektów potrzebują.
fn items_from(d: Draft) -> (Vec<Item>, Vec<String>) {
    let (mut objects, mut sets, mut maps, mut notes) = (vec![], vec![], vec![], vec![]);
    let mut names = std::collections::HashSet::new();
    for o in d.objects {
        let name = slug(&o.name);
        // teren jest w `maps`, mimo prośby model wpisuje go czasem także jako obiekt
        let ground = ["road", "path", "ground", "terrain", "meadow", "grass", "dirt", "map", "background", "field"];
        if name.is_empty() || o.looks.trim().is_empty() || (o.kind != "character" && name.split('_').any(|w| ground.contains(&w))) || !names.insert(name.clone()) {
            continue;
        }
        // "no doors" w opisie dla modelu obrazów działa odwrotnie: przywołuje drzwi
        let looks: Vec<&str> = o.looks.trim().trim_end_matches('.').split(',').map(str::trim).filter(|p| !p.is_empty() && !p.to_lowercase().starts_with("no ")).collect();
        let looks = looks.join(", ");
        let view = match o.kind.as_str() {
            "character" => ", full body, side view, facing right",
            "building" => ", whole building, seen slightly from above",
            _ => "",
        };
        objects.push(Item { name: name.clone(), prompt: format!("{looks}{view}"), ..Default::default() });
        let levels: Vec<String> = o.levels.iter().map(|l| {
            let l = l.trim().trim_end_matches('.');
            // "level 2: adds..." opisuje numer, a nie wygląd
            l.split_once(':').filter(|(a, _)| a.to_lowercase().contains("level")).map_or(l, |x| x.1.trim()).to_string()
        }).filter(|l| !l.is_empty()).collect();
        // poziomy ulepszeń mają budowle i przedmioty gracza; przy wrogach model je zmyśla
        if !levels.is_empty() && o.kind != "character" {
            sets.push(Item { name: format!("{name}_levels"), kind: Kind::Variants, source: name.clone(), variants: dedup(levels), ..Default::default() });
        }
        if o.kind != "character" {
            continue;
        }
        for m in dedup(o.moves) {
            let motion = match m.as_str() {
                "walk" => "walking in place, side view".to_string(),
                "run" => "running in place, side view".to_string(),
                _ if is_hand_weapon(&o.weapon) => format!("swinging {}", o.weapon.trim()),
                _ => {
                    notes.push(format!("{name}: pominięto animację ataku, bo gotowe pozy pasują tylko do broni ręcznej; dodaj pozycję z własną listą poses"));
                    continue;
                }
            };
            let looped = (m == "attack").then_some(false);
            // bez tego w próbie sztylet znikał z części klatek chodu
            let weapon = o.weapon.trim().trim_end_matches('.');
            let keep = if is_hand_weapon(weapon) { format!("{weapon} in the hand") } else { String::new() };
            sets.push(Item { name: format!("{name}_{m}"), kind: Kind::Animation, source: name.clone(), motion, keep, looped, ..Default::default() });
        }
    }
    let mut seen = vec![];
    for m in d.maps {
        let (g, o) = (m.ground.trim().to_lowercase(), m.over.trim().to_lowercase());
        if g.is_empty() || o.is_empty() || g == o || seen.contains(&(g.clone(), o.clone())) {
            continue;
        }
        let name = format!("map_{}", maps.len() + 1);
        maps.push(Item { name, kind: Kind::Tileset, ground: g.clone(), over: o.clone(), tiles: if m.kind == "terrain" { "terrain".into() } else { "path".into() }, ..Default::default() });
        seen.push((g, o));
    }
    objects.extend(maps);
    objects.extend(sets);
    (objects, notes)
}

fn dedup(v: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    v.into_iter().for_each(|x| if !out.contains(&x) { out.push(x) });
    out
}

/// Sprawdza listę, zanim cokolwiek powstanie: błąd w pozycji 20 nie może wyjść na jaw po godzinie.
fn validate(items: &mut [Item]) -> Result<(), String> {
    if items.is_empty() || items.len() > MAX_ITEMS {
        return Err(format!("plan musi mieć od 1 do {MAX_ITEMS} pozycji"));
    }
    let mut objects: Vec<String> = vec![];
    let mut names = std::collections::HashSet::new();
    for i in items.iter_mut() {
        i.name = slug(&i.name);
        i.source = slug(&i.source);
        i.variants = dedup(i.variants.iter().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).collect());
        let n = &i.name;
        if n.is_empty() || !names.insert(n.clone()) {
            return Err(format!("każda pozycja planu musi mieć własną nazwę (powtórzona albo pusta: '{n}')"));
        }
        let needs_source = matches!(i.kind, Kind::Variants | Kind::Animation);
        if needs_source && !objects.contains(&i.source) {
            return Err(format!("{n}: source musi być nazwą wcześniejszej pozycji object, a jest '{}'", i.source));
        }
        match i.kind {
            Kind::Object if i.prompt.trim().is_empty() => return Err(format!("{n}: podaj prompt")),
            Kind::Object => objects.push(n.clone()),
            Kind::Variants if i.variants.is_empty() || i.variants.len() > 16 => return Err(format!("{n}: podaj od 1 do 16 variants")),
            Kind::Animation if i.motion.trim().is_empty() && i.poses.is_empty() => return Err(format!("{n}: podaj motion albo poses")),
            Kind::Tileset if i.ground.trim().is_empty() || i.over.trim().is_empty() => return Err(format!("{n}: podaj ground i over")),
            _ => {}
        }
    }
    Ok(())
}

/// Czy zmieniło się to, od czego zależy obraz.
fn same_work(a: &Item, b: &Item) -> bool {
    let strip = |i: &Item| json!(Item { results: Default::default(), error: None, variants: vec![], ..i.clone() });
    strip(a) == strip(b)
}

impl Core {
    fn plan_path(&self, id: &str) -> Result<PathBuf, String> {
        // id trafia do nazwy pliku
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(format!("niepoprawny numer planu '{id}'"));
        }
        Ok(self.cfg.data_dir.join("plans").join(format!("{id}.json")))
    }

    pub fn get_plan(&self, id: &str) -> Result<Plan, String> {
        let txt = std::fs::read_to_string(self.plan_path(id)?).map_err(|_| format!("nie ma planu '{id}'"))?;
        serde_json::from_str(&txt).map_err(|e| format!("plan '{id}' jest uszkodzony: {e}"))
    }

    /// Od najnowszego.
    pub fn plans(&self) -> Vec<Plan> {
        let dir = std::fs::read_dir(self.cfg.data_dir.join("plans"));
        let mut v: Vec<Plan> = dir.into_iter().flatten().flatten().filter_map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()).collect();
        v.sort_by(|a, b| (b.created, &b.id).cmp(&(a.created, &a.id)));
        v
    }

    fn save_plan(&self, p: &Plan) -> Result<(), String> {
        let path = self.plan_path(&p.id)?;
        std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(p).unwrap()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| format!("zapis planu: {e}"))
    }

    /// Nowy plan z opisu albo z gotowej listy; z `id` zmienia istniejący.
    pub fn make_plan(&self, req: PlanRequest) -> Result<Plan, String> {
        let old = req.id.as_deref().map(|id| self.get_plan(id)).transpose()?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        let mut plan = old.clone().unwrap_or(Plan { id: format!("plan{:x}", now.as_millis()), created: now.as_secs(), ..Default::default() });
        if !req.description.trim().is_empty() {
            plan.description = req.description.trim().into();
        }
        if req.items.is_empty() {
            // zmiana samego stylu nie układa listy od nowa
            if old.is_none() || !req.description.trim().is_empty() {
                if plan.description.is_empty() {
                    return Err("podaj opis gry (description) albo listę grafik (items)".into());
                }
                jobs::step("układanie listy grafik");
                let v = self.assistant.write(&self.cfg, format!("{QUESTION}{}", plan.description), draft_schema(), 2500)?;
                let d: Draft = serde_json::from_value(v).map_err(|e| format!("model zwrócił niepełny plan: {e}"))?;
                plan.style = d.style.trim().trim_end_matches('.').into();
                (plan.items, plan.warnings) = items_from(d);
                if looks_polish(&plan.description) {
                    plan.warnings.push("opis jest po polsku: model lepiej rozumie angielski i mógł coś pominąć albo źle przetłumaczyć, więc przejrzyj listę".into());
                }
            }
        } else {
            plan.items = req.items;
            plan.warnings.clear();
        }
        if let Some(s) = req.style {
            plan.style = s.trim().into();
        }
        validate(&mut plan.items)?;
        // gotowe obrazy zostają tylko przy pozycjach, które się nie zmieniły (tak samo ich źródło i styl)
        let old = old.unwrap_or_default();
        let same = |i: &Item| old.items.iter().find(|o| o.name == i.name && same_work(o, i));
        let sources: Vec<(String, bool)> = plan.items.iter().map(|i| (i.name.clone(), same(i).is_some() && old.style == plan.style)).collect();
        for i in plan.items.iter_mut() {
            let kept = if matches!(i.kind, Kind::Object | Kind::Tileset) { old.style == plan.style } else { sources.iter().any(|s| s.0 == i.source && s.1) };
            let before = same(i).filter(|_| kept).map(|o| o.results.clone()).unwrap_or_default();
            (i.results, i.error) = (before, None);
            let keys = i.keys();
            i.results.retain(|k, _| keys.contains(k));
        }
        self.save_plan(&plan)?;
        Ok(plan)
    }

    /// Których obrazów pozycji brakuje (także usuniętych z biblioteki).
    pub fn missing_in(&self, i: &Item) -> Vec<String> {
        i.keys().into_iter().filter(|k| !i.results.get(k).is_some_and(|id| self.get_asset(id).is_some())).collect()
    }

    /// Plan ze stanem każdej pozycji, do pokazania agentowi albo w oknie.
    pub fn plan_status(&self, p: &Plan) -> Value {
        let items: Vec<Value> = p.items.iter().map(|i| {
            let left = self.missing_in(i).len();
            let status = match (left, &i.error) {
                (0, _) => "done",
                (_, Some(_)) => "failed",
                (l, _) if l < i.keys().len() => "partial",
                _ => "todo",
            };
            let assets: Vec<Asset> = i.ordered().iter().filter_map(|id| self.get_asset(id)).collect();
            let issues: Vec<&String> = assets.iter().filter_map(|a| a.quality.as_ref()).flat_map(|q| &q.issues).collect();
            let mut v = json!(i);
            v["status"] = status.into();
            v["issues"] = json!(issues);
            v["files"] = json!(assets.iter().map(|a| a.sprites.get("sheet").unwrap_or(&a.image_path)).collect::<Vec<_>>());
            v
        }).collect();
        let done = items.iter().filter(|i| i["status"] == "done").count();
        json!({"id": p.id, "description": p.description, "style": p.style, "warnings": p.warnings, "done": done, "total": items.len(), "items": items})
    }

    /// Robi brakujące pozycje po kolei. Nieudana nie zatrzymuje reszty; zatrzymuje przerwanie i wyczerpany limit API.
    pub fn run_plan(&self, req: RunRequest) -> Result<Value, String> {
        attempts_or(req.attempts, None)?;
        let mut plan = self.get_plan(&req.id)?;
        let only: Vec<String> = req.only.iter().map(|n| slug(n)).collect();
        if let Some(n) = only.iter().find(|n| !plan.items.iter().any(|i| i.name == **n)) {
            return Err(format!("w planie nie ma pozycji '{n}'"));
        }
        let chosen = |i: &Item| only.is_empty() || only.contains(&i.name);
        for i in plan.items.iter_mut().filter(|i| chosen(i)) {
            i.error = None;
            if req.redo {
                i.results.clear();
            }
        }
        self.save_plan(&plan)?;
        let cost = |i: &Item| if i.kind == Kind::Variants { self.missing_in(i).len() as u32 } else { i.images() };
        let todo: Vec<(String, u32)> = plan.items.iter().filter(|i| chosen(i) && !self.missing_in(i).is_empty()).map(|i| (i.name.clone(), cost(i))).collect();
        jobs::fix_total(todo.iter().map(|t| t.1).sum());
        let mut done = 0;
        for (name, cost) in todo {
            jobs::check()?;
            done += cost;
            // plan mógł się zmienić w trakcie: pozycji szukamy po nazwie, usuniętą pomijamy
            let Some(n) = plan.items.iter().position(|i| i.name == name) else {
                jobs::set_done(done);
                continue;
            };
            jobs::step(name);
            let r = self.run_item(&mut plan, n, req.attempts);
            // plan zmieniony w trakcie (np. poprawiony opis dalszej pozycji) nie może stracić tych zmian
            let ran = plan.items[n].clone();
            plan = self.get_plan(&req.id)?;
            let error = r.as_ref().err().filter(|_| !jobs::cancelled()).cloned();
            if let Some(i) = plan.items.iter_mut().find(|i| i.name == ran.name && same_work(i, &ran)) {
                i.results = ran.results;
                i.error = error.clone();
            }
            self.save_plan(&plan)?;
            jobs::check()?;
            if let Some(e) = error.filter(|e| e.contains(cloud::LIMIT)) {
                return Err(format!("{e}. Gotowe grafiki są zapisane; uruchom ten sam plan po odnowieniu limitu, a zrobi resztę"));
            }
            jobs::set_done(done);
        }
        Ok(self.plan_status(&plan))
    }

    fn run_item(&self, plan: &mut Plan, n: usize, attempts: Option<u32>) -> Result<(), String> {
        let item = plan.items[n].clone();
        let tags = vec![plan.id.clone(), item.name.clone()];
        let source = || {
            let s = plan.items.iter().find(|i| i.name == item.source).and_then(|i| i.results.get(MAIN)).filter(|id| self.get_asset(id).is_some());
            s.cloned().ok_or_else(|| format!("najpierw musi powstać '{}'", item.source))
        };
        let full = |p: &str| if plan.style.is_empty() { p.to_string() } else { format!("{p}, {}", plan.style) };
        let id = match item.kind {
            Kind::Object => {
                let req = GenRequest { prompt: full(&item.prompt), check_text: Some(item.prompt.clone()), width: Some(768), height: Some(768), transparent: Some(true), attempts, tags, ..Default::default() };
                self.generate(req)?.asset.id
            }
            Kind::Animation => {
                let req = AnimationRequest { asset_id: Some(source()?), motion: item.motion.clone(), poses: item.poses.clone(), keep: Some(item.keep.clone()), looped: item.looped, attempts, tags, ..Default::default() };
                self.generate_animation(req)?.asset.id
            }
            Kind::Tileset => {
                let req = TilesetRequest { kind: (!item.tiles.is_empty()).then(|| item.tiles.clone()), ground_prompt: Some(full(&item.ground)), over_prompt: Some(full(&item.over)), tags, ..Default::default() };
                self.generate_tileset(req)?.asset.id
            }
            Kind::Variants => {
                let source = source()?;
                // osobno, żeby każda gotowa wersja została w planie także po przerwaniu
                let mut errors = vec![];
                for v in self.missing_in(&item) {
                    jobs::check()?;
                    match self.generate_variants(VariantsRequest { asset_id: source.clone(), variants: vec![v.clone()], attempts, tags: tags.clone(), ..Default::default() }) {
                        Ok(r) => {
                            plan.items[n].results.insert(v, r.items[0].asset.id.clone());
                        }
                        Err(e) if e.contains(cloud::LIMIT) => return Err(e),
                        Err(e) => errors.push(format!("{v}: {e}")),
                    }
                }
                return if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) };
            }
        };
        plan.items[n].results.insert(MAIN.into(), id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core(name: &str) -> Core {
        let dir = std::env::temp_dir().join(format!("truchan-plan-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Core::new(crate::config::Config::default_for(&dir))
    }

    fn items(v: Value) -> Vec<Item> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn answer_of_the_model_becomes_an_ordered_list() {
        // skrócona prawdziwa odpowiedź Qwen3-VL 4B
        let d: Draft = serde_json::from_value(json!({"style": "hand-painted fantasy cartoon", "maps": [
            {"kind": "path", "ground": "short green grass", "over": "dry brown dirt"}, {"kind": "terrain", "ground": "short green grass", "over": "dry brown dirt"}],
          "objects": [
            {"name": "Archer Tower", "type": "building", "looks": "stone tower with red roof, no doors.", "levels": ["level 2: adds a wooden rack", "level 3: adds a stone platform"], "moves": [], "weapon": "none"},
            {"name": "goblin", "type": "character", "looks": "small green goblin", "levels": ["adds a hat"], "moves": ["walk", "attack"], "weapon": "a wooden club"},
            {"name": "dragon", "type": "character", "looks": "large red dragon", "levels": [], "moves": ["attack"], "weapon": "fire breath"},
            {"name": "road", "type": "item", "looks": "wide dirt path", "levels": [], "moves": [], "weapon": "none"},
            {"name": "goblin", "type": "character", "looks": "again", "levels": [], "moves": [], "weapon": ""}]})).unwrap();
        let (mut v, notes) = items_from(d);
        validate(&mut v).unwrap();
        let names: Vec<_> = v.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["archer_tower", "goblin", "dragon", "map_1", "archer_tower_levels", "goblin_walk", "goblin_attack"]);
        assert_eq!(v[0].prompt, "stone tower with red roof, whole building, seen slightly from above");
        assert_eq!(v[4].variants, ["adds a wooden rack", "adds a stone platform"]);
        assert_eq!((v[6].motion.as_str(), v[6].looped), ("swinging a wooden club", Some(false)));
        assert_eq!(v[5].keep, "a wooden club in the hand");
        assert_eq!(notes.len(), 1, "atak smoka nie pasuje do gotowych póz");
    }

    #[test]
    fn broken_lists_are_rejected_before_any_work() {
        let bad = |v: Value| validate(&mut items(v)).unwrap_err();
        assert!(bad(json!([])).contains("od 1"));
        assert!(bad(json!([{"name": "a", "prompt": "x"}, {"name": "A", "prompt": "y"}])).contains("nazwę"));
        assert!(bad(json!([{"name": "w", "kind": "animation", "source": "goblin", "motion": "walking"}, {"name": "goblin", "prompt": "x"}])).contains("source"));
        assert!(bad(json!([{"name": "t", "kind": "tileset", "ground": "grass"}])).contains("over"));
    }

    fn asset(c: &Core, id: &str) {
        let v = json!({"id": id, "created": 1, "prompt": "p", "negative": "", "style": null, "mode": "draft", "model": "m", "seed": 1, "width": 8, "height": 8, "steps": 1, "cfg": 1.0, "image_path": "", "thumb_path": "", "parent_id": null});
        c.add_asset(serde_json::from_value(v).unwrap()).unwrap();
    }

    #[test]
    fn edited_plan_keeps_only_results_that_still_fit() {
        let c = core("edit");
        let list = json!([{"name": "goblin", "prompt": "a goblin"}, {"name": "orc", "prompt": "an orc"}, {"name": "goblin_walk", "kind": "animation", "source": "goblin", "motion": "walking"}, {"name": "orc_walk", "kind": "animation", "source": "orc", "motion": "walking"}]);
        let mut p = c.make_plan(PlanRequest { description: "gra".into(), items: items(list.clone()), ..Default::default() }).unwrap();
        for i in p.items.iter_mut() {
            asset(&c, &i.name);
            i.results.insert(MAIN.into(), i.name.clone());
        }
        c.save_plan(&p).unwrap();
        assert_eq!(c.plan_status(&p)["done"], 4);
        let mut new = items(list);
        new[0].prompt = "a red goblin".into();
        let q = c.make_plan(PlanRequest { id: Some(p.id.clone()), items: new, ..Default::default() }).unwrap();
        let left: Vec<_> = q.items.iter().filter(|i| !c.missing_in(i).is_empty()).map(|i| i.name.as_str()).collect();
        assert_eq!(left, ["goblin", "goblin_walk"], "nowy goblin wymaga nowej animacji, ork zostaje");
        c.delete_asset_entry("orc").unwrap();
        assert!(!c.missing_in(&q.items[1]).is_empty(), "usunięty obraz trzeba zrobić ponownie");
        assert_eq!(c.plans().len(), 1);
        assert!(c.get_plan("../x").is_err());
        let _ = std::fs::remove_dir_all(c.cfg.data_dir.parent().unwrap());
    }

    #[test]
    fn failed_items_do_not_stop_the_rest() {
        let c = core("fail");
        let p = c.make_plan(PlanRequest { items: items(json!([{"name": "a", "prompt": "x"}, {"name": "b", "prompt": "y"}, {"name": "b_walk", "kind": "animation", "source": "b", "motion": "walking"}])), ..Default::default() }).unwrap();
        let r = c.run_plan(RunRequest { id: p.id.clone(), ..Default::default() }).unwrap();
        let status: Vec<_> = r["items"].as_array().unwrap().iter().map(|i| i["status"].as_str().unwrap().to_string()).collect();
        assert_eq!(status, ["failed", "failed", "failed"], "bez modeli nic nie powstaje, ale każda pozycja ma swój błąd");
        assert!(r["items"][2]["error"].as_str().unwrap().contains("'b'"));
        assert!(c.run_plan(RunRequest { id: p.id, only: vec!["nie ma".into()], ..Default::default() }).is_err());
        let _ = std::fs::remove_dir_all(c.cfg.data_dir.parent().unwrap());
    }
}
