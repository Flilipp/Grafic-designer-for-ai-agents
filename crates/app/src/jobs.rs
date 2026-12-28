//! Praca w tle: zadania wykonywane po kolei w osobnym wątku, z postępem i anulowaniem.
//! Zadanie wykonywane w danym wątku jest widoczne przez funkcje modułu (`step`, `check`...), więc kod generowania
//! zgłasza postęp tak samo, gdy działa w kolejce, i gdy ktoś wywoła go wprost (wtedy nic się nie dzieje).
use crate::core::Core;
use serde::Serialize;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const CANCELLED: &str = "przerwano na życzenie";
/// Tyle zakończonych zadań zostaje na liście.
const KEEP: usize = 50;

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

/// Stan zadania pokazywany w oknie i przez MCP.
#[derive(Serialize, Clone, Debug)]
pub struct JobInfo {
    pub id: String,
    pub title: String,
    pub created: u64,
    pub status: Status,
    /// ukończone i wszystkie obrazy; `total` rośnie, gdy zadanie dopiero odkrywa, ile jest do zrobienia
    pub done: u32,
    pub total: u32,
    pub step: String,
    /// postęp wewnątrz bieżącego obrazu albo wideo (krok, liczba kroków), jeśli silnik go podaje
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inner: Option<(u32, u32)>,
    pub secs: f32,
    /// szacunek na podstawie dotychczasowego tempa
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_secs: Option<f32>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub result: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct State {
    info: Mutex<JobInfo>,
    started: Mutex<Option<Instant>>,
    cancel: AtomicBool,
    /// plan gry zna z góry liczbę obrazów, więc wewnętrzne zadania nie dokładają swoich
    fixed: AtomicBool,
}

impl State {
    fn snapshot(&self) -> JobInfo {
        let mut i = self.info.lock().unwrap().clone();
        if i.status == Status::Running {
            i.secs = self.started.lock().unwrap().map_or(0.0, |t| t.elapsed().as_secs_f32());
            if i.done > 0 && i.total > i.done {
                i.left_secs = Some(i.secs / i.done as f32 * (i.total - i.done) as f32);
            }
        }
        i
    }
}

type Work = Box<dyn FnOnce(&Core) -> Result<Value, String> + Send>;

#[derive(Default)]
struct Queue {
    waiting: VecDeque<(Arc<State>, Work)>,
    runner: bool,
}

#[derive(Default)]
pub struct Jobs {
    all: Mutex<Vec<Arc<State>>>,
    queue: Mutex<Queue>,
    counter: std::sync::atomic::AtomicU32,
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<State>>> = const { RefCell::new(None) };
}

fn current<R>(f: impl FnOnce(&State) -> R) -> Option<R> {
    CURRENT.with(|c| c.borrow().as_deref().map(f))
}

/// Czy zadanie tego wątku zostało anulowane.
pub fn cancelled() -> bool {
    current(|s| s.cancel.load(Ordering::SeqCst)).unwrap_or(false)
}

/// Do wstawienia przed każdym dłuższym krokiem: `jobs::check()?`.
pub fn check() -> Result<(), String> {
    if cancelled() { Err(CANCELLED.into()) } else { Ok(()) }
}

pub fn step(text: impl Into<String>) {
    current(|s| {
        let mut i = s.info.lock().unwrap();
        (i.step, i.inner) = (text.into(), None);
    });
}

pub fn inner(now: u32, of: u32) {
    current(|s| s.info.lock().unwrap().inner = Some((now, of)));
}

/// Dokłada `n` obrazów do zrobienia.
pub fn expect(n: u32) {
    current(|s| {
        if !s.fixed.load(Ordering::SeqCst) {
            s.info.lock().unwrap().total += n;
        }
    });
}

/// Ustala liczbę obrazów na stałe; dalsze `expect` są pomijane.
pub fn fix_total(n: u32) {
    current(|s| {
        s.fixed.store(true, Ordering::SeqCst);
        s.info.lock().unwrap().total = n;
    });
}

pub fn advance() {
    current(|s| {
        let mut i = s.info.lock().unwrap();
        i.done += 1;
        i.inner = None;
        if !s.fixed.load(Ordering::SeqCst) {
            i.total = i.total.max(i.done);
        } else {
            i.done = i.done.min(i.total);
        }
    });
}

/// Wyrównuje licznik po pozycji planu, która zrobiła mniej albo więcej obrazów, niż zakładano.
pub fn set_done(n: u32) {
    current(|s| s.info.lock().unwrap().done = n);
}

/// Dokłada zadanie do kolejki i od razu zwraca jego numer.
pub fn submit(core: &Arc<Core>, title: impl Into<String>, work: impl FnOnce(&Core) -> Result<Value, String> + Send + 'static) -> String {
    let jobs = &core.jobs;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let id = format!("job{:x}{:02x}", now.as_millis(), jobs.counter.fetch_add(1, Ordering::SeqCst) % 256);
    let state = Arc::new(State {
        info: Mutex::new(JobInfo { id: id.clone(), title: title.into(), created: now.as_secs(), status: Status::Queued, done: 0, total: 0, step: String::new(), inner: None, secs: 0.0, left_secs: None, result: Value::Null, error: None }),
        started: Mutex::new(None),
        cancel: AtomicBool::new(false),
        fixed: AtomicBool::new(false),
    });
    {
        let mut all = jobs.all.lock().unwrap();
        all.push(state.clone());
        let finished = |s: &Arc<State>| !matches!(s.info.lock().unwrap().status, Status::Queued | Status::Running);
        while all.iter().filter(|s| finished(s)).count() > KEEP {
            let Some(i) = all.iter().position(finished) else { break };
            all.remove(i);
        }
    }
    let mut q = jobs.queue.lock().unwrap();
    q.waiting.push_back((state, Box::new(work)));
    if !q.runner {
        q.runner = true;
        let core = core.clone();
        std::thread::spawn(move || run(&core));
    }
    id
}

fn run(core: &Core) {
    loop {
        let next = {
            // ta sama blokada przy sprawdzaniu i zamykaniu: nowe zadanie nie może trafić między jedno a drugie
            let mut q = core.jobs.queue.lock().unwrap();
            match q.waiting.pop_front() {
                Some((s, _)) if s.cancel.load(Ordering::SeqCst) => continue, // stan ustawiło już `cancel`
                Some(n) => {
                    *n.0.started.lock().unwrap() = Some(Instant::now());
                    n.0.info.lock().unwrap().status = Status::Running;
                    n
                }
                None => {
                    q.runner = false;
                    drop(q);
                    core.assistant.release(); // model do opisów zajmuje kilka GB pamięci
                    return;
                }
            }
        };
        let (state, work) = next;
        CURRENT.with(|c| *c.borrow_mut() = Some(state.clone()));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(core))).unwrap_or_else(|_| Err("nieoczekiwany błąd programu w trakcie zadania".into()));
        CURRENT.with(|c| *c.borrow_mut() = None);
        let secs = state.started.lock().unwrap().map_or(0.0, |t| t.elapsed().as_secs_f32());
        let mut i = state.info.lock().unwrap();
        (i.secs, i.inner) = (secs, None);
        match r {
            Ok(v) => {
                i.status = Status::Done;
                i.total = i.total.max(i.done);
                i.result = v;
            }
            Err(_) if state.cancel.load(Ordering::SeqCst) => i.status = Status::Cancelled,
            Err(e) => {
                i.status = Status::Failed;
                i.error = Some(e);
            }
        }
    }
}

impl Jobs {
    /// Od najnowszego.
    pub fn list(&self) -> Vec<JobInfo> {
        self.all.lock().unwrap().iter().rev().map(|s| s.snapshot()).collect()
    }

    pub fn get(&self, id: &str) -> Option<JobInfo> {
        self.find(id).map(|s| s.snapshot())
    }

    fn find(&self, id: &str) -> Option<Arc<State>> {
        self.all.lock().unwrap().iter().find(|s| s.info.lock().unwrap().id == id).cloned()
    }

    /// Czekające zadanie znika z kolejki od razu; w trwającym najbliższy krok kończy się przerwaniem.
    pub fn cancel(&self, id: &str) -> Result<JobInfo, String> {
        let s = self.find(id).ok_or_else(|| format!("nie ma zadania '{id}'"))?;
        // blokada kolejki: zadanie nie może wystartować między sprawdzeniem stanu a jego zmianą
        let _q = self.queue.lock().unwrap();
        {
            let mut i = s.info.lock().unwrap();
            match i.status {
                Status::Queued => {
                    s.cancel.store(true, Ordering::SeqCst);
                    i.status = Status::Cancelled;
                }
                Status::Running => {
                    s.cancel.store(true, Ordering::SeqCst);
                    i.step = "przerywanie".into();
                }
                _ => return Err("to zadanie już się zakończyło".into()),
            }
        }
        Ok(s.snapshot())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn core(name: &str) -> Arc<Core> {
        Arc::new(Core::new(crate::config::Config::default_for(&std::env::temp_dir().join(format!("truchan-jobs-{name}-{}", std::process::id())))))
    }

    fn wait(c: &Core, id: &str, f: impl Fn(&JobInfo) -> bool) -> JobInfo {
        for _ in 0..500 {
            let i = c.jobs.get(id).unwrap();
            if f(&i) {
                return i;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("zadanie nie osiągnęło stanu: {:?}", c.jobs.get(id));
    }

    #[test]
    fn jobs_run_in_order_and_report_progress() {
        let c = core("order");
        let log = Arc::new(Mutex::new(vec![]));
        let ids: Vec<String> = (0..3)
            .map(|n| {
                let log = log.clone();
                submit(&c, format!("z{n}"), move |_| {
                    expect(2);
                    step("pierwszy");
                    advance();
                    advance();
                    log.lock().unwrap().push(n);
                    if n == 1 { Err("wada".into()) } else { Ok(n.into()) }
                })
            })
            .collect();
        let last = wait(&c, &ids[2], |i| i.status == Status::Done);
        assert_eq!((last.done, last.total, last.result), (2, 2, Value::from(2)));
        assert_eq!(*log.lock().unwrap(), [0, 1, 2]);
        let failed = c.jobs.get(&ids[1]).unwrap();
        assert_eq!((failed.status, failed.error.as_deref()), (Status::Failed, Some("wada")), "błąd jednego zadania nie zatrzymuje kolejki");
        assert!(!cancelled() && check().is_ok(), "poza kolejką nic się nie dzieje");
    }

    #[test]
    fn running_and_waiting_jobs_can_be_cancelled() {
        let c = core("cancel");
        let a = submit(&c, "długie", |_| loop {
            check()?;
            std::thread::sleep(Duration::from_millis(5));
        });
        let b = submit(&c, "czekające", |_| Ok("nie powinno się wykonać".into()));
        wait(&c, &a, |i| i.status == Status::Running);
        assert_eq!(c.jobs.cancel(&b).unwrap().status, Status::Cancelled);
        c.jobs.cancel(&a).unwrap();
        wait(&c, &a, |i| i.status == Status::Cancelled);
        let after = submit(&c, "następne", |_| Ok(1.into()));
        wait(&c, &after, |i| i.status == Status::Done);
        let b = c.jobs.get(&b).unwrap();
        assert!(b.status == Status::Cancelled && b.result.is_null());
        assert!(c.jobs.cancel(&after).is_err() && c.jobs.cancel("nie ma").is_err());
    }

    #[test]
    fn a_panic_does_not_stop_the_queue_and_fixed_total_wins() {
        let c = core("panic");
        let a = submit(&c, "wywrotka", |_| panic!("test"));
        let b = submit(&c, "plan", |_| {
            fix_total(3);
            expect(10);
            advance();
            set_done(3);
            Ok(Value::Null)
        });
        assert_eq!(wait(&c, &b, |i| i.status == Status::Done).total, 3);
        assert_eq!(c.jobs.get(&a).unwrap().status, Status::Failed);
    }
}
