use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use canvas_core::scan::{self, Filters, Gone, Held, Text, WarmJob};

use crate::page::{Page, Ready};

const STEP: Duration = Duration::from_millis(1);
const IN_FLIGHT_BYTES: u64 = 64 << 20;
const IN_FLIGHT_SHOWN: usize = 512;
const LOOK_AHEAD: usize = 8192;
const LET_GO_BATCH: usize = 256;

enum Job {
    Read { page: u32, job: WarmJob },
    Pick { page: u32, held: Vec<Held>, keep: usize },
    Free { page: u32, gone: Vec<Gone> },
}

enum Done {
    Read { page: u32, index: usize, serial: u64, text: Text },
    Picked { page: u32, victims: Vec<Held> },
    Filters { page: u32, filters: Filters },
}

#[derive(Default)]
struct Queue {
    shown: VecDeque<Job>,
    later: VecDeque<Job>,
    closed: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    woken: AtomicBool,
}

struct Asked {
    bytes: u64,
    shown: bool,
}

#[derive(Default, Clone, Copy)]
pub struct Step {
    pub redraw: bool,
    pub busy: bool,
    pub more: bool,
}

pub struct TextWork {
    shared: Arc<Shared>,
    done: Receiver<Done>,
    inline: Option<Sender<Done>>,
    asked: HashMap<(u32, usize), Asked>,
    bytes: u64,
    shown: usize,
    picking: HashSet<u32>,
    letting_go: VecDeque<(u32, Vec<Held>)>,
}

impl Default for TextWork {
    fn default() -> Self {
        let shared = Arc::new(Shared { queue: Mutex::default(), ready: Condvar::new(), woken: AtomicBool::new(false) });
        let (tx, done) = mpsc::channel();
        let (worker, sender) = (shared.clone(), tx.clone());
        let spawned = std::thread::Builder::new().name("text reader".into()).spawn(move || work(&worker, &sender));
        let inline = spawned.map_err(|why| log::warn!("no thread to read text in the background ({why})")).err();
        TextWork {
            shared,
            done,
            inline: inline.map(|_| tx),
            asked: HashMap::new(),
            bytes: 0,
            shown: 0,
            picking: HashSet::new(),
            letting_go: VecDeque::new(),
        }
    }
}

impl Drop for TextWork {
    fn drop(&mut self) {
        self.shared.queue.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.shared.ready.notify_all();
    }
}

fn below_normal() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

fn work(shared: &Shared, tx: &Sender<Done>) {
    below_normal();
    loop {
        let job = {
            let mut queue = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if queue.closed {
                    return;
                }
                if let Some(job) = queue.shown.pop_front().or_else(|| queue.later.pop_front()) {
                    break job;
                }
                queue = shared.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        };
        if run(job, tx) && !shared.woken.swap(true, Ordering::AcqRel) {
            crate::ext::wake_ui();
        }
    }
}

fn run(job: Job, tx: &Sender<Done>) -> bool {
    match job {
        Job::Read { page, job } => {
            let text = job.read();
            tx.send(Done::Read { page, index: job.index, serial: job.serial, text }).is_ok()
        }
        Job::Pick { page, held, keep } => {
            let victims = scan::pick_victims(held, keep);
            tx.send(Done::Picked { page, victims }).is_ok()
        }
        Job::Free { page, gone } => {
            let mut answered = false;
            for filters in gone.into_iter().filter_map(Gone::finish) {
                answered |= tx.send(Done::Filters { page, filters }).is_ok();
            }
            answered
        }
    }
}

fn ready_of(pages: &mut [Page], id: u32) -> Option<&mut Ready> {
    pages.iter_mut().find(|p| p.id == id).and_then(Page::ready_mut)
}

impl TextWork {
    fn push(&self, job: Job, shown: bool) {
        if let Some(tx) = &self.inline {
            run(job, tx);
            return;
        }
        let mut queue = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        match shown {
            true => queue.shown.push_back(job),
            false => queue.later.push_back(job),
        }
        drop(queue);
        self.shared.ready.notify_one();
    }

    fn ask(&mut self, page: u32, job: WarmJob, shown: bool) {
        let bytes = job.bytes;
        self.asked.insert((page, job.index), Asked { bytes, shown });
        self.bytes += bytes;
        self.shown += shown as usize;
        self.push(Job::Read { page, job }, shown);
    }

    fn answered(&mut self, page: u32, index: usize) -> bool {
        let Some(asked) = self.asked.remove(&(page, index)) else { return false };
        self.bytes -= asked.bytes;
        self.shown -= asked.shown as usize;
        asked.shown
    }

    pub fn step(&mut self, pages: &mut [Page], budget: usize, trim: bool, idle: bool) -> Step {
        let started = Instant::now();
        self.shared.woken.store(false, Ordering::Release);
        let mut step = Step::default();
        while started.elapsed() < STEP {
            let Ok(done) = self.done.try_recv() else { break };
            match done {
                Done::Read { page, index, serial, text } => {
                    let shown = self.answered(page, index);
                    let put = ready_of(pages, page).is_some_and(|r| r.repo.put_text(index, serial, text));
                    step.redraw |= put && shown;
                }
                Done::Picked { page, victims } => {
                    self.picking.remove(&page);
                    let bytes: usize = victims.iter().map(|v| v.bytes).sum();
                    if bytes > 0 {
                        log::debug!("text over its budget: {} MB let go", bytes >> 20);
                        self.letting_go.push_back((page, victims));
                    }
                }
                Done::Filters { page, filters } => {
                    if let Some(r) = ready_of(pages, page) {
                        r.repo.set_filters(filters);
                    }
                }
            }
        }
        step.more = started.elapsed() >= STEP;

        for page in pages.iter_mut() {
            let id = page.id;
            let Some(r) = page.ready_mut() else { continue };
            for index in r.tokens.take_cold() {
                let index = index as usize;
                if self.shown >= IN_FLIGHT_SHOWN || self.asked.contains_key(&(id, index)) {
                    continue;
                }
                if let Some(job) = r.repo.warm_job(index) {
                    self.ask(id, job, true);
                }
            }
        }

        while let Some((page, victims)) = self.letting_go.front_mut() {
            if started.elapsed() >= STEP {
                step.more = true;
                break;
            }
            let page = *page;
            let batch: Vec<Held> = victims.drain(..victims.len().min(LET_GO_BATCH)).collect();
            if victims.is_empty() {
                self.letting_go.pop_front();
            }
            let Some(r) = ready_of(pages, page) else { continue };
            let gone = r.repo.give_up_text(&batch);
            if !gone.is_empty() {
                self.push(Job::Free { page, gone }, true);
            }
        }

        let share = budget / pages.len().max(1);
        if trim && scan::loaded_text_bytes() > budget {
            for page in pages.iter() {
                let Some(r) = page.ready().filter(|_| !self.picking.contains(&page.id)) else { continue };
                self.picking.insert(page.id);
                self.push(Job::Pick { page: page.id, held: r.repo.held_text(), keep: share }, false);
            }
        }

        for page in pages.iter_mut().filter(|page| idle && page.target.is_none()) {
            let (id, at, most) = (page.id, page.warm_at, page.warm_batch);
            let Some(r) = page.ready().filter(|r| at < r.repo.files.len() && r.repo.text_bytes / 3 * 4 < share as u64)
            else {
                continue;
            };
            step.busy = true;
            let room = most.saturating_sub(self.asked.len() - self.shown);
            if room == 0 || self.bytes >= IN_FLIGHT_BYTES {
                break;
            }
            let (next, jobs) = r.repo.warm_plan(at, LOOK_AHEAD, room);
            page.warm_at = next;
            for job in jobs {
                self.ask(id, job, false);
            }
            break;
        }
        step.busy |= !self.letting_go.is_empty();
        step
    }
}

pub struct Dropped {
    pub target: PathBuf,
    pub arrival: String,
    pub page: Option<u32>,
    pub is_file: bool,
    pub ignored: bool,
    pub otherwise: Option<String>,
}

pub struct DropChecks {
    tx: Sender<Dropped>,
    rx: Receiver<Dropped>,
}

impl Default for DropChecks {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        DropChecks { tx, rx }
    }
}

impl DropChecks {
    pub fn check(
        &self,
        target: PathBuf,
        arrival: &str,
        inside: Option<(u32, PathBuf, String)>,
        otherwise: Option<String>,
    ) {
        let tx = self.tx.clone();
        let arrival = arrival.to_string();
        let checking = move || {
            let is_file = target.is_file();
            let page = inside.as_ref().map(|(page, ..)| *page);
            let ignored =
                is_file && inside.is_some_and(|(_, root, rel)| crate::git::not_ignored(&root, vec![rel]).is_empty());
            let _ = tx.send(Dropped { target, arrival, page, is_file, ignored, otherwise });
            crate::ext::wake_ui();
        };
        if let Err(why) = std::thread::Builder::new().name("dropped file".into()).spawn(checking) {
            log::warn!("a dropped file was not checked: {why}");
        }
    }

    pub fn take(&self) -> Vec<Dropped> {
        self.rx.try_iter().collect()
    }
}

pub struct Stall {
    began: Option<Instant>,
    worst: Duration,
    since: Instant,
}

impl Default for Stall {
    fn default() -> Self {
        Stall { began: None, worst: Duration::ZERO, since: Instant::now() }
    }
}

impl Stall {
    pub fn begin(&mut self) {
        self.began.get_or_insert_with(Instant::now);
    }

    pub fn end(&mut self) {
        let Some(began) = self.began.take() else { return };
        self.worst = self.worst.max(began.elapsed());
        if self.since.elapsed() >= Duration::from_secs(10) {
            log::debug!("longest stall of the UI thread in the last 10 s: {:.1} ms", self.worst.as_secs_f64() * 1000.0);
            (self.worst, self.since) = (Duration::ZERO, Instant::now());
        }
    }
}

#[derive(Default)]
pub struct Offload {
    pub text: TextWork,
    pub drops: DropChecks,
    pub stall: Stall,
}
