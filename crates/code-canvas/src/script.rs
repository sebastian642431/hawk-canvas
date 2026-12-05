use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Wait(u64),
    Fit,
    Frames,
    Locate,
    Goto(String),
    Select(String),
    Search(String),
    /// `case|word|regex|list on|off`, `include|exclude|replace <text>`, `replace-all`, `next`, `previous`:
    /// the options of the Search panel.
    SearchOption(String),
    Left(String),
    Install(String),
    ExtSearch(String),
    Ext(String),
    Format(String),
    Command(String),
    Lens(String),
    Versions(String),
    Tree(String),
    Web(String),
    Answer(String),
    Open(String),
    Focus(String),
    Updates,
    Resize(u32, u32),
    Palette(String),
    Edit(String),
    Type(String),
    Typed(String),
    Key(String),
    Caret(usize, usize),
    Press(String),
    Git(String),
    OnlyChanged(bool),
    /// `folders on|off` or `neighbours on|off`: what else is shown with only the changed files.
    ChangedAround(String),
    Right(String),
    CollapseAll,
    ExpandAll,
    Connected(bool),
    Deps(String),
    /// `search <text>` or `mode message|author|hash|file`: what the All Commits card looks for.
    History(String),
    /// `action <row> pick|reword|squash|fixup|drop` or `reword <row> <message>`: what the rebase card plans (rows count from 1).
    Rebase(String),
    Tab(usize),
    /// `tab open <path>`, `tab canvas`, `tab close`, and so on: the tabs above the canvas (`tab <n>` is a folder).
    FileTab(String),
    Folders,
    Zoom(f32),
    Quick(String),
    Maximize,
    Click(f32, f32),
    ClickCell(String, usize, usize),
    Hover(String),
    Drag([f32; 2], [f32; 2]),
    Move(String),
    Mark(String),
    Drop(String),
    Preview(String),
    Ui(String),
    Files(String),
    Tool(String),
    Touch(String),
    Rewrite(String),
    Remove(String),
    Renamed(String),
    Page(String),
    Back,
    Forward,
    Diff(String),
    Commit(String),
    Theme(String),
    Colour(String),
    Share(String),
    Workspace(String),
    Agent(String),
    Plan(String),
    Menu(f32, f32),
    Interface,
    Minimize(bool),
    Delete(String),
    Console(String),
    Term(String),
    Account(String),
    Rename(String),
    Ignored(String),
    Part(String),
    Find(String),
    FindFiles(String),
    FindOption(String),
    Where,
    Colours(String),
    Blame(String),
    Bars(String),
    Count,
    Trust,
    /// `churn`: log what kept the app busy in the last minute.
    Churn,
    Quit,
}

pub struct Script {
    pub steps: VecDeque<Step>,
    pub not_before: Instant,
}

fn parse_step(text: &str) -> Option<Step> {
    let text = text.trim();
    let (cmd, arg) = match text.split_once(char::is_whitespace) {
        Some((c, a)) => (c, a.trim()),
        None => (text, ""),
    };
    Some(match cmd {
        "wait" => Step::Wait(arg.parse().ok()?),
        "fit" => Step::Fit,
        "frames" => Step::Frames,
        "locate" => Step::Locate,
        "goto" => Step::Goto(arg.into()),
        "select" => Step::Select(arg.into()),
        "search" => Step::Search(arg.into()),
        "search-option" => Step::SearchOption(arg.into()),
        "left" => Step::Left(arg.into()),
        "install" => Step::Install(arg.into()),
        "ext-search" => Step::ExtSearch(arg.into()),
        "ext" => Step::Ext(arg.into()),
        "format" => Step::Format(arg.into()),
        "command" => Step::Command(arg.into()),
        "lens" => Step::Lens(arg.into()),
        "versions" => Step::Versions(arg.into()),
        "tree" => Step::Tree(arg.into()),
        "web" => Step::Web(arg.into()),
        "answer" => Step::Answer(arg.into()),
        "open" => Step::Open(arg.into()),
        "focus" => Step::Focus(arg.into()),
        "updates" => Step::Updates,
        "resize" => {
            let mut parts = arg.split_whitespace().map(|n| n.parse::<u32>());
            Step::Resize(parts.next()?.ok()?, parts.next()?.ok()?)
        }
        "palette" => Step::Palette(arg.into()),
        "edit" => Step::Edit(arg.into()),
        "type" => Step::Type(arg.into()),
        "typed" => Step::Typed(arg.into()),
        "key" => Step::Key(arg.into()),
        "press" => Step::Press(arg.into()),
        "caret" => {
            let mut parts = arg.split_whitespace().map(|n| n.parse::<usize>());
            Step::Caret(parts.next()?.ok()?, parts.next()?.ok()?)
        }
        "git" => Step::Git(arg.into()),
        "changed" if arg.starts_with("folders ") || arg.starts_with("neighbours ") => Step::ChangedAround(arg.into()),
        "changed" => Step::OnlyChanged(arg == "on"),
        "right" => Step::Right(arg.into()),
        "collapse-all" => Step::CollapseAll,
        "expand-all" => Step::ExpandAll,
        "connected" => Step::Connected(arg == "on"),
        "deps" => Step::Deps(arg.into()),
        "history" => Step::History(arg.into()),
        "rebase" => Step::Rebase(arg.into()),
        "tab" => match arg.parse() {
            Ok(n) => Step::Tab(n),
            Err(_) if !arg.is_empty() => Step::FileTab(arg.into()),
            Err(_) => return None,
        },
        "folders" => Step::Folders,
        "zoom" => Step::Zoom(arg.parse().ok()?),
        "quick" => Step::Quick(arg.into()),
        "maximize" => Step::Maximize,
        "move" => Step::Move(arg.into()),
        "mark" => Step::Mark(arg.into()),
        "drop" => Step::Drop(arg.into()),
        "preview" => Step::Preview(arg.into()),
        "ui" => Step::Ui(arg.into()),
        "files" => Step::Files(arg.into()),
        "tool" => Step::Tool(arg.into()),
        "touch" => Step::Touch(arg.into()),
        "rewrite" => Step::Rewrite(arg.into()),
        "remove" => Step::Remove(arg.into()),
        "renamed" => Step::Renamed(arg.into()),
        "page" => Step::Page(arg.into()),
        "back" => Step::Back,
        "forward" => Step::Forward,
        "diff" => Step::Diff(arg.into()),
        "commit" => Step::Commit(arg.into()),
        "theme" => Step::Theme(arg.into()),
        "share" => Step::Share(arg.into()),
        "workspace" => Step::Workspace(arg.into()),
        "agent" => Step::Agent(arg.into()),
        "plan" => Step::Plan(arg.into()),
        "part" => Step::Part(arg.into()),
        "interface" => Step::Interface,
        "minimize" => Step::Minimize(true),
        "restore" => Step::Minimize(false),
        "delete" => Step::Delete(arg.into()),
        "console" => Step::Console(arg.into()),
        "term" => Step::Term(arg.into()),
        "rename" => Step::Rename(arg.into()),
        "ignored" => Step::Ignored(arg.into()),
        "menu" => {
            let mut parts = arg.split_whitespace().map(|n| n.parse::<f32>());
            Step::Menu(parts.next()?.ok()?, parts.next()?.ok()?)
        }
        "find" => Step::Find(arg.into()),
        "find-files" => Step::FindFiles(arg.into()),
        "find-option" => Step::FindOption(arg.into()),
        "where" => Step::Where,
        "colours" => Step::Colours(arg.into()),
        "blame" => Step::Blame(arg.into()),
        "colour" => Step::Colour(arg.into()),
        "bars" => Step::Bars(arg.into()),
        "count" => Step::Count,
        "account" => Step::Account(arg.into()),
        "drag" => {
            let mut parts = arg.split_whitespace().map(|n| n.parse::<f32>());
            let mut next = || parts.next()?.ok();
            Step::Drag([next()?, next()?], [next()?, next()?])
        }
        "click" => match arg.split_whitespace().collect::<Vec<_>>().as_slice() {
            [x, y] => Step::Click(x.parse().ok()?, y.parse().ok()?),
            [rel, line, col] => Step::ClickCell(rel.to_string(), line.parse().ok()?, col.parse().ok()?),
            _ => return None,
        },
        "hover" => Step::Hover(arg.into()),
        "trust" => Step::Trust,
        "churn" => Step::Churn,
        "quit" => Step::Quit,
        _ => return None,
    })
}

impl Script {
    pub fn parse(text: &str) -> Script {
        let mut steps = VecDeque::new();
        let separator = if text.contains('\n') { '\n' } else { ';' };
        for part in text.split(separator).filter(|p| !p.trim().is_empty()) {
            match parse_step(part) {
                Some(s) => steps.push_back(s),
                None => log::warn!("script: ignoring unknown step '{}'", part.trim()),
            }
        }
        Script { steps, not_before: Instant::now() }
    }

    pub fn from_env() -> Option<Script> {
        let text = std::env::var("CODE_CANVAS_SCRIPT").ok()?;
        let script = Script::parse(&text);
        log::info!("script: {} steps", script.steps.len());
        Some(script)
    }

    pub fn next(&mut self, now: Instant) -> Option<Step> {
        if now < self.not_before {
            return None;
        }
        match self.steps.pop_front()? {
            Step::Wait(ms) => {
                self.not_before = now + Duration::from_millis(ms);
                None
            }
            step => {
                self.not_before = now + Duration::from_millis(120);
                Some(step)
            }
        }
    }

    pub fn is_done(&self) -> bool {
        self.steps.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steps() {
        let s = Script::parse(
            "goto src/a b.rs; wait 500 ;select main;connected on; bogus; zoom 1.5;hover 10 20.5;caret 3 7;click 4 5.5;click src/a.rs 2 170;quit",
        );
        assert_eq!(
            s.steps,
            vec![
                Step::Goto("src/a b.rs".into()),
                Step::Wait(500),
                Step::Select("main".into()),
                Step::Connected(true),
                Step::Zoom(1.5),
                Step::Hover("10 20.5".into()),
                Step::Caret(3, 7),
                Step::Click(4.0, 5.5),
                Step::ClickCell("src/a.rs".into(), 2, 170),
                Step::Quit,
            ]
        );
    }

    #[test]
    fn a_tab_is_a_folder_by_number_and_a_file_tab_by_word() {
        let s = Script::parse("tab 2; tab open src/a b.rs; tab canvas; tab");
        assert_eq!(
            s.steps,
            vec![Step::Tab(2), Step::FileTab("open src/a b.rs".into()), Step::FileTab("canvas".into())]
        );
    }

    #[test]
    fn steps_on_lines_keep_their_semicolons() {
        let s = Script::parse("wait 10\r\nconsole node -e \"for(let i=0;i<2;i++)f()\"\n\nquit\n");
        assert_eq!(
            s.steps,
            vec![Step::Wait(10), Step::Console("node -e \"for(let i=0;i<2;i++)f()\"".into()), Step::Quit]
        );
    }
}
