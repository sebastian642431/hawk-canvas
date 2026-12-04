use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILE: &str = ".hawk/plan.json";
pub const MOST: usize = 200;
pub const CARD_W: f32 = 280.0;
pub const CARD_H: f32 = 104.0;
pub const GAP_X: f32 = 120.0;
pub const GAP_Y: f32 = 36.0;
pub const ASSISTANTS: [&str; 2] = ["claude", "codex"];
const PROMPT_MOST: usize = 4000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Waiting,
    Working,
    NeedsYou,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Started,
    Asked,
    Resumed,
    Stopped,
    Finished,
    Reset,
}

impl Status {
    pub fn said(self) -> &'static str {
        match self {
            Status::Waiting => "Waiting",
            Status::Working => "Working",
            Status::NeedsYou => "Needs you",
            Status::Done => "Done",
        }
    }

    pub fn after(self, event: Event) -> Status {
        match (self, event) {
            (_, Event::Reset) => Status::Waiting,
            (_, Event::Finished) => Status::Done,
            (Status::Waiting | Status::NeedsYou, Event::Started) => Status::Working,
            (Status::Working, Event::Asked | Event::Stopped) => Status::NeedsYou,
            (Status::NeedsYou, Event::Resumed) => Status::Working,
            (now, _) => now,
        }
    }
}

fn claude() -> String {
    "claude".to_string()
}

fn is_claude(name: &str) -> bool {
    name == "claude"
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    #[serde(skip_serializing_if = "is_claude")]
    pub assistant: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    pub status: Status,
}

impl Default for Task {
    fn default() -> Task {
        Task {
            id: String::new(),
            title: String::new(),
            prompt: String::new(),
            assistant: claude(),
            parent: None,
            depends_on: Vec::new(),
            status: Status::Waiting,
        }
    }
}

impl Task {
    pub fn asked(&self) -> &str {
        match self.prompt.trim().is_empty() {
            true => self.title.trim(),
            false => self.prompt.trim(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Parent,
    Blocks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub link: Link,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    pub tasks: Vec<Task>,
}

impl Plan {
    pub fn parse(text: &str) -> Result<Plan, String> {
        let mut plan: Plan = serde_json::from_str(text).map_err(|e| format!("{FILE} cannot be read: {e}"))?;
        plan.tidy();
        Ok(plan)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{\"tasks\":[]}".to_string()) + "\n"
    }

    pub fn tidy(&mut self) {
        self.tasks.truncate(MOST);
        let mut seen = HashSet::new();
        for at in 0..self.tasks.len() {
            let id = self.tasks[at].id.trim().to_string();
            let id = match id.is_empty() || seen.contains(&id) {
                true => {
                    let mut n = at + 1;
                    while seen.contains(&format!("t{n}")) || self.tasks.iter().any(|t| t.id == format!("t{n}")) {
                        n += 1;
                    }
                    format!("t{n}")
                }
                false => id,
            };
            seen.insert(id.clone());
            let task = &mut self.tasks[at];
            task.id = id;
            task.assistant = task.assistant.trim().to_ascii_lowercase();
            if !ASSISTANTS.contains(&task.assistant.as_str()) {
                task.assistant = claude();
            }
            if task.title.trim().is_empty() {
                task.title = task.prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or("A task").trim().to_string();
            }
        }
        for task in &mut self.tasks {
            let own = task.id.clone();
            let mut kept = HashSet::new();
            task.depends_on.retain(|d| *d != own && kept.insert(d.clone()));
            if task.parent.as_deref().is_some_and(|p| p == own || p.trim().is_empty()) {
                task.parent = None;
            }
        }
    }

    pub fn index(&self, id: &str) -> Option<usize> {
        self.tasks.iter().position(|t| t.id == id)
    }

    pub fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }

    pub fn task_mut(&mut self, id: &str) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|t| t.id == id)
    }

    pub fn prerequisites(&self, at: usize) -> (usize, usize) {
        let Some(task) = self.tasks.get(at) else { return (0, 0) };
        let done = task.depends_on.iter().filter(|d| self.task(d).is_some_and(|t| t.status == Status::Done)).count();
        (done, task.depends_on.len())
    }

    pub fn is_ready(&self, at: usize) -> bool {
        let (done, of) = self.prerequisites(at);
        self.tasks.get(at).is_some_and(|t| t.status == Status::Waiting) && done == of
    }

    pub fn ready(&self) -> Vec<usize> {
        (0..self.tasks.len()).filter(|at| self.is_ready(*at)).collect()
    }

    pub fn unblocks(&self, id: &str) -> usize {
        self.tasks.iter().filter(|t| t.status != Status::Done && t.depends_on.iter().any(|d| d == id)).count()
    }

    pub fn fresh_id(&self) -> String {
        let mut n = self.tasks.len() + 1;
        while self.index(&format!("t{n}")).is_some() {
            n += 1;
        }
        format!("t{n}")
    }

    pub fn has_children(&self, id: &str) -> bool {
        self.tasks.iter().any(|t| t.parent.as_deref() == Some(id))
    }

    pub fn remove(&mut self, id: &str) -> Option<Task> {
        let at = self.index(id)?;
        let gone = self.tasks.remove(at);
        for task in &mut self.tasks {
            task.depends_on.retain(|d| d != id);
            if task.parent.as_deref() == Some(id) {
                task.parent = gone.parent.clone();
            }
        }
        Some(gone)
    }

    pub fn change(&mut self, id: &str, event: Event) -> bool {
        let Some(task) = self.task_mut(id) else { return false };
        let next = task.status.after(event);
        let changed = next != task.status;
        task.status = next;
        changed
    }

    pub fn settle(&mut self, running: impl Fn(&str) -> bool) -> Vec<String> {
        let mut stopped = Vec::new();
        for task in &mut self.tasks {
            if task.status == Status::Working && !running(&task.id) {
                task.status = task.status.after(Event::Stopped);
                stopped.push(task.id.clone());
            }
        }
        stopped
    }

    pub fn depths(&self) -> Vec<usize> {
        let ids: HashMap<&str, usize> = self.tasks.iter().enumerate().map(|(at, t)| (t.id.as_str(), at)).collect();
        let mut depth = vec![0usize; self.tasks.len()];
        for _ in 0..self.tasks.len() {
            let mut moved = false;
            for (at, task) in self.tasks.iter().enumerate() {
                let before = task.depends_on.iter().map(String::as_str).chain(task.parent.as_deref());
                let want = before.filter_map(|id| ids.get(id)).map(|b| depth[*b] + 1).max().unwrap_or(0);
                if want > depth[at] && want < self.tasks.len() {
                    depth[at] = want;
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }
        depth
    }

    pub fn layout(&self) -> Vec<[f32; 2]> {
        let depth = self.depths();
        let mut rows: HashMap<usize, usize> = HashMap::new();
        depth
            .iter()
            .map(|d| {
                let row = rows.entry(*d).or_insert(0);
                let at = [*d as f32 * (CARD_W + GAP_X), *row as f32 * (CARD_H + GAP_Y)];
                *row += 1;
                at
            })
            .collect()
    }

    pub fn size(&self) -> [f32; 2] {
        let at = self.layout();
        let w = at.iter().map(|p| p[0] + CARD_W).fold(CARD_W, f32::max);
        let h = at.iter().map(|p| p[1] + CARD_H).fold(CARD_H, f32::max);
        [w, h]
    }

    pub fn edges(&self) -> Vec<Edge> {
        let mut edges = Vec::new();
        for (to, task) in self.tasks.iter().enumerate() {
            if let Some(from) = task.parent.as_deref().filter(|p| !task.depends_on.iter().any(|d| d == p)) {
                if let Some(from) = self.index(from) {
                    edges.push(Edge { from, to, link: Link::Parent });
                }
            }
            for from in task.depends_on.iter().filter_map(|d| self.index(d)) {
                edges.push(Edge { from, to, link: Link::Blocks });
            }
        }
        edges
    }
}

fn plain(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

pub fn same_request(prompt: &str, heard: &str) -> bool {
    let heard = plain(heard.trim().trim_end_matches('…'));
    heard.chars().count() >= 4 && plain(prompt).contains(&heard)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
}

fn is_batch(program: &Path) -> bool {
    let ext = program.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
    matches!(ext.as_deref(), Some("cmd" | "bat"))
}

pub fn safe_for_cmd(prompt: &str) -> String {
    let cleaned: String =
        prompt.chars().map(|c| if "\"%!^&|<>\r\n\t".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let one = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().take(PROMPT_MOST).collect()
}

pub fn launch(
    assistant: &str,
    prompt: &str,
    find: impl Fn(&str) -> Option<PathBuf>,
    stand_in: Option<&Path>,
    shell: &Path,
) -> Result<Launch, String> {
    if !ASSISTANTS.contains(&assistant) {
        return Err(format!("{assistant} is not an assistant this can start (claude or codex)"));
    }
    let program = match stand_in {
        Some(program) => program.to_path_buf(),
        None => find(assistant).ok_or_else(|| format!("{assistant} was not found on this computer"))?,
    };
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err("the task says nothing to ask".to_string());
    }
    match is_batch(&program) {
        true => Ok(Launch {
            program: shell.to_path_buf(),
            args: vec![
                "/d".to_string(),
                "/c".to_string(),
                "call".to_string(),
                program.to_string_lossy().replace('/', "\\"),
                safe_for_cmd(prompt),
            ],
        }),
        false => Ok(Launch { program, args: vec![prompt.chars().take(PROMPT_MOST * 4).collect()] }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, deps: &[&str]) -> Task {
        Task {
            id: id.to_string(),
            title: format!("Task {id}"),
            depends_on: deps.iter().map(|d| d.to_string()).collect(),
            ..Task::default()
        }
    }

    fn plan(tasks: Vec<Task>) -> Plan {
        let mut plan = Plan { tasks };
        plan.tidy();
        plan
    }

    #[test]
    fn status_moves_only_the_ways_it_may() {
        use Event::*;
        use Status::*;
        assert_eq!(Waiting.after(Started), Working);
        assert_eq!(Working.after(Asked), NeedsYou);
        assert_eq!(Working.after(Stopped), NeedsYou);
        assert_eq!(NeedsYou.after(Resumed), Working);
        assert_eq!(NeedsYou.after(Started), Working);
        assert_eq!(Working.after(Finished), Done);
        assert_eq!(Waiting.after(Finished), Done);
        assert_eq!(Done.after(Reset), Waiting);
        assert_eq!(Done.after(Started), Done);
        assert_eq!(Waiting.after(Asked), Waiting);
        assert_eq!(Waiting.after(Resumed), Waiting);
        assert_eq!(Done.after(Stopped), Done);
        assert_eq!(Working.after(Started), Working);
    }

    #[test]
    fn a_task_is_ready_when_all_it_waits_for_is_done() {
        let mut p = plan(vec![task("a", &[]), task("b", &["a"]), task("c", &["a", "b"]), task("d", &["ghost"])]);
        assert_eq!(p.ready(), vec![0]);
        assert_eq!(p.prerequisites(2), (0, 2));
        assert_eq!(p.prerequisites(3), (0, 1));
        assert_eq!(p.unblocks("a"), 2);
        p.change("a", Event::Started);
        assert!(p.ready().is_empty());
        p.change("a", Event::Finished);
        assert_eq!(p.ready(), vec![1]);
        assert_eq!(p.prerequisites(2), (1, 2));
        assert_eq!(p.unblocks("a"), 2);
        p.change("b", Event::Finished);
        assert_eq!(p.ready(), vec![2]);
        assert_eq!(p.unblocks("a"), 1);
        assert!(!p.is_ready(3));
    }

    #[test]
    fn json_goes_round_and_comes_back_the_same() {
        let mut p = plan(vec![task("a", &[]), task("b", &["a"])]);
        p.tasks[1].assistant = "codex".to_string();
        p.tasks[1].parent = Some("a".to_string());
        p.tasks[1].prompt = "Write the tests\nfor the parser".to_string();
        p.tasks[0].status = Status::NeedsYou;
        let text = p.to_json();
        assert!(text.contains("\"needs_you\""));
        assert!(text.contains("\"depends_on\""));
        assert!(!text.contains("\"assistant\": \"claude\""));
        assert_eq!(Plan::parse(&text).unwrap(), p);
    }

    #[test]
    fn a_hand_written_file_is_made_whole() {
        let text = r#"{"tasks":[{"title":"First"},{"id":"x","prompt":"Do it\nwell","depends_on":["x","t1","t1"]},
            {"id":"x","title":"Twin","assistant":"Codex","parent":"x"},{"id":"y","title":"Odd","assistant":"gpt"}]}"#;
        let p = Plan::parse(text).unwrap();
        let ids: Vec<_> = p.tasks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["t1", "x", "t3", "y"]);
        assert_eq!(p.tasks[1].title, "Do it");
        assert_eq!(p.tasks[1].depends_on, ["t1"]);
        assert_eq!(p.tasks[2].assistant, "codex");
        assert_eq!(p.tasks[2].parent.as_deref(), Some("x"));
        assert_eq!(p.tasks[3].assistant, "claude");
        assert!(p.tasks.iter().all(|t| t.status == Status::Waiting));
        assert!(Plan::parse("{\"tasks\": 3}").is_err());
        assert_eq!(Plan::parse("{}").unwrap().tasks.len(), 0);
    }

    #[test]
    fn too_many_tasks_are_cut() {
        let p = plan((0..MOST + 20).map(|n| task(&format!("n{n}"), &[])).collect());
        assert_eq!(p.tasks.len(), MOST);
    }

    #[test]
    fn layout_goes_left_to_right_and_survives_a_cycle() {
        let p = plan(vec![task("a", &[]), task("b", &["a"]), task("c", &["a"]), task("d", &["b", "c"])]);
        assert_eq!(p.depths(), vec![0, 1, 1, 2]);
        let at = p.layout();
        assert!(at[1][0] > at[0][0] && at[3][0] > at[1][0]);
        assert_eq!(at[1][0], at[2][0]);
        assert!(at[2][1] > at[1][1]);
        let looped = plan(vec![task("a", &["b"]), task("b", &["a"])]);
        assert!(looped.depths().iter().all(|d| *d < 2));
        let size = p.size();
        assert_eq!(size, [3.0 * CARD_W + 2.0 * GAP_X, 2.0 * CARD_H + GAP_Y]);
    }

    #[test]
    fn edges_tell_parents_from_blockers() {
        let mut p = plan(vec![task("a", &[]), task("b", &["a"]), task("c", &[])]);
        p.tasks[2].parent = Some("a".to_string());
        p.tasks[1].parent = Some("a".to_string());
        let edges = p.edges();
        assert_eq!(
            edges,
            vec![Edge { from: 0, to: 1, link: Link::Blocks }, Edge { from: 0, to: 2, link: Link::Parent }]
        );
    }

    #[test]
    fn removing_a_task_unties_it() {
        let mut p = plan(vec![task("a", &[]), task("b", &["a"]), task("c", &["b"])]);
        p.tasks[2].parent = Some("b".to_string());
        p.tasks[1].parent = Some("a".to_string());
        p.remove("b").unwrap();
        assert!(p.tasks[1].depends_on.is_empty());
        assert_eq!(p.tasks[1].parent.as_deref(), Some("a"));
        assert_eq!(p.fresh_id(), "t3");
        assert!(p.remove("b").is_none());
    }

    #[test]
    fn work_with_nothing_running_needs_you() {
        let mut p = plan(vec![task("a", &[]), task("b", &[])]);
        p.change("a", Event::Started);
        p.change("b", Event::Started);
        assert_eq!(p.settle(|id| id == "b"), vec!["a".to_string()]);
        assert_eq!(p.tasks[0].status, Status::NeedsYou);
        assert_eq!(p.tasks[1].status, Status::Working);
    }

    #[test]
    fn a_followed_assistant_is_matched_to_what_it_was_asked() {
        let prompt = "Add tests for the parser,\nthen run them";
        assert!(same_request(prompt, "Add tests for the parser, then run them"));
        assert!(same_request(prompt, "Add tests for the…"));
        assert!(same_request(&safe_for_cmd("Fix \"the\" 100% bug"), "Fix the 100 bug"));
        assert!(!same_request(prompt, "Write the docs"));
        assert!(!same_request(prompt, "…"));
        assert!(!same_request(prompt, "Add"));
    }

    #[test]
    fn launch_picks_the_program_and_guards_a_batch_file() {
        let shell = Path::new("C:/Windows/System32/cmd.exe");
        let found = |name: &str| Some(PathBuf::from(format!("C:/bin/{name}.exe")));
        let plain = launch("codex", " Fix it ", found, None, shell).unwrap();
        assert_eq!(plain, Launch { program: PathBuf::from("C:/bin/codex.exe"), args: vec!["Fix it".to_string()] });

        let batch = |name: &str| Some(PathBuf::from(format!("C:/npm/{name}.CMD")));
        let wrapped = launch("claude", "a & b | \"c\" %PATH% ^ !x! <y>\nz", batch, None, shell).unwrap();
        assert_eq!(wrapped.program, shell);
        assert_eq!(wrapped.args[..4], ["/d", "/c", "call", "C:\\npm\\claude.CMD"]);
        let said = &wrapped.args[4];
        assert!(!said.contains(['&', '|', '"', '%', '^', '!', '<', '>', '\n']), "{said}");
        assert_eq!(said, "a b c PATH x y z");

        let stand_in = Path::new("C:/qa/fake assistant.cmd");
        let faked = launch("claude", "Hi there", |_| None, Some(stand_in), shell).unwrap();
        assert_eq!(faked.args[3], "C:\\qa\\fake assistant.cmd");

        assert!(launch("claude", "Hi", |_| None, None, shell).is_err());
        assert!(launch("rm", "Hi", found, None, shell).is_err());
        assert!(launch("claude", "  ", found, None, shell).is_err());
        let long = "word ".repeat(2000);
        let cut = launch("claude", &long, batch, None, shell).unwrap();
        assert!(cut.args[4].chars().count() <= PROMPT_MOST);
    }
}
