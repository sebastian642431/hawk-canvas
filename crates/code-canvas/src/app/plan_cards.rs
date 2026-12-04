use super::*;
use crate::agents::Doing;
use crate::consoles::MAIN;
use crate::plan::{self as model, Event, Link, Plan, Status, Task};
use crate::ui::{PlanCard, PlanEdit, PlanOp};
use canvas_render::{push_edge, CurveVertex, Stroke};

const AT_ONCE: usize = 4;
const BOARD_GAP: f32 = 240.0;
const ARROW: f32 = 14.0;
const FILE_MOST: u64 = 1 << 20;

struct Run {
    console: u64,
    agent: Option<String>,
    asked: bool,
}

struct Board {
    root: PathBuf,
    plan: Plan,
    shown: bool,
    running: bool,
    runs: HashMap<String, Run>,
    broken: Option<String>,
    origin: [f32; 2],
}

#[derive(Default)]
pub(super) struct Plans {
    boards: Vec<Board>,
    looked: HashSet<String>,
    stand_in: Option<PathBuf>,
}

fn key(path: &Path) -> String {
    crate::ext::path_key(&path.to_string_lossy())
}

fn plan_file(root: &Path) -> PathBuf {
    root.join(model::FILE)
}

fn read_plan(root: &Path) -> Option<Result<Plan, String>> {
    let file = plan_file(root);
    let size = std::fs::metadata(&file).ok()?.len();
    if size > FILE_MOST {
        return Some(Err(format!("{} is too big to be a plan", model::FILE)));
    }
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{} cannot be read: {e}", model::FILE));
    Some(text.and_then(|text| Plan::parse(&text)))
}

fn origin_for(plan: &Plan, extent: Option<Rect>) -> [f32; 2] {
    let [w, _] = plan.size();
    match extent {
        Some(e) => [e.x - w - BOARD_GAP, e.y],
        None => [-w - BOARD_GAP, 0.0],
    }
}

fn status_rgba(status: Status) -> u32 {
    let t = canvas_render::theme::get();
    match status {
        Status::Waiting | Status::Done => t.border_strong,
        Status::Working => t.accent,
        Status::NeedsYou => t.ui_warn,
    }
}

impl Plans {
    fn board(&self, root: &Path) -> Option<usize> {
        let wanted = key(root);
        self.boards.iter().position(|b| key(&b.root) == wanted)
    }

    pub(super) fn curves(&self, root: &Path, scale: f32) -> Vec<CurveVertex> {
        let mut out = Vec::new();
        let Some(b) = self.board(root).map(|at| &self.boards[at]).filter(|b| b.shown) else { return out };
        let at = b.plan.layout();
        let [ox, oy] = b.origin;
        for edge in b.plan.edges() {
            let (from, to) = (at[edge.from], at[edge.to]);
            let a = [ox + from[0] + model::CARD_W, oy + from[1] + model::CARD_H * 0.5];
            let z = [ox + to[0], oy + to[1] + model::CARD_H * 0.5];
            let stroke = match edge.link {
                Link::Parent => Stroke { dashed: false, arrow: 0.0 },
                Link::Blocks => Stroke { dashed: true, arrow: ARROW },
            };
            let status = b.plan.tasks[edge.to].status;
            let solid = status == Status::NeedsYou;
            let stroke = Stroke { dashed: stroke.dashed && !solid, ..stroke };
            push_edge(&mut out, a, z, status_rgba(status), 1.6 * scale, stroke);
        }
        out
    }
}

impl App {
    fn plan_dirty(&mut self, root: &Path) {
        let wanted = key(root);
        for page in self.pages.iter_mut().filter(|page| key(&page.root) == wanted) {
            page.curves_dirty = true;
        }
        self.request_redraw();
    }

    fn plan_save(&mut self, at: usize) {
        let b = &self.plans.boards[at];
        let file = plan_file(&b.root);
        let text = b.plan.to_json();
        let written = match file.parent() {
            Some(dir) => std::fs::create_dir_all(dir).and_then(|_| self.watcher.write(&file, text)),
            None => Ok(()),
        };
        if let Err(why) = written {
            log::warn!("plan: {} could not be written: {why}", file.display());
            self.ext.notice(ext::Level::Warn, "Plan", format!("The plan could not be saved: {why}"));
        }
    }

    fn plan_page_of(&self, root: &Path) -> Option<&Page> {
        let wanted = key(root);
        self.pages.iter().find(|page| key(&page.root) == wanted)
    }

    fn plan_add_board(&mut self, root: PathBuf, plan: Plan, broken: Option<String>) -> usize {
        let extent = self.plan_page_of(&root).and_then(|page| page.extent);
        let origin = origin_for(&plan, extent);
        let mut plan = plan;
        plan.settle(|_| false);
        log::info!("plan: loaded {} tasks from {}", plan.tasks.len(), model::FILE);
        self.plans.boards.push(Board {
            root: root.clone(),
            plan,
            shown: true,
            running: false,
            runs: HashMap::new(),
            broken,
            origin,
        });
        self.plan_dirty(&root);
        self.plans.boards.len() - 1
    }

    fn plan_reload(&mut self, root: &Path) {
        let Some(read) = read_plan(root) else { return };
        let Some(at) = self.plans.board(root) else {
            match read {
                Ok(plan) => self.plan_add_board(root.to_path_buf(), plan, None),
                Err(why) => self.plan_add_board(root.to_path_buf(), Plan::default(), Some(why)),
            };
            return;
        };
        let b = &mut self.plans.boards[at];
        match read {
            Ok(plan) => {
                b.plan = plan;
                b.broken = None;
                b.runs.retain(|id, _| b.plan.task(id).is_some_and(|t| t.status == Status::Working));
                let runs = &b.runs;
                b.plan.settle(|id| runs.contains_key(id));
                log::info!("plan: loaded {} tasks from {}", b.plan.tasks.len(), model::FILE);
            }
            Err(why) => {
                log::warn!("plan: {why}");
                b.broken = Some(why);
            }
        }
        self.plan_dirty(root);
    }

    pub(super) fn plan_files_changed(&mut self, files: &[PathBuf]) {
        let ending = format!("/{}", model::FILE);
        let changed: Vec<PathBuf> = files.iter().filter(|file| key(file).ends_with(&ending)).cloned().collect();
        for file in changed {
            let wanted = key(&file);
            let root = self.pages.iter().map(|page| page.root.clone()).find(|root| key(&plan_file(root)) == wanted);
            if let Some(root) = root {
                self.plan_reload(&root);
            }
        }
    }

    fn plan_trusted(&self, root: &Path) -> Result<(), String> {
        let Some(page) = self.plan_page_of(root) else { return Err("its folder is not open".to_string()) };
        if page.shared.is_some() {
            return Err("assistants never start in a shared folder".to_string());
        }
        match self.trust.decided(root, false) == Some(true) {
            true => Ok(()),
            false => Err("assistants start only in a folder you trust".to_string()),
        }
    }

    fn plan_start(&mut self, at: usize, id: &str) -> Result<(), String> {
        let root = self.plans.boards[at].root.clone();
        self.plan_trusted(&root)?;
        let task: Task = self.plans.boards[at].plan.task(id).cloned().ok_or("there is no such task")?;
        let shell = std::env::var_os("ComSpec").map_or_else(|| PathBuf::from("cmd.exe"), PathBuf::from);
        let stand_in = self.plans.stand_in.clone();
        let launch =
            model::launch(&task.assistant, task.asked(), crate::commit_ai::find_program, stand_in.as_deref(), &shell)?;
        if !self.ui.console.looked {
            self.ui.console.look();
        }
        let profile = self.ui.console.default_profile(&self.ui.prefs.console_profile).map(|p| p.id.clone());
        let console = self.ui.console.open(MAIN, profile.unwrap_or_else(|| "bash".into()), root.clone());
        self.ui.console.rename(console, Some(task.title.clone()));
        let (rows, cols) = self.ui.console.size.unwrap_or((24, 100));
        let launch = crate::term::Launch {
            program: launch.program,
            args: launch.args.into_iter().map(Into::into).collect(),
            env: Vec::new(),
        };
        let opened = crate::term::Terminal::open(&launch, &root, rows, cols);
        let Some(tab) = self.ui.console.tab_mut(console) else { return Err("its console went away".to_string()) };
        tab.focus = false;
        match opened {
            Ok(term) => tab.term = Some(term),
            Err(why) => {
                tab.failed = Some(why.clone());
                return Err(why);
            }
        }
        let b = &mut self.plans.boards[at];
        b.plan.change(id, Event::Started);
        b.runs.insert(id.to_string(), Run { console, agent: None, asked: false });
        log::info!("plan: {id} is working ({})", task.assistant);
        Ok(())
    }

    fn plan_start_or_tell(&mut self, at: usize, id: &str) -> bool {
        match self.plan_start(at, id) {
            Ok(()) => true,
            Err(why) => {
                let b = &mut self.plans.boards[at];
                b.running = false;
                b.plan.change(id, Event::Started);
                b.plan.change(id, Event::Stopped);
                let title = b.plan.task(id).map(|t| t.title.clone()).unwrap_or_default();
                log::warn!("plan: {id} did not start: {why}");
                self.ext.notice(ext::Level::Warn, "Plan", format!("{title} did not start: {why}"));
                false
            }
        }
    }

    fn plan_look_for_files(&mut self) {
        let roots: Vec<PathBuf> = self
            .pages
            .iter()
            .filter(|page| page.shared.is_none() && !self.plans.looked.contains(&key(&page.root)))
            .map(|page| page.root.clone())
            .collect();
        for root in roots {
            self.plans.looked.insert(key(&root));
            if self.plans.board(&root).is_none() && plan_file(&root).is_file() {
                self.plan_reload(&root);
            }
        }
    }

    fn plan_follow(&mut self, at: usize) -> bool {
        let mut changed = false;
        let ids: Vec<String> = self.plans.boards[at].runs.keys().cloned().collect();
        let root = key(&self.plans.boards[at].root);
        for id in ids {
            let Some(run) = self.plans.boards[at].runs.get(&id) else { continue };
            let ended = self.ui.console.tab(run.console).is_none_or(|tab| tab.ended());
            if ended {
                let b = &mut self.plans.boards[at];
                b.runs.remove(&id);
                if b.plan.change(&id, Event::Stopped) {
                    log::info!("plan: {id} needs you (the assistant stopped)");
                }
                changed = true;
                continue;
            }
            let linked: Vec<&String> =
                self.plans.boards.iter().flat_map(|b| b.runs.values().filter_map(|r| r.agent.as_ref())).collect();
            let asked = self.plans.boards[at].plan.task(&id).map(|t| t.asked().to_string()).unwrap_or_default();
            let agent = match &run.agent {
                Some(agent) => self.agents.list.iter().find(|a| &a.key == agent),
                None => self.agents.list.iter().find(|a| {
                    !linked.contains(&&a.key)
                        && a.cwd.as_ref().is_none_or(|cwd| key(cwd) == root)
                        && model::same_request(&asked, &a.task)
                }),
            };
            let Some(agent) = agent else { continue };
            let (agent_key, waiting, busy) =
                (agent.key.clone(), matches!(agent.doing, Doing::Waiting | Doing::Leaving), agent.busy());
            let b = &mut self.plans.boards[at];
            let Some(run) = b.runs.get_mut(&id) else { continue };
            run.agent = Some(agent_key);
            if waiting && !run.asked {
                run.asked = true;
                if b.plan.change(&id, Event::Asked) {
                    log::info!("plan: {id} needs you (the assistant is waiting)");
                    changed = true;
                }
            } else if busy && run.asked {
                run.asked = false;
                if b.plan.change(&id, Event::Resumed) {
                    log::info!("plan: {id} is working again");
                    changed = true;
                }
            }
        }
        changed
    }

    fn plan_start_ready(&mut self, at: usize) -> bool {
        let b = &self.plans.boards[at];
        if !b.running {
            return false;
        }
        let working = b.plan.tasks.iter().filter(|t| t.status == Status::Working).count();
        let ready: Vec<String> = b.plan.ready().into_iter().map(|i| b.plan.tasks[i].id.clone()).collect();
        let mut changed = false;
        for id in ready.into_iter().take(AT_ONCE.saturating_sub(working)) {
            changed = true;
            if !self.plan_start_or_tell(at, &id) {
                break;
            }
        }
        changed
    }

    pub(super) fn poll_plan(&mut self) {
        self.plan_look_for_files();
        for at in 0..self.plans.boards.len() {
            let mut changed = self.plan_follow(at);
            changed |= self.plan_start_ready(at);
            let extent = self.plan_page_of(&self.plans.boards[at].root).and_then(|page| page.extent);
            let origin = origin_for(&self.plans.boards[at].plan, extent);
            let moved = origin != self.plans.boards[at].origin;
            self.plans.boards[at].origin = origin;
            if changed {
                self.plan_save(at);
            }
            if changed || moved {
                let root = self.plans.boards[at].root.clone();
                self.plan_dirty(&root);
            }
        }
    }

    pub(super) fn plan_view(&mut self) {
        let (s, vp) = (self.scale(), self.viewport());
        let view = &mut self.ui.plan;
        view.cards.clear();
        let page = self.pages.get(self.active);
        let board = page.and_then(|page| self.plans.board(&page.root)).map(|at| &self.plans.boards[at]);
        view.present = board.is_some();
        let (Some(page), Some(b)) = (page, board.filter(|b| b.shown)) else {
            view.shown = false;
            view.at = None;
            return;
        };
        let camera = page.camera.view(vp);
        let point = |x: f32, y: f32| {
            let p = camera.to_screen([x, y]);
            egui::pos2(p[0] / s, p[1] / s)
        };
        let [ox, oy] = b.origin;
        let base = point(ox, oy);
        view.shown = true;
        view.running = b.running;
        view.at = Some(base);
        view.zoom = point(ox + 1.0, oy).x - base.x;
        view.note = b.broken.clone();
        let done = b.plan.tasks.iter().filter(|t| t.status == Status::Done).count();
        view.done = (done, b.plan.tasks.len());
        for (i, (task, at)) in b.plan.tasks.iter().zip(b.plan.layout()).enumerate() {
            let (x, y) = (ox + at[0], oy + at[1]);
            let rect = egui::Rect::from_min_max(point(x, y), point(x + model::CARD_W, y + model::CARD_H));
            view.cards.push(PlanCard {
                id: task.id.clone(),
                rect,
                title: task.title.clone(),
                prompt: task.prompt.clone(),
                goal: b.plan.has_children(&task.id),
                status: task.status,
                waiting: b.plan.prerequisites(i),
                unblocks: b.plan.unblocks(&task.id),
                assistant: task.assistant.clone(),
                parent: task.parent.clone(),
                depends_on: task.depends_on.clone(),
                can_start: task.status != Status::Working && task.status != Status::Done,
                has_console: b.runs.get(&task.id).is_some_and(|run| self.ui.console.tab(run.console).is_some()),
            });
        }
    }

    fn plan_board_here(&mut self) -> Option<usize> {
        let root = self.pages.get(self.active)?.root.clone();
        if let Some(at) = self.plans.board(&root) {
            return Some(at);
        }
        let at = match read_plan(&root) {
            Some(Ok(plan)) => self.plan_add_board(root.clone(), plan, None),
            Some(Err(why)) => self.plan_add_board(root.clone(), Plan::default(), Some(why)),
            None => self.plan_add_board(root.clone(), Plan::default(), None),
        };
        self.plans.looked.insert(key(&root));
        Some(at)
    }

    fn plan_frame(&mut self, at: usize) {
        let (s, vp, area) = (self.scale(), self.viewport(), self.clear());
        let b = &self.plans.boards[at];
        let [w, h] = b.plan.size();
        let [ox, oy] = b.origin;
        let rect = Rect::new(ox - 40.0, oy - 120.0, w.max(1200.0) + 80.0, h + 160.0);
        if let Some(page) = self.pages.get_mut(self.active) {
            page.target = Some(Camera::fit(rect, area, vp, 24.0 * s));
        }
        self.request_redraw();
    }

    fn plan_save_edit(&mut self, at: usize, edit: PlanEdit) {
        let b = &mut self.plans.boards[at];
        let id = edit.id.clone().unwrap_or_else(|| b.plan.fresh_id());
        let known = |d: &String| *d != id && b.plan.index(d).is_some();
        let depends_on: Vec<String> = edit.depends_on.iter().filter(|d| known(d)).cloned().collect();
        let parent = edit.parent.clone().filter(|p| known(p));
        let task = Task {
            id: id.clone(),
            title: edit.title.trim().to_string(),
            prompt: edit.prompt.trim().to_string(),
            assistant: edit.assistant.clone(),
            parent,
            depends_on,
            status: b.plan.task(&id).map_or(Status::Waiting, |t| t.status),
        };
        let room = b.plan.tasks.len() < model::MOST;
        match b.plan.task_mut(&id) {
            Some(old) => *old = task,
            None if room => b.plan.tasks.push(task),
            None => {
                self.ext.notice(ext::Level::Warn, "Plan", format!("A plan holds at most {} tasks", model::MOST));
                return;
            }
        }
        b.plan.tidy();
        log::info!("plan: {id} was saved");
    }

    pub(super) fn plan_op(&mut self, op: PlanOp) {
        let Some(at) = self.plan_board_here() else { return };
        let mut changed = false;
        match op {
            PlanOp::Show => {
                self.plans.boards[at].shown = true;
                self.plan_frame(at);
            }
            PlanOp::Hide => self.plans.boards[at].shown = false,
            PlanOp::Run(on) => {
                let root = self.plans.boards[at].root.clone();
                match (on, self.plan_trusted(&root)) {
                    (true, Err(why)) => {
                        log::warn!("plan: it does not run: {why}");
                        self.ext.notice(ext::Level::Warn, "Plan", format!("The plan does not run: {why}"));
                    }
                    _ => {
                        self.plans.boards[at].running = on;
                        log::info!("plan: {}", if on { "running" } else { "paused" });
                    }
                }
            }
            PlanOp::Start(id) => {
                self.plan_start_or_tell(at, &id);
                changed = true;
                if let Some(run) = self.plans.boards[at].runs.get(&id) {
                    let console = run.console;
                    self.ui.console.bring(console);
                    self.ui.show(Panel::Console);
                }
            }
            PlanOp::Done(id) => {
                let b = &mut self.plans.boards[at];
                b.runs.remove(&id);
                if b.plan.change(&id, Event::Finished) {
                    log::info!("plan: {id} is done");
                    changed = true;
                }
            }
            PlanOp::Reset(id) => {
                let b = &mut self.plans.boards[at];
                b.runs.remove(&id);
                changed = b.plan.change(&id, Event::Reset);
            }
            PlanOp::Console(id) => {
                if let Some(console) = self.plans.boards[at].runs.get(&id).map(|run| run.console) {
                    self.ui.console.bring(console);
                    self.ui.show(Panel::Console);
                }
            }
            PlanOp::Save(edit) => {
                self.plan_save_edit(at, edit);
                changed = true;
            }
            PlanOp::Delete(id) => {
                let b = &mut self.plans.boards[at];
                b.runs.remove(&id);
                changed = b.plan.remove(&id).is_some();
            }
        }
        if changed {
            self.plan_save(at);
        }
        let root = self.plans.boards[at].root.clone();
        self.plan_dirty(&root);
    }

    pub(super) fn script_plan(&mut self, said: &str) {
        let (verb, rest) = said.trim().split_once(' ').unwrap_or((said.trim(), ""));
        let rest = rest.trim().to_string();
        let op = match verb {
            "show" => PlanOp::Show,
            "hide" => PlanOp::Hide,
            "run" => PlanOp::Run(true),
            "pause" => PlanOp::Run(false),
            "start" => PlanOp::Start(rest),
            "done" => PlanOp::Done(rest),
            "reset" => PlanOp::Reset(rest),
            "add" => PlanOp::Save(PlanEdit { title: rest, assistant: "claude".to_string(), ..PlanEdit::default() }),
            "assistant" => {
                let root = self.pages.get(self.active).map(|page| page.root.clone());
                let given = PathBuf::from(&rest);
                let program = match (given.is_absolute(), root) {
                    (false, Some(root)) => root.join(given),
                    _ => given,
                };
                log::info!("plan: assistants are played by {}", program.display());
                self.plans.stand_in = Some(program);
                return;
            }
            _ => {
                log::warn!("script: plan needs show, hide, run, pause, start, done, reset, add or assistant");
                return;
            }
        };
        self.plan_op(op);
    }
}
