use canvas_core::TAB_WIDTH;

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord, Default)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

impl Pos {
    pub fn new(line: usize, col: usize) -> Self {
        Pos { line, col }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Caret {
    pub at: Pos,
    pub anchor: Option<Pos>,
    goal: Option<usize>,
}

impl Caret {
    fn new(at: Pos) -> Caret {
        Caret { at, anchor: None, goal: None }
    }

    pub fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        (a != self.at).then(|| (a.min(self.at), a.max(self.at)))
    }

    fn span(&self) -> (Pos, Pos) {
        self.selection().unwrap_or((self.at, self.at))
    }
}

#[derive(Default)]
struct Shift {
    lines: isize,
    line: Option<usize>,
    cols: isize,
}

impl Shift {
    fn map(&self, p: Pos) -> Pos {
        let col = if Some(p.line) == self.line { (p.col as isize + self.cols).max(0) as usize } else { p.col };
        Pos::new((p.line as isize + self.lines).max(0) as usize, col)
    }

    fn after(&mut self, old_end: Pos, mapped_end: Pos, new_end: Pos) {
        self.lines += new_end.line as isize - mapped_end.line as isize;
        self.line = Some(old_end.line);
        self.cols = new_end.col as isize - old_end.col as isize;
    }
}

pub const MOST_CARETS: usize = 5000;

const COALESCE: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Options {
    pub tab_size: usize,
    pub insert_spaces: bool,
    pub auto_close: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { tab_size: TAB_WIDTH, insert_spaces: true, auto_close: true }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Comment {
    Line(&'static str),
    Block(&'static str, &'static str),
}

fn comment_for(rel_path: &str) -> Option<Comment> {
    let name = rel_path.rsplit(['/', '\\']).next().unwrap_or(rel_path).to_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    let slashes = [
        "rs", "js", "jsx", "mjs", "cjs", "ts", "tsx", "c", "h", "cc", "cpp", "cxx", "hpp", "hh", "cs", "java", "go",
        "swift", "kt", "kts", "scala", "dart", "php", "jsonc", "json5", "glsl", "wgsl", "hlsl", "proto", "zig", "v",
        "sol", "groovy", "gradle", "m", "mm", "scss", "less", "vue", "svelte",
    ];
    let hashes = [
        "py",
        "rb",
        "sh",
        "bash",
        "zsh",
        "fish",
        "toml",
        "yaml",
        "yml",
        "ps1",
        "psm1",
        "pl",
        "pm",
        "r",
        "mk",
        "cmake",
        "conf",
        "ini",
        "env",
        "gitignore",
        "dockerignore",
        "editorconfig",
        "properties",
        "tf",
        "nim",
        "ex",
        "exs",
        "cr",
        "jl",
    ];
    if matches!(name.as_str(), "makefile" | "dockerfile" | "gemfile" | "rakefile" | "justfile" | "cargo.lock") {
        return Some(Comment::Line("#"));
    }
    match ext {
        e if slashes.contains(&e) => Some(Comment::Line("//")),
        e if hashes.contains(&e) => Some(Comment::Line("#")),
        "lua" | "sql" | "hs" | "elm" | "ada" => Some(Comment::Line("--")),
        "vim" => Some(Comment::Line("\"")),
        "bat" | "cmd" => Some(Comment::Line("REM")),
        "lisp" | "clj" | "cljs" | "el" | "scm" | "asm" | "s" => Some(Comment::Line(";")),
        "tex" | "erl" | "hrl" => Some(Comment::Line("%")),
        "html" | "htm" | "xml" | "svg" | "md" | "markdown" | "xaml" | "csproj" | "props" | "targets" => {
            Some(Comment::Block("<!--", "-->"))
        }
        "css" => Some(Comment::Block("/*", "*/")),
        _ => None,
    }
}

fn pair_of(c: char) -> Option<char> {
    Some(match c {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '"' => '"',
        '\'' => '\'',
        '`' => '`',
        _ => return None,
    })
}

fn opener_of(c: char) -> Option<char> {
    Some(match c {
        ')' => '(',
        ']' => '[',
        '}' => '{',
        '"' | '\'' | '`' => c,
        _ => return None,
    })
}

struct Change {
    at: Pos,
    removed: String,
    inserted: String,
    caret_before: Pos,
    anchor_before: Option<Pos>,
    others_before: Vec<Caret>,
    joined: bool,
    ends_removed: Vec<bool>,
    ends_inserted: Vec<bool>,
}

pub struct Editor {
    pub rel_path: String,
    lines: Vec<String>,
    ends: Vec<bool>,
    windows: bool,
    marked: bool,
    pub options: Options,
    pub window: std::time::Duration,
    typed_at: Option<std::time::Instant>,
    typed_depth: Option<usize>,
    pub caret: Pos,
    pub anchor: Option<Pos>,
    goal: Option<usize>,
    others: Vec<Caret>,
    whole_words: bool,
    undo: Vec<Change>,
    redo: Vec<Change>,
    saved_at: Option<usize>,
    on_disk: String,
    pub dirty: bool,
    pub rev: u64,
    pub shown: u64,
    touched: Option<(usize, usize, usize)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Touched {
    pub first: usize,
    pub old_count: usize,
    pub new_count: usize,
}

fn next_rev() -> u64 {
    static REVS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    REVS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn byte_at(line: &str, col: usize) -> usize {
    line.char_indices().nth(col).map_or(line.len(), |(i, _)| i)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

impl Editor {
    pub fn open(rel_path: String, source: &str) -> Editor {
        let marked = source.starts_with('\u{feff}');
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        let (with_return, all) = (source.matches("\r\n").count(), source.matches('\n').count());
        let windows = with_return * 2 > all;
        let ends: Vec<bool> = source.split('\n').map(|l| l.ends_with('\r')).collect();
        let lines: Vec<String> = source.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_string()).collect();
        let mut editor = Editor {
            rel_path,
            on_disk: String::new(),
            lines,
            ends,
            windows,
            marked,
            options: Options::default(),
            window: COALESCE,
            typed_at: None,
            typed_depth: None,
            caret: Pos::default(),
            anchor: None,
            goal: None,
            others: Vec::new(),
            whole_words: false,
            undo: Vec::new(),
            redo: Vec::new(),
            saved_at: Some(0),
            dirty: false,
            rev: next_rev(),
            shown: 0,
            touched: None,
        };
        editor.on_disk = editor.display_source();
        editor
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        if self.marked {
            out.push('\u{feff}');
        }
        let last = self.lines.len() - 1;
        for (i, line) in self.lines.iter().enumerate() {
            out.push_str(line);
            if i < last {
                out.push_str(if self.ends[i] { "\r\n" } else { "\n" });
            }
        }
        out
    }

    pub fn display_source(&self) -> String {
        let joined = self.lines.join("\n");
        match joined.strip_suffix('\n') {
            Some(body) => body.to_string(),
            None => joined,
        }
    }

    fn line_len(&self, line: usize) -> usize {
        self.lines[line].chars().count()
    }

    fn clamp(&self, p: Pos) -> Pos {
        let line = p.line.min(self.lines.len() - 1);
        Pos::new(line, p.col.min(self.line_len(line)))
    }

    pub fn display_col(&self, p: Pos) -> usize {
        let mut col = 0;
        for c in self.lines[p.line.min(self.lines.len() - 1)].chars().take(p.col) {
            col += if c == '\t' { TAB_WIDTH - col % TAB_WIDTH } else { 1 };
        }
        col
    }

    pub fn pos_at_display(&self, line: usize, display_col: usize) -> Pos {
        let line = line.min(self.lines.len() - 1);
        let mut col = 0;
        for (i, c) in self.lines[line].chars().enumerate() {
            let w = if c == '\t' { TAB_WIDTH - col % TAB_WIDTH } else { 1 };
            if col + w > display_col {
                return Pos::new(line, if display_col - col > w / 2 { i + 1 } else { i });
            }
            col += w;
        }
        Pos::new(line, self.line_len(line))
    }

    pub fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        (a != self.caret).then(|| (a.min(self.caret), a.max(self.caret)))
    }

    fn range_text(&self, start: Pos, end: Pos) -> String {
        if start.line == end.line {
            let l = &self.lines[start.line];
            return l[byte_at(l, start.col)..byte_at(l, end.col)].to_string();
        }
        let first = &self.lines[start.line];
        let mut out = first[byte_at(first, start.col)..].to_string();
        for l in &self.lines[start.line + 1..end.line] {
            out.push('\n');
            out.push_str(l);
        }
        let last = &self.lines[end.line];
        out.push('\n');
        out.push_str(&last[..byte_at(last, end.col)]);
        out
    }

    pub fn selected_text(&self) -> String {
        let mut all = self.carets();
        all.sort_by_key(Caret::span);
        let parts: Vec<String> = all.iter().filter_map(Caret::selection).map(|(a, b)| self.range_text(a, b)).collect();
        parts.join("\n")
    }

    fn primary(&self) -> Caret {
        Caret { at: self.caret, anchor: self.anchor, goal: self.goal }
    }

    fn set_primary(&mut self, c: Caret) {
        (self.caret, self.anchor, self.goal) = (c.at, c.anchor, c.goal);
    }

    pub fn carets(&self) -> Vec<Caret> {
        let mut all = Vec::with_capacity(1 + self.others.len());
        all.push(self.primary());
        all.extend(self.others.iter().copied());
        all
    }

    pub fn caret_count(&self) -> usize {
        1 + self.others.len()
    }

    pub fn single(&mut self) -> bool {
        self.whole_words = false;
        !std::mem::take(&mut self.others).is_empty()
    }

    fn clamp_caret(&self, c: Caret) -> Caret {
        Caret { at: self.clamp(c.at), anchor: c.anchor.map(|a| self.clamp(a)), goal: c.goal }
    }

    fn settle(&mut self, primary: Caret, others: Vec<Caret>) {
        let mut all: Vec<(Caret, bool)> = others.into_iter().map(|c| (self.clamp_caret(c), false)).collect();
        all.push((self.clamp_caret(primary), true));
        all.sort_by_key(|(c, _)| c.span());
        let mut kept: Vec<(Caret, bool)> = Vec::with_capacity(all.len());
        for (c, main) in all {
            if let Some((last, last_main)) = kept.last_mut() {
                let ((a, b), (c0, c1)) = (last.span(), c.span());
                if c0 < b || (c0 == b && (a == b || c0 == c1)) {
                    let (start, end) = (a.min(c0), b.max(c1));
                    let leader = if main { c } else { *last };
                    let backward = leader.anchor.is_some_and(|x| x > leader.at);
                    *last = match (start == end, backward) {
                        (true, _) => Caret { at: end, anchor: None, goal: leader.goal },
                        (false, true) => Caret { at: start, anchor: Some(end), goal: None },
                        (false, false) => Caret { at: end, anchor: Some(start), goal: None },
                    };
                    *last_main |= main;
                    continue;
                }
            }
            kept.push((c, main));
        }
        let main = kept.iter().position(|(_, main)| *main).unwrap_or(0);
        let (p, _) = kept.remove(main);
        self.set_primary(p);
        self.others = kept.into_iter().map(|(c, _)| c).collect();
    }

    fn each(&mut self, step: impl Fn(&mut Editor)) {
        if self.others.is_empty() {
            return step(self);
        }
        let (primary, others) = (self.primary(), std::mem::take(&mut self.others));
        let mut moved = Vec::with_capacity(others.len());
        for c in others {
            self.set_primary(c);
            step(self);
            moved.push(self.primary());
        }
        self.set_primary(primary);
        step(self);
        let p = self.primary();
        self.settle(p, moved);
    }

    fn edit_each(&mut self, what: impl Fn(&Editor, &Caret) -> Option<(Pos, Pos, String)>) {
        self.edit_each_with(|e, c| what(e, c).map(|(a, b, text)| (a, b, text, 0)));
    }

    fn edit_each_with(&mut self, what: impl Fn(&Editor, &Caret) -> Option<(Pos, Pos, String, usize)>) {
        if self.others.is_empty() {
            if let Some((a, b, text, back)) = what(self, &self.primary()) {
                self.replace(a, b, &text);
                self.caret = Pos::new(self.caret.line, self.caret.col.saturating_sub(back));
            }
            return;
        }
        let primary = self.primary();
        let mut all: Vec<(Caret, bool)> = self.others.iter().map(|c| (*c, false)).collect();
        all.push((primary, true));
        all.sort_by_key(|(c, _)| c.span());
        let edits: Vec<_> = all.iter().map(|(c, _)| what(&*self, c)).collect();
        let (mut shift, mut floor, mut done) = (Shift::default(), Pos::default(), 0);
        let mut placed: Vec<(Caret, bool)> = Vec::with_capacity(all.len());
        for ((c, main), edit) in all.into_iter().zip(edits) {
            let edit = edit.map(|(a, b, text, back)| {
                (a.max(floor), b.max(floor), text.replace("\r\n", "\n").replace('\r', "\n"), back)
            });
            match edit {
                Some((a, b, text, back)) if a < b || !text.is_empty() => {
                    let (from, to) = (shift.map(a), shift.map(b));
                    let removed = self.range_text(from, to);
                    let (end, ends_removed, ends_inserted) = self.splice_kept(from, to, &text);
                    if self.saved_at.is_some_and(|depth| depth > self.undo.len()) {
                        self.saved_at = None;
                    }
                    let others_before = if done == 0 { self.others.clone() } else { Vec::new() };
                    self.undo.push(Change {
                        at: from,
                        removed,
                        inserted: text,
                        caret_before: primary.at,
                        anchor_before: primary.anchor,
                        others_before,
                        joined: done > 0,
                        ends_removed,
                        ends_inserted,
                    });
                    shift.after(b, to, end);
                    (floor, done) = (b, done + 1);
                    placed.push((Caret::new(Pos::new(end.line, end.col.saturating_sub(back))), main));
                }
                _ => {
                    let at = |p: Pos| shift.map(p.max(floor));
                    placed.push((Caret { at: at(c.at), anchor: c.anchor.map(at), goal: c.goal }, main));
                }
            }
        }
        if done == 0 {
            return;
        }
        self.redo.clear();
        self.whole_words = false;
        let main = placed.iter().position(|(_, main)| *main).unwrap_or(0);
        let (p, _) = placed.remove(main);
        self.settle(p, placed.into_iter().map(|(c, _)| c).collect());
        self.touch();
    }

    fn splice(&mut self, start: Pos, end: Pos, text: &str) -> Pos {
        self.splice_kept(start, end, text).0
    }

    fn put_ends(&mut self, at: usize, ends: &[bool]) {
        if at + ends.len() <= self.ends.len() {
            self.ends[at..at + ends.len()].copy_from_slice(ends);
        }
    }

    fn splice_kept(&mut self, start: Pos, end: Pos, text: &str) -> (Pos, Vec<bool>, Vec<bool>) {
        let head = self.lines[start.line][..byte_at(&self.lines[start.line], start.col)].to_string();
        let tail = self.lines[end.line][byte_at(&self.lines[end.line], end.col)..].to_string();
        let mut new: Vec<String> = text.split('\n').map(str::to_string).collect();
        let last = new.len() - 1;
        let end_pos = Pos::new(start.line + last, if last == 0 { start.col } else { 0 } + new[last].chars().count());
        new[0].insert_str(0, &head);
        new[last].push_str(&tail);
        let old: Vec<bool> = self.ends[start.line..=end.line].to_vec();
        let end_of = |i: usize| match i {
            _ if new.len() == old.len() => old[i],
            _ if i == last => old[old.len() - 1],
            _ if i + 1 < old.len() => old[i],
            _ => self.windows,
        };
        let ends: Vec<bool> = (0..new.len()).map(end_of).collect();
        let removed_ends = old.clone();
        let inserted_ends = ends.clone();
        let (first, tail) = (start.line, self.lines.len() - end.line - 1);
        self.touched = Some(match self.touched {
            Some((was_first, was_tail, total)) => (was_first.min(first), was_tail.min(tail), total),
            None => (first, tail, self.lines.len()),
        });
        self.ends.splice(start.line..=end.line, ends);
        self.lines.splice(start.line..=end.line, new);
        (end_pos, removed_ends, inserted_ends)
    }

    fn replace(&mut self, start: Pos, end: Pos, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let removed = self.range_text(start, end);
        if removed.is_empty() && text.is_empty() {
            return;
        }
        let change = Change {
            at: start,
            removed,
            inserted: text,
            caret_before: self.caret,
            anchor_before: self.anchor,
            others_before: std::mem::take(&mut self.others),
            joined: false,
            ends_removed: Vec::new(),
            ends_inserted: Vec::new(),
        };
        let (caret, ends_removed, ends_inserted) = self.splice_kept(start, end, &change.inserted);
        let change = Change { ends_removed, ends_inserted, ..change };
        self.caret = caret;
        self.anchor = None;
        self.goal = None;
        self.whole_words = false;
        if self.saved_at.is_some_and(|depth| depth > self.undo.len()) {
            self.saved_at = None;
        }
        self.undo.push(change);
        self.redo.clear();
        self.touch();
    }

    fn touch(&mut self) {
        self.dirty = self.saved_at != Some(self.undo.len());
        self.rev = next_rev();
    }

    fn offset_of(&self, p: Pos) -> usize {
        let p = self.clamp(p);
        self.lines[..p.line].iter().map(|line| line.chars().count() + 1).sum::<usize>() + p.col
    }

    fn pos_of(&self, mut offset: usize) -> Pos {
        for (i, line) in self.lines.iter().enumerate() {
            let len = line.chars().count();
            if offset <= len {
                return Pos::new(i, offset);
            }
            offset -= len + 1;
        }
        let last = self.lines.len() - 1;
        Pos::new(last, self.line_len(last))
    }

    pub fn apply_remote(&mut self, op: &crate::share::ot::TextOp) -> Option<(u32, u32)> {
        const ONE_BY_ONE: usize = 64;
        let was = self.display_source();
        let is = op.apply(&was)?;
        if is == was {
            return Some((self.caret.line as u32, 0));
        }
        let (caret, anchor, goal) = (self.offset_of(self.caret), self.anchor.map(|a| self.offset_of(a)), self.goal);
        let others: Vec<(usize, Option<usize>, Option<usize>)> =
            self.others.iter().map(|c| (self.offset_of(c.at), c.anchor.map(|a| self.offset_of(a)), c.goal)).collect();
        let mut places = op.splices();
        if places.len() > ONE_BY_ONE {
            let (was, is): (Vec<char>, Vec<char>) = (was.chars().collect(), is.chars().collect());
            let most = was.len().min(is.len());
            let head = (0..most).take_while(|i| was[*i] == is[*i]).count();
            let tail = (0..most - head).take_while(|i| was[was.len() - 1 - i] == is[is.len() - 1 - i]).count();
            places = vec![(head, was.len() - tail, is[head..is.len() - tail].iter().collect())];
        }
        let (start, end) = (places.first()?.0, places.last()?.1);
        self.redo.clear();
        for (from, to, put) in places.iter().rev() {
            let (from, to) = (self.pos_of(*from), self.pos_of(*to));
            self.keep_history(from, to, put);
            self.splice(from, to, put);
        }
        self.saved_at = None;
        self.touch();
        let (first, stop) = (self.pos_of(start).line, self.pos_of(op.place(end)));
        let last = if stop.col == 0 && stop.line > first { stop.line - 1 } else { stop.line };
        self.caret = self.pos_of(op.place(caret));
        self.anchor = anchor.map(|a| self.pos_of(op.place(a)));
        self.goal = goal;
        if !others.is_empty() {
            let place = |e: &Editor, at: usize| e.pos_of(op.place(at));
            let others: Vec<Caret> = others
                .into_iter()
                .map(|(at, anchor, goal)| Caret {
                    at: place(&*self, at),
                    anchor: anchor.map(|a| place(&*self, a)),
                    goal,
                })
                .collect();
            self.settle(self.primary(), others);
        }
        Some((first as u32, (last.max(first) - first + 1) as u32))
    }

    fn moved(at: Pos, to: Pos, end: Pos) -> Pos {
        match at.line == to.line {
            true => Pos::new(end.line, end.col + at.col - to.col),
            false => Pos::new(at.line + end.line - to.line, at.col),
        }
    }

    fn keep_history(&mut self, mut from: Pos, mut to: Pos, put: &str) {
        let mut lost = 0;
        for i in (0..self.undo.len()).rev() {
            let change = &mut self.undo[i];
            let end = Self::end_of(change.at, &change.inserted);
            if to <= change.at {
                change.at = Self::moved(change.at, to, Self::end_of(from, put));
            } else if from >= end {
                let back = Self::end_of(change.at, &change.removed);
                (from, to) = (Self::moved(from, end, back), Self::moved(to, end, back));
            } else {
                lost = i + 1;
                break;
            }
        }
        self.undo.drain(..lost);
        if let Some(first) = self.undo.first_mut() {
            first.joined = false;
        }
    }

    pub fn take_in(&mut self, disk: &str) -> Option<(u32, u32)> {
        use crate::share::ot::TextOp;
        if disk == self.on_disk {
            return Some((self.caret.line as u32, 0));
        }
        let theirs = TextOp::between(&self.on_disk, disk);
        let mine = TextOp::between(&self.on_disk, &self.display_source());
        if mine.same_lines_as(&theirs, &self.on_disk) {
            return None;
        }
        let (theirs, _) = TextOp::transform(&theirs, &mine)?;
        let lines = self.apply_remote(&theirs)?;
        self.on_disk = disk.to_string();
        self.saved_at = None;
        self.dirty = true;
        Some(lines)
    }

    pub fn become_text(&mut self, body: &str) {
        let (caret, mut last) = (self.caret, self.lines.len() - 1);
        if last > 0 && self.lines[last].is_empty() {
            last -= 1;
        }
        let end = Pos::new(last, self.line_len(last));
        self.replace(Pos::default(), end, body);
        self.caret = self.clamp(caret);
    }

    fn end_of(at: Pos, text: &str) -> Pos {
        match text.rsplit_once('\n') {
            Some((before, last)) => Pos::new(at.line + before.matches('\n').count() + 1, last.chars().count()),
            None => Pos::new(at.line, at.col + text.chars().count()),
        }
    }

    pub fn undo(&mut self) -> bool {
        if self.undo.is_empty() {
            return false;
        }
        while let Some(change) = self.undo.pop() {
            self.splice(change.at, Self::end_of(change.at, &change.inserted), &change.removed);
            self.put_ends(change.at.line, &change.ends_removed);
            let head = !change.joined;
            if head {
                self.caret = self.clamp(change.caret_before);
                self.anchor = change.anchor_before.map(|anchor| self.clamp(anchor));
                self.others = change.others_before.iter().map(|c| self.clamp_caret(*c)).collect();
            }
            self.redo.push(change);
            if head {
                break;
            }
        }
        self.goal = None;
        self.whole_words = false;
        self.typed_depth = None;
        self.touch();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(mut change) = self.redo.pop() else { return false };
        let mut ends = Vec::new();
        loop {
            ends.push(self.splice(change.at, Self::end_of(change.at, &change.removed), &change.inserted));
            self.put_ends(change.at.line, &change.ends_inserted);
            self.undo.push(change);
            match self.redo.pop() {
                Some(next) if next.joined => change = next,
                Some(next) => {
                    self.redo.push(next);
                    break;
                }
                None => break,
            }
        }
        self.caret = ends.pop().unwrap_or(self.caret);
        self.anchor = None;
        self.goal = None;
        self.others = ends.into_iter().map(Caret::new).collect();
        self.whole_words = false;
        self.typed_depth = None;
        self.touch();
        true
    }

    pub fn take_touched(&mut self) -> Option<Touched> {
        let (first, tail, total) = self.touched.take()?;
        Some(Touched { first, old_count: total - first - tail, new_count: self.lines.len() - first - tail })
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn lines(&self, range: std::ops::Range<usize>) -> Vec<&str> {
        self.lines[range].iter().map(String::as_str).collect()
    }

    pub fn line(&self, i: usize) -> &str {
        self.lines.get(i).map_or("", String::as_str)
    }

    pub fn replace_each(&mut self, places: &[(Pos, Pos)], with: &str) {
        let (Some(first), Some(last)) = (places.first(), places.last()) else { return };
        let caret = self.caret;
        let (top, bottom) = (first.0.line, last.1.line);
        let mut lines: Vec<String> = self.lines[top..=bottom].to_vec();
        for (from, to) in places.iter().rev() {
            let line = &mut lines[from.line - top];
            let (a, b) = (byte_at(line, from.col), byte_at(line, to.col));
            line.replace_range(a..b, with);
        }
        let end = Pos::new(bottom, self.line_len(bottom));
        self.replace(Pos::new(top, 0), end, &lines.join("\n"));
        self.caret = self.clamp(caret);
    }

    pub fn replace_spans(&mut self, spans: &[(Pos, Pos, String)]) {
        let mut spans: Vec<&(Pos, Pos, String)> = spans
            .iter()
            .filter(|(from, to, _)| from.line == to.line && from <= to && to.line < self.lines.len())
            .collect();
        spans.sort_by_key(|(from, ..)| *from);
        let (Some(first), Some(last)) = (spans.first(), spans.last()) else { return };
        let (top, bottom) = (first.0.line, last.1.line);
        let caret = Pos::new(first.0.line, first.0.col + first.2.chars().count());
        let mut lines: Vec<String> = self.lines[top..=bottom].to_vec();
        for (from, to, with) in spans.iter().rev() {
            let line = &mut lines[from.line - top];
            let (a, b) = (byte_at(line, from.col), byte_at(line, to.col));
            line.replace_range(a..b, with);
        }
        let end = Pos::new(bottom, self.line_len(bottom));
        self.replace(
            Pos::new(top, 0),
            end,
            &lines.join(
                "
",
            ),
        );
        self.caret = self.clamp(caret);
    }

    pub fn complete(&mut self, from: usize, text: &str) {
        let end = self.caret;
        self.replace(Pos::new(end.line, from.min(end.col)), end, text);
    }

    pub fn edit_before(&mut self, from: Pos, to: Pos, text: &str) -> bool {
        let (caret, anchor) = (self.caret, self.anchor);
        let (from, to) = (self.clamp(from), self.clamp(to));
        let inside = |p: Pos| from < p && p < to;
        if from > to || inside(caret) || anchor.is_some_and(inside) {
            return false;
        }
        let end = Self::end_of(from, &text.replace("\r\n", "\n").replace('\r', "\n"));
        let moved = |p: Pos| if p >= to { Self::moved(p, to, end) } else { p };
        self.replace(from, to, text);
        (self.caret, self.anchor) = (self.clamp(moved(caret)), anchor.map(|a| self.clamp(moved(a))));
        true
    }

    pub fn insert(&mut self, text: &str) {
        self.edit_each(|_, c| {
            let (start, end) = c.span();
            Some((start, end, text.to_string()))
        });
    }

    pub fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n");
        let lines: Vec<&str> = text.strip_suffix('\n').unwrap_or(&text).split('\n').collect();
        if self.others.is_empty() || lines.len() != self.caret_count() {
            return self.insert(&text);
        }
        let mut order: Vec<Pos> = self.carets().iter().map(|c| c.span().0).collect();
        order.sort();
        self.edit_each(|_, c| {
            let (start, end) = c.span();
            let nth = order.binary_search(&start).unwrap_or(0);
            Some((start, end, lines[nth].to_string()))
        });
    }

    pub fn delete_selected(&mut self) {
        self.edit_each(|_, c| c.selection().map(|(a, b)| (a, b, String::new())));
    }

    pub fn newline(&mut self) {
        self.edit_each(|e, c| {
            let line = &e.lines[c.at.line];
            let indent: String = line.chars().take(c.at.col).take_while(|c| *c == ' ' || *c == '\t').collect();
            let (start, end) = c.span();
            Some((start, end, format!("\n{indent}")))
        });
    }

    fn indent_step(&self) -> (bool, usize) {
        let tabbed = self.lines.iter().any(|l| l.starts_with('\t'));
        let spaced = self.lines.iter().any(|l| l.starts_with(' '));
        let uses_tabs = tabbed || (!spaced && !self.options.insert_spaces);
        let step = self
            .lines
            .iter()
            .map(|l| l.len() - l.trim_start_matches(' ').len())
            .filter(|n| *n > 0 && *n <= 8)
            .min()
            .unwrap_or(self.options.tab_size.max(1));
        (uses_tabs, step)
    }

    pub fn tab(&mut self) {
        if self.carets().iter().any(|c| c.selection().is_some_and(|(a, b)| a.line != b.line)) {
            return self.reindent(false);
        }
        let (uses_tabs, step) = self.indent_step();
        if uses_tabs {
            return self.insert("\t");
        }
        self.edit_each(|e, c| {
            let (start, end) = c.span();
            let col = e.display_col(start);
            Some((start, end, " ".repeat(step - col % step)))
        });
    }

    pub fn outdent(&mut self) {
        self.reindent(true);
    }

    fn reindent(&mut self, out: bool) {
        let carets = self.carets();
        let mut touched: Vec<usize> = Vec::new();
        for c in &carets {
            let (a, b) = c.span();
            let last = if b.col == 0 && b.line > a.line { b.line - 1 } else { b.line };
            touched.extend(a.line..=last);
        }
        touched.sort_unstable();
        touched.dedup();
        let (Some(&top), Some(&bottom)) = (touched.first(), touched.last()) else { return };
        let (uses_tabs, step) = self.indent_step();
        let mut shifts: Vec<(usize, isize)> = Vec::new();
        let mut lines: Vec<String> = self.lines[top..=bottom].to_vec();
        for &i in &touched {
            let line = &mut lines[i - top];
            let delta: isize = if out {
                let n = if line.starts_with('\t') {
                    1
                } else {
                    (line.len() - line.trim_start_matches(' ').len()).min(step)
                };
                line.drain(..n);
                -(n as isize)
            } else if line.is_empty() {
                0
            } else if uses_tabs {
                line.insert(0, '\t');
                1
            } else {
                line.insert_str(0, &" ".repeat(step));
                step as isize
            };
            shifts.push((i, delta));
        }
        if shifts.iter().all(|(_, d)| *d == 0) {
            return;
        }
        let map = |p: Pos| match shifts.binary_search_by_key(&p.line, |(l, _)| *l) {
            Ok(k) if p.col > 0 => Pos::new(p.line, (p.col as isize + shifts[k].1).max(0) as usize),
            _ => p,
        };
        let moved: Vec<Caret> =
            carets.iter().map(|c| Caret { at: map(c.at), anchor: c.anchor.map(map), goal: None }).collect();
        let end = Pos::new(bottom, self.line_len(bottom));
        self.replace(Pos::new(top, 0), end, &lines.join("\n"));
        let mut moved = moved.into_iter();
        let primary = moved.next().unwrap_or(Caret::new(Pos::default()));
        self.settle(primary, moved.collect());
    }

    pub fn backspace(&mut self) {
        self.edit_each(|e, c| {
            if let Some((a, b)) = c.selection() {
                return Some((a, b, String::new()));
            }
            let c = c.at;
            let pair = e.options.auto_close
                && c.col > 0
                && e.char_at(c.line, c.col - 1)
                    .and_then(pair_of)
                    .is_some_and(|close| e.char_at(c.line, c.col) == Some(close));
            if pair {
                Some((Pos::new(c.line, c.col - 1), Pos::new(c.line, c.col + 1), String::new()))
            } else if c.col > 0 {
                Some((Pos::new(c.line, c.col - 1), c, String::new()))
            } else if c.line > 0 {
                Some((Pos::new(c.line - 1, e.line_len(c.line - 1)), c, String::new()))
            } else {
                None
            }
        });
    }

    pub fn delete(&mut self) {
        self.edit_each(|e, c| {
            if let Some((a, b)) = c.selection() {
                return Some((a, b, String::new()));
            }
            let c = c.at;
            if c.col < e.line_len(c.line) {
                Some((c, Pos::new(c.line, c.col + 1), String::new()))
            } else if c.line + 1 < e.lines.len() {
                Some((c, Pos::new(c.line + 1, 0), String::new()))
            } else {
                None
            }
        });
    }

    pub fn move_to(&mut self, p: Pos, select: bool) {
        let p = self.clamp(p);
        self.anchor = match (select, self.anchor) {
            (true, None) => Some(self.caret),
            (true, kept) => kept,
            (false, _) => None,
        };
        self.caret = p;
        self.goal = None;
        self.single();
    }

    pub fn left(&mut self, select: bool) {
        self.each(|e| e.left_one(select));
    }

    fn left_one(&mut self, select: bool) {
        if let (false, Some((a, _))) = (select, self.selection()) {
            return self.move_to(a, false);
        }
        let c = self.caret;
        let p = if c.col > 0 {
            Pos::new(c.line, c.col - 1)
        } else if c.line > 0 {
            Pos::new(c.line - 1, self.line_len(c.line - 1))
        } else {
            c
        };
        self.move_to(p, select);
    }

    pub fn right(&mut self, select: bool) {
        self.each(|e| e.right_one(select));
    }

    fn right_one(&mut self, select: bool) {
        if let (false, Some((_, b))) = (select, self.selection()) {
            return self.move_to(b, false);
        }
        let c = self.caret;
        let p = if c.col < self.line_len(c.line) {
            Pos::new(c.line, c.col + 1)
        } else if c.line + 1 < self.lines.len() {
            Pos::new(c.line + 1, 0)
        } else {
            c
        };
        self.move_to(p, select);
    }

    pub fn vertical(&mut self, delta: isize, select: bool) {
        self.each(|e| {
            let goal = e.goal.unwrap_or_else(|| e.display_col(e.caret));
            let line = (e.caret.line as isize + delta).clamp(0, e.lines.len() as isize - 1) as usize;
            let p = e.pos_at_display(line, goal);
            e.move_to(p, select);
            e.goal = Some(goal);
        });
    }

    pub fn vertical_in(&mut self, delta: isize, select: bool, rows: Option<&canvas_core::Wrap>) {
        let Some(rows) = rows else { return self.vertical(delta, select) };
        self.each(|e| {
            let at = e.display_col(e.caret) as u32;
            let (line, col, goal) = rows.step(e.caret.line, at, e.goal.map(|goal| goal as u32), delta);
            let p = e.pos_at_display(line.min(e.lines.len().saturating_sub(1)), col as usize);
            e.move_to(p, select);
            e.goal = Some(goal as usize);
        });
    }

    pub fn home(&mut self, select: bool) {
        self.each(|e| {
            let line = &e.lines[e.caret.line];
            let first = line.chars().take_while(|c| c.is_whitespace()).count();
            let col = if e.caret.col == first { 0 } else { first };
            e.move_to(Pos::new(e.caret.line, col), select);
        });
    }

    pub fn end(&mut self, select: bool) {
        self.each(|e| e.move_to(Pos::new(e.caret.line, e.line_len(e.caret.line)), select));
    }

    pub fn word(&mut self, forward: bool, select: bool) {
        self.each(|e| e.word_one(forward, select));
    }

    fn word_one(&mut self, forward: bool, select: bool) {
        let chars: Vec<char> = self.lines[self.caret.line].chars().collect();
        let mut col = self.caret.col;
        if forward {
            if col >= chars.len() {
                return self.right_one(select);
            }
            while col < chars.len() && !is_word(chars[col]) {
                col += 1;
            }
            while col < chars.len() && is_word(chars[col]) {
                col += 1;
            }
        } else {
            if col == 0 {
                return self.left_one(select);
            }
            while col > 0 && !is_word(chars[col - 1]) {
                col -= 1;
            }
            while col > 0 && is_word(chars[col - 1]) {
                col -= 1;
            }
        }
        self.move_to(Pos::new(self.caret.line, col), select);
    }

    pub fn select_all(&mut self) {
        let last = self.lines.len() - 1;
        self.single();
        self.anchor = Some(Pos::default());
        self.caret = Pos::new(last, self.line_len(last));
    }

    fn word_around(&self, p: Pos) -> (Pos, Pos) {
        let p = self.clamp(p);
        let chars: Vec<char> = self.lines[p.line].chars().collect();
        let (mut a, mut b) = (p.col.min(chars.len()), p.col.min(chars.len()));
        while a > 0 && is_word(chars[a - 1]) {
            a -= 1;
        }
        while b < chars.len() && is_word(chars[b]) {
            b += 1;
        }
        (Pos::new(p.line, a), Pos::new(p.line, b))
    }

    pub fn word_at_caret(&self) -> String {
        let (a, b) = self.word_around(self.caret);
        self.line(a.line).chars().skip(a.col).take(b.col - a.col).collect()
    }

    pub fn select_word(&mut self, p: Pos) {
        let (a, b) = self.word_around(p);
        self.single();
        self.anchor = Some(a);
        self.caret = b;
    }

    pub fn toggle_caret(&mut self, p: Pos) {
        let p = self.clamp(p);
        let mut all = self.carets();
        self.whole_words = false;
        let hit = all.iter().position(|c| c.at == p || c.selection().is_some_and(|(a, b)| (a..=b).contains(&p)));
        match hit {
            Some(_) if all.len() == 1 => {}
            Some(i) => {
                all.remove(i);
                let primary = if i == 0 { all.pop() } else { Some(all.remove(0)) };
                if let Some(primary) = primary {
                    self.settle(primary, all);
                }
            }
            None if all.len() < MOST_CARETS => self.settle(Caret::new(p), all),
            None => {}
        }
    }

    pub fn add_caret_vertical(&mut self, delta: isize) -> bool {
        let p = self.primary();
        let goal = p.goal.unwrap_or_else(|| self.display_col(p.at));
        let line = p.at.line as isize + delta;
        if line < 0 || line >= self.lines.len() as isize || self.caret_count() >= MOST_CARETS {
            return false;
        }
        let at = self.pos_at_display(line as usize, goal);
        let others = self.carets();
        self.settle(Caret { at, anchor: None, goal: Some(goal) }, others);
        self.whole_words = false;
        true
    }

    fn occurrences(&self, needle: &str, whole: bool) -> Vec<(Pos, Pos)> {
        let mut found = Vec::new();
        if needle.is_empty() {
            return found;
        }
        let text = self.display_source();
        let mut starts = Vec::with_capacity(self.lines.len());
        let mut byte = 0;
        for line in &self.lines {
            starts.push(byte);
            byte += line.len() + 1;
        }
        let pos = |byte: usize| {
            let line = starts.partition_point(|s| *s <= byte) - 1;
            Pos::new(line, text[starts[line]..byte].chars().count())
        };
        let mut from = 0;
        while let Some(i) = text[from..].find(needle) {
            let (s, e) = (from + i, from + i + needle.len());
            let alone =
                !text[..s].chars().next_back().is_some_and(is_word) && !text[e..].chars().next().is_some_and(is_word);
            if alone || !whole {
                found.push((pos(s), pos(e)));
                from = e;
            } else {
                from = s + needle.chars().next().map_or(1, char::len_utf8);
            }
        }
        found
    }

    fn select_words(&mut self) -> bool {
        let primary = self.primary();
        let others = std::mem::take(&mut self.others);
        let word = |e: &Editor, c: Caret| match c.selection() {
            Some(_) => c,
            None => match e.word_around(c.at) {
                (a, b) if a == b => c,
                (a, b) => Caret { at: b, anchor: Some(a), goal: None },
            },
        };
        let others: Vec<Caret> = others.into_iter().map(|c| word(&*self, c)).collect();
        let primary = word(self, primary);
        self.settle(primary, others);
        self.whole_words = true;
        self.selection().is_some()
    }

    pub fn add_next_occurrence(&mut self) -> bool {
        let Some((a, b)) = self.selection() else { return self.select_words() };
        let whole = self.whole_words;
        let taken: Vec<(Pos, Pos)> = self.carets().iter().filter_map(Caret::selection).collect();
        let found = self.occurrences(&self.range_text(a, b), whole);
        let free = |range: &&(Pos, Pos)| !taken.contains(range);
        let next = found.iter().filter(free).find(|(start, _)| *start >= b).or_else(|| found.iter().find(free));
        let Some(&(start, end)) = next.filter(|_| self.caret_count() < MOST_CARETS) else { return false };
        let others = self.carets();
        self.settle(Caret { at: end, anchor: Some(start), goal: None }, others);
        self.whole_words = whole;
        true
    }

    pub fn select_all_occurrences(&mut self) -> bool {
        if self.selection().is_none() && !self.select_words() {
            return false;
        }
        let Some((a, b)) = self.selection() else { return false };
        let whole = self.whole_words;
        let found = self.occurrences(&self.range_text(a, b), whole);
        let mut all: Vec<Caret> =
            found.into_iter().take(MOST_CARETS).map(|(s, e)| Caret { at: e, anchor: Some(s), goal: None }).collect();
        let main = all.iter().position(|c| c.span() == (a, b));
        let primary = match main {
            Some(i) => all.remove(i),
            None => self.primary(),
        };
        self.settle(primary, all);
        self.whole_words = whole;
        true
    }

    fn char_at(&self, line: usize, col: usize) -> Option<char> {
        self.lines.get(line)?.chars().nth(col)
    }

    pub fn type_text(&mut self, text: &str) {
        let before = self.undo.len();
        let now = std::time::Instant::now();
        let chained = self.typed_depth == Some(before)
            && self.typed_at.is_some_and(|at| now.duration_since(at) < self.window)
            && self.saved_at != Some(before)
            && before > 0;
        let mut chars = text.chars();
        let single = match (chars.next(), chars.next()) {
            (Some(c), None) => Some(c),
            _ => None,
        };
        match single.filter(|_| self.options.auto_close) {
            Some(c) => self.type_char(c),
            None => self.insert(text),
        }
        if chained && self.undo.len() == before + 1 {
            self.chain_last_two();
        }
        self.typed_at = Some(now);
        self.typed_depth = Some(self.undo.len());
    }

    fn chain_last_two(&mut self) {
        let Some(new) = self.undo.pop() else { return };
        let mergeable = self.undo.last().is_some_and(|prev| {
            let plain = |c: &Change| {
                c.removed.is_empty()
                    && !c.inserted.is_empty()
                    && !c.inserted.contains('\n')
                    && !c.joined
                    && c.others_before.is_empty()
            };
            plain(prev)
                && plain(&new)
                && new.at == Self::end_of(prev.at, &prev.inserted)
                && new.caret_before == new.at
                && new.anchor_before.is_none()
        });
        if mergeable {
            if let Some(prev) = self.undo.last_mut() {
                prev.inserted.push_str(&new.inserted);
            }
            self.touch();
        } else {
            self.undo.push(new);
        }
    }

    fn type_char(&mut self, ch: char) {
        if opener_of(ch).is_some() && self.carets().iter().all(|c| self.skips(ch, c)) {
            let moved: Vec<Caret> =
                self.carets().iter().map(|c| Caret::new(Pos::new(c.at.line, c.at.col + 1))).collect();
            let mut moved = moved.into_iter();
            let primary = moved.next().unwrap_or(Caret::new(Pos::default()));
            self.settle(primary, moved.collect());
            return;
        }
        let selected = self.selection().filter(|_| pair_of(ch).is_some() && self.others.is_empty());
        self.edit_each_with(|e, c| {
            let (start, end) = c.span();
            if let Some((a, b)) = c.selection() {
                return Some(match pair_of(ch) {
                    Some(close) => (a, b, format!("{ch}{}{close}", e.range_text(a, b)), 0),
                    None => (a, b, ch.to_string(), 0),
                });
            }
            if e.skips(ch, c) {
                return Some((start, Pos::new(end.line, end.col + 1), ch.to_string(), 0));
            }
            match pair_of(ch) {
                Some(close) if e.opens_pair(ch, c.at) => Some((start, end, format!("{ch}{close}"), 1)),
                _ => Some((start, end, ch.to_string(), 0)),
            }
        });
        if let Some((a, _)) = selected {
            let end = self.caret;
            self.anchor = Some(Pos::new(a.line, a.col + 1));
            self.caret = Pos::new(end.line, end.col.saturating_sub(1));
        }
    }

    fn skips(&self, ch: char, c: &Caret) -> bool {
        if c.selection().is_some() || self.char_at(c.at.line, c.at.col) != Some(ch) {
            return false;
        }
        let Some(open) = opener_of(ch) else { return false };
        let before = self.lines[c.at.line].chars().take(c.at.col);
        if open == ch {
            return before.filter(|x| *x == ch).count() % 2 == 1;
        }
        let (mut opened, mut closed) = (0usize, 0usize);
        for x in before {
            if x == open {
                opened += 1;
            } else if x == ch {
                closed += 1;
            }
        }
        opened > closed
    }

    fn opens_pair(&self, ch: char, at: Pos) -> bool {
        let next = self.char_at(at.line, at.col);
        if !next.is_none_or(|n| n.is_whitespace() || matches!(n, ')' | ']' | '}')) {
            return false;
        }
        if ch == '"' || ch == '\'' || ch == '`' {
            let prev = at.col.checked_sub(1).and_then(|c| self.char_at(at.line, c));
            return prev.is_none_or(|p| !is_word(p) && p != ch);
        }
        true
    }

    fn touched_lines(&self) -> Vec<usize> {
        let mut touched: Vec<usize> = Vec::new();
        for c in self.carets() {
            let (a, b) = c.span();
            let last = if b.col == 0 && b.line > a.line { b.line - 1 } else { b.line };
            touched.extend(a.line..=last);
        }
        touched.sort_unstable();
        touched.dedup();
        touched
    }

    fn blocks(lines: &[usize]) -> Vec<(usize, usize)> {
        let mut blocks: Vec<(usize, usize)> = Vec::new();
        for &line in lines {
            match blocks.last_mut() {
                Some((_, bottom)) if *bottom + 1 == line => *bottom = line,
                _ => blocks.push((line, line)),
            }
        }
        blocks
    }

    fn rewrite(&mut self, top: usize, bottom: usize, new: &[String], carets: Vec<Caret>) {
        let end = Pos::new(bottom, self.line_len(bottom));
        self.replace(Pos::new(top, 0), end, &new.join("\n"));
        let mut carets = carets.into_iter();
        let primary = carets.next().unwrap_or(Caret::new(Pos::default()));
        self.settle(primary, carets.collect());
    }

    fn remap(&self, map: impl Fn(Pos) -> Pos) -> Vec<Caret> {
        self.carets().iter().map(|c| Caret { at: map(c.at), anchor: c.anchor.map(&map), goal: None }).collect()
    }

    pub fn toggle_comment(&mut self) -> bool {
        let Some(style) = comment_for(&self.rel_path) else { return false };
        let (open, close) = match style {
            Comment::Line(token) => (token, ""),
            Comment::Block(open, close) => (open, close),
        };
        let touched = self.touched_lines();
        let (Some(&top), Some(&bottom)) = (touched.first(), touched.last()) else { return false };
        let blank = |line: &str| line.trim().is_empty();
        let any_text = touched.iter().any(|&i| !blank(&self.lines[i]));
        let active: Vec<usize> = touched.iter().copied().filter(|&i| !any_text || !blank(&self.lines[i])).collect();
        let is_commented = |line: &str| {
            let t = line.trim();
            t.starts_with(open) && (close.is_empty() || (t.ends_with(close) && t.len() >= open.len() + close.len()))
        };
        let uncomment = any_text && active.iter().all(|&i| is_commented(&self.lines[i]));
        let indent = |line: &str| line.chars().take_while(|c| *c == ' ' || *c == '\t').count();
        let column = active.iter().map(|&i| indent(&self.lines[i])).min().unwrap_or(0);
        let mut lines: Vec<String> = self.lines[top..=bottom].to_vec();
        let mut shifts: Vec<(usize, usize, isize)> = Vec::new();
        for &i in &active {
            let line = &mut lines[i - top];
            if uncomment {
                let lead = indent(line);
                let at = byte_at(line, lead);
                let mut cut = open.len();
                if line[at + open.len()..].starts_with(' ') {
                    cut += 1;
                }
                line.replace_range(at..at + cut, "");
                if !close.is_empty() {
                    let body = line.trim_end();
                    let keep = body.strip_suffix(close).map_or(body.len(), str::len);
                    let keep = line[..keep].trim_end_matches(' ').len().max(at);
                    line.truncate(keep);
                }
                shifts.push((i, lead, -(cut as isize)));
            } else {
                let col = column.min(line.chars().count());
                let at = byte_at(line, col);
                let token = format!("{open} ");
                line.insert_str(at, &token);
                if !close.is_empty() {
                    if line.len() > at + token.len() {
                        line.push(' ');
                    }
                    line.push_str(close);
                }
                shifts.push((i, col, token.chars().count() as isize));
            }
        }
        let map = |p: Pos| match shifts.binary_search_by_key(&p.line, |(l, ..)| *l) {
            Ok(k) => {
                let (_, from, delta) = shifts[k];
                let col = if delta >= 0 {
                    if p.col >= from {
                        p.col + delta as usize
                    } else {
                        p.col
                    }
                } else {
                    let n = (-delta) as usize;
                    if p.col >= from + n {
                        p.col - n
                    } else if p.col > from {
                        from
                    } else {
                        p.col
                    }
                };
                Pos::new(p.line, col)
            }
            Err(_) => p,
        };
        let carets = self.remap(map);
        self.rewrite(top, bottom, &lines, carets);
        true
    }

    pub fn move_lines(&mut self, down: bool) -> bool {
        let count = self.lines.len();
        let blocks: Vec<(usize, usize)> = Self::blocks(&self.touched_lines())
            .into_iter()
            .filter(|&(a, b)| if down { b + 1 < count } else { a > 0 })
            .collect();
        let (Some(first), Some(last)) = (blocks.first(), blocks.last()) else { return false };
        let (lo, hi) = if down { (first.0, last.1 + 1) } else { (first.0 - 1, last.1) };
        let mut order: Vec<usize> = (lo..=hi).collect();
        for &(a, b) in &blocks {
            if down {
                order[a - lo..=b + 1 - lo].rotate_right(1);
            } else {
                order[a - 1 - lo..=b - lo].rotate_left(1);
            }
        }
        let mut place = vec![0usize; order.len()];
        for (new, &old) in order.iter().enumerate() {
            place[old - lo] = new + lo;
        }
        let lines: Vec<String> = order.iter().map(|&old| self.lines[old].clone()).collect();
        let carets = self.remap(|p| if (lo..=hi).contains(&p.line) { Pos::new(place[p.line - lo], p.col) } else { p });
        self.rewrite(lo, hi, &lines, carets);
        true
    }

    pub fn duplicate_lines(&mut self, down: bool) -> bool {
        let blocks = Self::blocks(&self.touched_lines());
        let (Some(first), Some(last)) = (blocks.first(), blocks.last()) else { return false };
        let (lo, hi) = (first.0, last.1);
        let mut out: Vec<String> = Vec::new();
        let mut cursor = lo;
        let mut added: Vec<(usize, usize, usize)> = Vec::new();
        let mut total = 0usize;
        for &(a, b) in &blocks {
            out.extend(self.lines[cursor..a].iter().cloned());
            out.extend(self.lines[a..=b].iter().cloned());
            out.extend(self.lines[a..=b].iter().cloned());
            added.push((a, b, total));
            total += b - a + 1;
            cursor = b + 1;
        }
        let map = |p: Pos| {
            if p.line < lo || p.line > hi {
                return p;
            }
            let line = match added.iter().find(|(a, b, _)| (*a..=*b).contains(&p.line)) {
                Some(&(a, b, before)) => p.line + before + if down { b - a + 1 } else { 0 },
                None => p.line + added.iter().filter(|(_, b, _)| *b < p.line).map(|(a, b, _)| b - a + 1).sum::<usize>(),
            };
            Pos::new(line, p.col)
        };
        let carets = self.remap(map);
        self.rewrite(lo, hi, &out, carets);
        true
    }

    pub fn delete_lines(&mut self) -> bool {
        let touched = self.touched_lines();
        let (Some(&top), Some(&bottom)) = (touched.first(), touched.last()) else { return false };
        let count = self.lines.len();
        let kept: Vec<String> =
            (top..=bottom).filter(|i| touched.binary_search(i).is_err()).map(|i| self.lines[i].clone()).collect();
        let map = |p: Pos| Pos::new(p.line - touched.partition_point(|&t| t < p.line), p.col);
        let carets: Vec<Caret> =
            self.carets().iter().map(|c| Caret { at: map(c.at), anchor: None, goal: None }).collect();
        if kept.is_empty() {
            let (from, to) = if bottom + 1 < count {
                (Pos::new(top, 0), Pos::new(bottom + 1, 0))
            } else if top > 0 {
                (Pos::new(top - 1, self.line_len(top - 1)), Pos::new(bottom, self.line_len(bottom)))
            } else {
                (Pos::new(0, 0), Pos::new(bottom, self.line_len(bottom)))
            };
            self.replace(from, to, "");
            let mut carets = carets.into_iter();
            let primary = carets.next().unwrap_or(Caret::new(Pos::default()));
            self.settle(primary, carets.collect());
        } else {
            self.rewrite(top, bottom, &kept, carets);
        }
        true
    }

    pub fn tidy(&mut self, trim: bool, final_newline: bool) -> bool {
        let last = self.lines.len() - 1;
        let add = final_newline && !self.lines[last].is_empty();
        let trimmed = |line: &str| line.trim_end_matches([' ', '\t']).len();
        let loose: Vec<usize> = if trim {
            (0..=last).filter(|&i| trimmed(&self.lines[i]) != self.lines[i].len()).collect()
        } else {
            Vec::new()
        };
        let Some(top) = loose.first().copied().or(add.then_some(last)) else { return false };
        let bottom = if add { last } else { *loose.last().unwrap_or(&top) };
        let mut lines: Vec<String> = self.lines[top..=bottom].to_vec();
        for &i in &loose {
            let line = &mut lines[i - top];
            line.truncate(trimmed(line));
        }
        if add {
            lines.push(String::new());
        }
        let carets = self.carets();
        self.rewrite(top, bottom, &lines, carets);
        true
    }

    pub fn mark_saved(&mut self) {
        self.saved_at = Some(self.undo.len());
        self.on_disk = self.display_source();
        self.dirty = false;
    }

    pub fn written_as(&mut self, unsaved: bool) {
        self.mark_saved();
        if unsaved {
            self.saved_at = None;
            self.dirty = true;
        }
    }

    pub fn base_stamp(&self) -> u64 {
        crate::backup::stamp(&self.on_disk)
    }

    pub fn read_as(&self, disk: &str) -> bool {
        self.on_disk == disk
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(e: &mut Editor, line: usize, col: usize) {
        e.move_to(Pos::new(line, col), false);
    }

    #[test]
    fn several_spans_are_replaced_as_one_undo() {
        let source = "{
  \"a\": \"^1.0.0\",
  \"b\": \"~2.1\",
  \"c\": \"3\"
}
";
        let mut e = Editor::open("package.json".into(), source);
        let span = |line: usize, col: usize, len: usize, with: &str| {
            (Pos::new(line, col), Pos::new(line, col + len), with.to_string())
        };
        e.replace_spans(&[span(3, 8, 1, "4"), span(1, 8, 6, "^1.2.0"), span(2, 8, 4, "~2.3")]);
        assert_eq!(
            e.display_source(),
            "{
  \"a\": \"^1.2.0\",
  \"b\": \"~2.3\",
  \"c\": \"4\"
}"
        );
        assert_eq!(e.caret, Pos::new(1, 14));
        assert!(e.dirty);
        assert!(e.undo());
        assert_eq!(e.text(), source);
        assert!(!e.dirty);
        assert!(!e.undo());
        e.replace_spans(&[]);
        assert_eq!(e.text(), source);
    }

    #[test]
    fn keeps_the_files_own_line_endings() {
        let e = Editor::open("a.txt".into(), "one\r\n\ttwo\r\n");
        assert_eq!(e.text(), "one\r\n\ttwo\r\n");
        assert_eq!(e.display_source(), "one\n\ttwo");
        let no_newline = Editor::open("b.txt".into(), "x\ny");
        assert_eq!(no_newline.text(), "x\ny");
        assert_eq!(Editor::open("c.txt".into(), "").text(), "");
    }

    #[test]
    fn what_someone_else_types_goes_in_and_the_caret_stays_on_its_text() {
        use crate::share::ot::TextOp;
        let before = "fn main() {\n    run();\n}";
        let mut e = Editor::open("a.rs".into(), "fn main() {\r\n    run();\r\n}\r\n");
        at(&mut e, 1, 8);
        let (rev, text) = (e.rev, e.display_source());
        assert_ne!(
            Editor::open("a.rs".into(), "x").rev,
            Editor::open("a.rs".into(), "x").rev,
            "no two editors share a mark"
        );
        assert_eq!(text, before);
        let after = "// theirs\nfn main() {\n    run();\n    stop();\n}";
        let lines = e.apply_remote(&TextOp::between(before, after));
        assert_eq!(e.display_source(), after);
        assert_eq!(e.caret, Pos::new(2, 8), "the caret is still after run(");
        assert_eq!(lines, Some((0, 4)), "from the first line touched to the last");
        assert!(e.dirty && e.rev > rev);
        assert_eq!(
            e.text(),
            "// theirs\r\nfn main() {\r\n    run();\r\n    stop();\r\n}\r\n",
            "the file keeps its line ends"
        );

        let typed_at_caret = TextOp::between(after, "// theirs\nfn main() {\n    run(now);\n    stop();\n}");
        e.apply_remote(&typed_at_caret);
        assert_eq!(e.caret, Pos::new(2, 11), "what is typed where the caret is pushes it");
        assert!(e.apply_remote(&TextOp::between("another text", "x")).is_none(), "an edit for another text is refused");
        let long: String = "line\n".repeat(4000);
        let mut big = Editor::open("big.txt".into(), &long);
        let body = big.display_source();
        let mut every_other = TextOp::default();
        for _ in 0..body.chars().count() / 2 {
            every_other.retain(1);
            every_other.insert("x");
            every_other.retain(1);
        }
        every_other.retain(body.chars().count() % 2);
        let started = std::time::Instant::now();
        assert!(big.apply_remote(&every_other).is_some());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "an edit of many parts costs the text once, not once per part"
        );
        assert_eq!(big.display_source(), every_other.apply(&body).unwrap());
        e.become_text("all new\ntext");
        assert_eq!(e.display_source(), "all new\ntext");
        assert!(e.undo());
        assert_eq!(e.display_source(), "// theirs\nfn main() {\n    run(now);\n    stop();\n}");
    }

    #[test]
    fn a_text_written_for_others_stays_not_saved_when_what_was_typed_is_not() {
        let mut e = Editor::open("a.txt".into(), "one\ntwo\n");
        at(&mut e, 0, 3);
        e.insert(" mine");
        e.written_as(true);
        assert!(e.dirty && e.read_as("one mine\ntwo"), "what is on disk is known, what was typed is still to save");
        e.written_as(false);
        assert!(!e.dirty);
    }

    #[test]
    fn what_another_program_wrote_on_the_same_line_is_a_conflict_and_elsewhere_joins() {
        let mut e = Editor::open("a.txt".into(), "first of a\nsecond of a\nthird of a\n");
        at(&mut e, 0, 0);
        e.insert("MINE");
        assert_eq!(e.take_in("theirs replaced the first line\nsecond of a\nthird of a\n"), None);
        assert_eq!(e.display_source(), "MINEfirst of a\nsecond of a\nthird of a");
        assert!(e.take_in("first of a\nsecond of a\nthird of THEIRS\n").is_some());
        assert_eq!(
            e.display_source(),
            "MINEfirst of a\nsecond of a\nthird of THEIRS
"
        );
    }

    #[test]
    fn what_another_program_wrote_joins_what_is_not_saved() {
        let mut e = Editor::open("a.txt".into(), "one\ntwo\nthree\n");
        at(&mut e, 1, 3);
        e.insert(" mine");
        assert_eq!(e.take_in("zero\none\ntwo\nthree\nfour"), Some((0, 5)));
        assert_eq!(e.display_source(), "zero\none\ntwo mine\nthree\nfour");
        assert_eq!(e.caret, Pos::new(2, 8), "the caret stays after what was typed");
        assert!(e.dirty);
        assert!(e.undo());
        assert_eq!(
            e.display_source(),
            "zero
one
two
three
four",
            "undo takes back what was typed here, not what came"
        );
        assert!(e.dirty, "the text is the file's again, but nothing here knows that for sure until it is saved");
        assert!(!e.undo());
        e.mark_saved();
        assert_eq!(e.take_in(&e.display_source()), Some((e.caret.line as u32, 0)), "nothing new on disk");
        assert!(!e.dirty);
    }

    #[test]
    fn every_line_changed_at_once_leaves_the_caret_on_its_line() {
        use crate::share::ot::TextOp;
        let before = "line 01\nline 02\nline 03\nline 04";
        let mut e = Editor::open("a.txt".into(), before);
        at(&mut e, 2, 7);
        let all = TextOp::between(before, "row 01\nrow 02\nrow 03\nrow 04");
        assert!(e.apply_remote(&all).is_some());
        assert_eq!(e.caret, Pos::new(2, 6));
        assert_eq!(e.line(2), "row 03");
    }

    #[test]
    fn an_edit_above_the_caret_leaves_it_on_its_text() {
        let mut e = Editor::open("a.rs".into(), "mod util;\n\nfn main() {\n    let m = HashMap\n}\n");
        at(&mut e, 3, 19);
        assert!(e.edit_before(Pos::new(0, 0), Pos::new(0, 0), "use std::collections::HashMap;\n\n"));
        assert_eq!(e.caret, Pos::new(5, 19));
        assert_eq!(e.line(0), "use std::collections::HashMap;");
        assert_eq!(e.line(5), "    let m = HashMap");
        assert!(!e.edit_before(Pos::new(5, 5), Pos::new(6, 0), ""), "cutting through the caret is refused");
        assert!(e.edit_before(Pos::new(5, 0), Pos::new(5, 4), ""));
        assert_eq!(e.caret, Pos::new(5, 15));
        assert!(e.undo());
        assert!(e.edit_before(Pos::new(0, 0), Pos::new(2, 0), ""));
        assert_eq!(e.caret, Pos::new(3, 19));
        assert!(e.undo() && e.undo());
        assert_eq!(e.text(), "mod util;\n\nfn main() {\n    let m = HashMap\n}\n");
    }

    fn places(e: &Editor) -> Vec<(usize, usize)> {
        let mut all: Vec<(usize, usize)> = e.carets().iter().map(|c| (c.at.line, c.at.col)).collect();
        all.sort();
        all
    }

    #[test]
    fn carets_added_below_type_together_and_undo_as_one_step() {
        let mut e = Editor::open("a.rs".into(), "let a = 1;\nlet b = 2;\nlet c = 3;");
        at(&mut e, 0, 4);
        assert!(e.add_caret_vertical(1) && e.add_caret_vertical(1));
        assert!(!e.add_caret_vertical(1), "no line below the last one");
        assert_eq!(e.caret, Pos::new(2, 4), "the newest caret is the main one");
        assert_eq!(places(&e), vec![(0, 4), (1, 4), (2, 4)]);
        e.insert("my_");
        assert_eq!(e.display_source(), "let my_a = 1;\nlet my_b = 2;\nlet my_c = 3;");
        assert_eq!(places(&e), vec![(0, 7), (1, 7), (2, 7)]);
        e.backspace();
        e.newline();
        assert_eq!(e.display_source(), "let my\na = 1;\nlet my\nb = 2;\nlet my\nc = 3;");
        assert_eq!(places(&e), vec![(1, 0), (3, 0), (5, 0)]);
        assert!(e.undo());
        assert_eq!(e.display_source(), "let mya = 1;\nlet myb = 2;\nlet myc = 3;");
        assert_eq!(places(&e), vec![(0, 6), (1, 6), (2, 6)], "the carets come back with the text");
        assert!(e.undo() && e.undo());
        assert_eq!(e.display_source(), "let a = 1;\nlet b = 2;\nlet c = 3;");
        assert!(!e.dirty);
        assert!(!e.undo());
        assert!(e.redo());
        assert_eq!(e.display_source(), "let my_a = 1;\nlet my_b = 2;\nlet my_c = 3;");
        assert_eq!(places(&e), vec![(0, 7), (1, 7), (2, 7)]);
        assert!(e.single());
        assert_eq!(e.caret_count(), 1);
        assert!(!e.single(), "already one caret");
    }

    #[test]
    fn carets_on_one_line_keep_their_places_while_typing() {
        let mut e = Editor::open("a.txt".into(), "ab ab ab\n");
        at(&mut e, 0, 2);
        e.toggle_caret(Pos::new(0, 5));
        e.toggle_caret(Pos::new(0, 8));
        e.insert("é");
        assert_eq!(e.display_source(), "abé abé abé");
        assert_eq!(places(&e), vec![(0, 3), (0, 7), (0, 11)]);
        e.left(true);
        e.left(true);
        assert_eq!(e.selected_text(), "bé\nbé\nbé");
        e.delete_selected();
        assert_eq!(e.display_source(), "a a a");
        e.paste("1\n2\n3\n");
        assert_eq!(e.display_source(), "a1 a2 a3", "one line of what was copied for each caret");
        e.paste("xy");
        assert_eq!(e.display_source(), "a1xy a2xy a3xy");
        e.end(false);
        assert_eq!(places(&e), vec![(0, 14)], "carets that meet become one");
    }

    #[test]
    fn alt_click_adds_and_takes_away_carets() {
        let mut e = Editor::open("a.txt".into(), "one\ntwo\nthree");
        at(&mut e, 0, 1);
        e.toggle_caret(Pos::new(0, 1));
        assert_eq!(e.caret_count(), 1, "the only caret stays");
        e.toggle_caret(Pos::new(2, 3));
        assert_eq!(e.caret, Pos::new(2, 3));
        e.toggle_caret(Pos::new(1, 0));
        assert_eq!(places(&e), vec![(0, 1), (1, 0), (2, 3)]);
        e.toggle_caret(Pos::new(1, 0));
        assert_eq!(places(&e), vec![(0, 1), (2, 3)]);
        e.right(true);
        assert_eq!(e.selected_text(), "n\ne");
        e.toggle_caret(Pos::new(0, 2));
        assert_eq!(places(&e), vec![(2, 4)], "a click inside a selection takes its caret away");
        e.vertical(-1, false);
        e.toggle_caret(Pos::new(2, 0));
        e.backspace();
        assert_eq!(e.display_source(), "one\ntwthree");
        assert_eq!(places(&e), vec![(1, 2)], "two carets that meet become one");
        e.move_to(Pos::new(0, 0), false);
        e.toggle_caret(Pos::new(1, 0));
        e.vertical(1, true);
        assert_eq!(places(&e), vec![(1, 0)], "a selection that reaches another caret takes it in");
        e.insert("_");
        assert_eq!(e.display_source(), "_twthree");
    }

    #[test]
    fn next_occurrence_selects_the_word_then_finds_it_again() {
        let mut e = Editor::open("a.rs".into(), "let value = values(value);\nprint(value);\n");
        at(&mut e, 1, 8);
        assert!(e.add_next_occurrence());
        assert_eq!(e.selected_text(), "value");
        assert_eq!(e.caret_count(), 1);
        assert!(e.add_next_occurrence());
        assert_eq!(e.caret_count(), 2, "after the end of the file it starts again at the top");
        assert_eq!(e.selection(), Some((Pos::new(0, 4), Pos::new(0, 9))));
        assert!(e.add_next_occurrence());
        assert_eq!(e.selection(), Some((Pos::new(0, 19), Pos::new(0, 24))), "values is another word");
        assert!(!e.add_next_occurrence(), "every one is taken");
        e.insert("v");
        assert_eq!(e.display_source(), "let v = values(v);\nprint(v);");
        assert!(e.undo());
        assert_eq!(e.caret_count(), 3);
        e.single();
        at(&mut e, 0, 4);
        e.move_to(Pos::new(0, 7), true);
        assert!(e.select_all_occurrences());
        assert_eq!(e.caret_count(), 4, "a selection made by hand is found inside other words too");
        assert_eq!(e.selection(), Some((Pos::new(0, 4), Pos::new(0, 7))), "the main caret stays where it was");
        e.insert("V");
        assert_eq!(e.display_source(), "let Vue = Vues(Vue);\nprint(Vue);");
        let mut words = Editor::open("b.txt".into(), "x xx x\n");
        assert!(words.select_all_occurrences());
        assert_eq!(words.caret_count(), 2);
    }

    #[test]
    fn someone_elses_edit_moves_every_caret() {
        use crate::share::ot::TextOp;
        let before = "a\nb\nc";
        let mut e = Editor::open("a.txt".into(), before);
        at(&mut e, 0, 1);
        e.add_caret_vertical(1);
        e.add_caret_vertical(1);
        e.apply_remote(&TextOp::between(before, "zz\na\nb\nc"));
        assert_eq!(places(&e), vec![(1, 1), (2, 1), (3, 1)]);
        e.insert("!");
        assert_eq!(e.display_source(), "zz\na!\nb!\nc!");
    }

    #[test]
    fn every_line_keeps_its_own_end_and_new_lines_get_the_one_most_have() {
        for mixed in ["a\nb\nc\r\nd\n", "a\r\nb\r\nc\nd\r\n", "one line", "\u{feff}a\r\nb\n"] {
            assert_eq!(Editor::open("a".into(), mixed).text(), mixed);
        }
        let mut e = Editor::open("a".into(), "\u{feff}a\r\nb\r\nc\nd\r\n");
        assert_eq!(e.display_source(), "a\nb\nc\nd", "the mark at the start of the file is not text");
        at(&mut e, 0, 0);
        e.insert("X");
        at(&mut e, 2, 1);
        e.insert("\nnew");
        assert_eq!(e.text(), "\u{feff}Xa\r\nb\r\nc\r\nnew\nd\r\n");
        at(&mut e, 1, 1);
        e.move_to(Pos::new(2, 0), true);
        e.insert("");
        assert_eq!(e.text(), "\u{feff}Xa\r\nbc\r\nnew\nd\r\n", "two lines joined end as the second did");
    }

    #[test]
    fn replacing_every_place_is_one_step_of_undo() {
        let mut e = Editor::open("a".into(), "one two\nthree\ntwo two\n");
        at(&mut e, 1, 2);
        let places =
            [(Pos::new(0, 4), Pos::new(0, 7)), (Pos::new(2, 0), Pos::new(2, 3)), (Pos::new(2, 4), Pos::new(2, 7))];
        e.replace_each(&places, "2");
        assert_eq!(e.display_source(), "one 2\nthree\n2 2");
        assert_eq!(e.caret, Pos::new(1, 2));
        assert!(e.undo());
        assert_eq!(e.display_source(), "one two\nthree\ntwo two");
        assert!(!e.undo());
    }

    #[test]
    fn typing_and_undo() {
        let mut e = Editor::open("a.rs".into(), "fn main() {\n}\n");
        at(&mut e, 0, 11);
        e.newline();
        e.insert("    let x = 1;");
        assert_eq!(e.text(), "fn main() {\n    let x = 1;\n}\n");
        assert!(e.dirty);
        assert_eq!(e.caret, Pos::new(1, 14));
        e.backspace();
        assert_eq!(e.text(), "fn main() {\n    let x = 1\n}\n");
        assert!(e.undo());
        assert!(e.undo());
        assert!(e.undo());
        assert_eq!(e.text(), "fn main() {\n}\n");
        assert_eq!(e.caret, Pos::new(0, 11));
        assert!(!e.undo());
        assert!(!e.dirty, "undone back to what was read");
        assert!(e.redo());
        assert!(e.redo());
        assert_eq!(e.text(), "fn main() {\n    let x = 1;\n}\n");
        e.mark_saved();
        assert!(!e.dirty);
        assert!(e.undo());
        assert!(e.dirty, "one step before what was saved");
        e.insert("y");
        assert!(e.undo());
        assert!(e.redo());
        assert!(e.dirty, "the saved text cannot be reached again");
    }

    #[test]
    fn newline_keeps_indentation_and_joins_come_back() {
        let mut e = Editor::open("a.py".into(), "def f():\n    return 1\n");
        at(&mut e, 1, 12);
        e.newline();
        assert_eq!(e.caret, Pos::new(2, 4));
        e.insert("pass");
        assert_eq!(e.text(), "def f():\n    return 1\n    pass\n");
        at(&mut e, 2, 0);
        e.backspace();
        assert_eq!(e.text(), "def f():\n    return 1    pass\n");
        at(&mut e, 0, 8);
        e.delete();
        assert_eq!(e.text(), "def f():    return 1    pass\n");
    }

    #[test]
    fn selection_is_replaced() {
        let mut e = Editor::open("a.ts".into(), "const a = 1\nconst b = 2\nconst c = 3\n");
        at(&mut e, 0, 6);
        e.move_to(Pos::new(2, 6), true);
        assert_eq!(e.selected_text(), "a = 1\nconst b = 2\nconst ");
        e.insert("z");
        assert_eq!(e.text(), "const zc = 3\n");
        assert!(e.undo());
        assert_eq!(e.text(), "const a = 1\nconst b = 2\nconst c = 3\n");
        assert_eq!(e.selection(), Some((Pos::new(0, 6), Pos::new(2, 6))));
        at(&mut e, 1, 0);
        e.insert("x\r\ny\n");
        assert_eq!(e.text(), "const a = 1\nx\ny\nconst b = 2\nconst c = 3\n");
        assert_eq!(e.caret, Pos::new(3, 0));
    }

    #[test]
    fn tabs_and_display_columns() {
        let mut e = Editor::open("Makefile".into(), "all:\n\techo hi\n");
        assert_eq!(e.display_col(Pos::new(1, 1)), 4, "a tab reaches the next tab stop");
        assert_eq!(e.display_col(Pos::new(1, 3)), 6);
        assert_eq!(e.pos_at_display(1, 5), Pos::new(1, 2));
        assert_eq!(e.pos_at_display(1, 1), Pos::new(1, 0));
        assert_eq!(e.pos_at_display(1, 3), Pos::new(1, 1));
        assert_eq!(e.pos_at_display(1, 99), Pos::new(1, 8));
        at(&mut e, 1, 0);
        e.tab();
        assert_eq!(e.text(), "all:\n\t\techo hi\n");
        let mut s = Editor::open("a.ts".into(), "if (x) {\n  y()\n}\n");
        at(&mut s, 1, 5);
        s.tab();
        assert_eq!(s.text(), "if (x) {\n  y() \n}\n", "from column 5 to the next multiple of 2");
    }

    #[test]
    fn up_and_down_go_by_the_rows_of_a_wrapped_line() {
        let mut e = Editor::open("a.txt".into(), &format!("ab\n\t{}\ncd\n", "x".repeat(400)));
        let (text, starts, _) = canvas_core::scan::normalise(&e.display_source());
        let rows = canvas_core::Wrap::of(&text, &starts, 160).expect("the long line wraps");
        at(&mut e, 1, 1);
        e.vertical_in(1, false, Some(&rows));
        assert_eq!(e.caret, Pos::new(1, 157), "the next row of the same line, under the caret (a tab is 4 columns)");
        e.vertical_in(1, true, Some(&rows));
        assert_eq!(e.selection(), Some((Pos::new(1, 157), Pos::new(1, 311))));
        e.vertical_in(5, false, Some(&rows));
        assert_eq!(e.caret, Pos::new(2, 2), "past the rows of the line, the next line");
        e.vertical_in(-1, false, Some(&rows));
        assert_eq!(e.caret, Pos::new(1, 311), "back up to the last row, under the same place");
        e.vertical_in(-1, false, None);
        assert_eq!(e.caret.line, 0, "without rows a line is one step");
    }

    #[test]
    fn moving_around() {
        let mut e = Editor::open("a.rs".into(), "    let value = other_name;\nx");
        at(&mut e, 0, 27);
        e.vertical(1, false);
        assert_eq!(e.caret, Pos::new(1, 1), "clamped to the shorter line");
        e.vertical(-1, false);
        assert_eq!(e.caret, Pos::new(0, 27), "and back to the column it came from");
        e.home(false);
        assert_eq!(e.caret.col, 4);
        e.home(false);
        assert_eq!(e.caret.col, 0);
        e.word(true, false);
        assert_eq!(e.caret.col, 7);
        e.word(true, true);
        assert_eq!(e.selected_text(), " value");
        e.end(false);
        e.word(false, false);
        assert_eq!(e.caret.col, 16);
        e.select_word(Pos::new(0, 9));
        assert_eq!(e.selected_text(), "value");
        e.select_all();
        assert_eq!(e.selected_text(), "    let value = other_name;\nx");
        e.right(false);
        assert_eq!(e.caret, Pos::new(1, 1));
        e.right(false);
        assert_eq!(e.caret, Pos::new(1, 1), "the end of the text is the end");
    }

    fn select_lines(e: &mut Editor, from: Pos, to: Pos) {
        at(e, from.line, from.col);
        e.move_to(to, true);
    }

    #[test]
    fn tab_indents_every_selected_line_and_shift_tab_undoes_it() {
        let src = "fn a() {\n    x();\n    y();\n}\n";
        let mut e = Editor::open("a.rs".into(), src);
        select_lines(&mut e, Pos::new(0, 3), Pos::new(2, 2));
        e.tab();
        assert_eq!(e.text(), "    fn a() {\n        x();\n        y();\n}\n");
        assert_eq!(e.selection(), Some((Pos::new(0, 7), Pos::new(2, 6))));
        e.outdent();
        assert_eq!(e.text(), src);
        assert_eq!(e.selection(), Some((Pos::new(0, 3), Pos::new(2, 2))));
    }

    #[test]
    fn reversed_selection_keeps_its_direction() {
        let src = "a\nb\nc\n";
        let mut e = Editor::open("a.txt".into(), src);
        select_lines(&mut e, Pos::new(2, 1), Pos::new(0, 0));
        e.tab();
        assert_eq!(e.text(), "    a\n    b\n    c\n");
        assert_eq!(e.caret, Pos::new(0, 0));
        assert_eq!(e.anchor, Some(Pos::new(2, 5)));
        e.outdent();
        assert_eq!(e.text(), src);
    }

    #[test]
    fn tab_indented_files_indent_with_tabs() {
        let src = "\tone\n\ttwo\n";
        let mut e = Editor::open("a.go".into(), src);
        select_lines(&mut e, Pos::new(0, 1), Pos::new(1, 2));
        e.tab();
        assert_eq!(e.text(), "\t\tone\n\t\ttwo\n");
        e.outdent();
        assert_eq!(e.text(), src);
    }

    #[test]
    fn tab_over_several_lines_is_one_undo_step() {
        let src = "a\nb\nc\n";
        let mut e = Editor::open("a.txt".into(), src);
        select_lines(&mut e, Pos::new(0, 0), Pos::new(2, 1));
        e.tab();
        assert!(e.undo());
        assert_eq!(e.text(), src);
        assert!(!e.dirty);
    }

    #[test]
    fn tab_inside_one_line_still_replaces_the_selection() {
        let mut e = Editor::open("a.txt".into(), "hello\n");
        select_lines(&mut e, Pos::new(0, 1), Pos::new(0, 3));
        e.tab();
        assert_eq!(e.text(), format!("h{}lo\n", " ".repeat(TAB_WIDTH - 1)));
    }

    #[test]
    fn shift_tab_without_a_selection_outdents_the_line() {
        let mut e = Editor::open("a.txt".into(), "    a\n    b\n");
        at(&mut e, 0, 6);
        e.outdent();
        assert_eq!(e.text(), "a\n    b\n");
        assert_eq!(e.caret, Pos::new(0, 1));
    }

    #[test]
    fn undo_in_a_crlf_file_keeps_the_endings_and_the_saved_state() {
        let src = "one\r\ntwo\r\nthree\r\n";
        let mut e = Editor::open("a.txt".into(), src);
        at(&mut e, 0, 3);
        e.delete();
        e.delete();
        assert_eq!(e.text(), "onewo\r\nthree\r\n");
        e.insert("\n");
        assert!(e.undo());
        assert!(e.undo());
        assert!(e.undo());
        assert_eq!(e.text(), src);
        assert!(!e.dirty);
        assert!(e.redo());
        assert!(e.redo());
        assert!(e.redo());
        assert_eq!(e.text(), "one\r\nwo\r\nthree\r\n");
    }

    #[test]
    fn undo_of_a_mixed_file_restores_each_line_ending() {
        let src = "a\r\nb\nc\r\n";
        let mut e = Editor::open("a.txt".into(), src);
        at(&mut e, 0, 1);
        e.move_to(Pos::new(2, 0), true);
        e.delete_selected();
        assert!(e.undo());
        assert_eq!(e.text(), src);
    }

    #[test]
    fn an_additional_edit_on_the_caret_line_is_applied_and_the_caret_follows() {
        let mut e = Editor::open("a.ts".into(), "import x;\nfoo(bar)\n");
        at(&mut e, 1, 7);
        assert!(e.edit_before(Pos::new(1, 0), Pos::new(1, 0), "await "));
        assert_eq!(e.line(1), "await foo(bar)");
        assert_eq!(e.caret, Pos::new(1, 13));
        assert!(e.edit_before(Pos::new(0, 0), Pos::new(0, 0), "// hi\n"));
        assert_eq!(e.caret, Pos::new(2, 13));
        assert!(e.edit_before(Pos::new(2, 14), Pos::new(2, 14), ";"));
        assert_eq!(e.caret, Pos::new(2, 13));
        assert_eq!(e.text(), "// hi\nimport x;\nawait foo(bar);\n");
    }

    fn typed(e: &mut Editor, text: &str) {
        for c in text.chars() {
            e.type_text(&c.to_string());
        }
    }

    fn select(e: &mut Editor, from: (usize, usize), to: (usize, usize)) {
        e.move_to(Pos::new(from.0, from.1), false);
        e.move_to(Pos::new(to.0, to.1), true);
    }

    #[test]
    fn a_file_comes_back_byte_identical_with_or_without_a_final_newline() {
        for source in ["a\nb\n", "a\nb", "a\r\nb\r\n", "a\r\nb", "\u{feff}a\nb\n", "", "\n", "a\n\n", "a\r\n"] {
            let mut e = Editor::open("a.txt".into(), source);
            assert_eq!(e.text(), source, "{source:?}");
            assert!(!e.dirty);
            e.insert("x");
            e.undo();
            assert_eq!(e.text(), source, "{source:?} after an edit and undo");
        }
    }

    #[test]
    fn the_final_newline_is_text_the_caret_can_reach_and_delete() {
        let mut e = Editor::open("a.txt".into(), "ab\n");
        e.move_to(Pos::new(1, 0), false);
        e.backspace();
        assert_eq!(e.text(), "ab");
        e.insert("\n");
        assert_eq!(e.text(), "ab\n");
        e.move_to(Pos::new(1, 0), false);
        e.insert("c");
        assert_eq!(e.text(), "ab\nc");
        assert_eq!(e.display_source(), "ab\nc");
    }

    #[test]
    fn the_shared_body_does_not_include_the_final_newline() {
        let e = Editor::open("a.txt".into(), "ab\ncd\n");
        assert_eq!(e.display_source(), "ab\ncd");
        let e = Editor::open("a.txt".into(), "ab\ncd");
        assert_eq!(e.display_source(), "ab\ncd");
    }

    #[test]
    fn toggling_a_comment_marks_and_unmarks_every_touched_line() {
        let mut e = Editor::open("a.rs".into(), "fn a() {\n    x();\n\n    y();\n}\n");
        select(&mut e, (1, 2), (3, 6));
        assert!(e.toggle_comment());
        assert_eq!(e.text(), "fn a() {\n    // x();\n\n    // y();\n}\n");
        assert!(e.toggle_comment());
        assert_eq!(e.text(), "fn a() {\n    x();\n\n    y();\n}\n");
        assert!(e.undo());
        assert_eq!(e.text(), "fn a() {\n    // x();\n\n    // y();\n}\n");
    }

    #[test]
    fn a_mixed_selection_gets_commented_before_it_gets_uncommented() {
        let mut e = Editor::open("a.py".into(), "# a\nb\n");
        select(&mut e, (0, 0), (1, 1));
        assert!(e.toggle_comment());
        assert_eq!(e.text(), "# # a\n# b\n");
    }

    #[test]
    fn the_comment_token_follows_the_language() {
        let mut e = Editor::open("a.py".into(), "x = 1");
        assert!(e.toggle_comment());
        assert_eq!(e.text(), "# x = 1");
        let mut e = Editor::open("a.sql".into(), "select 1");
        assert!(e.toggle_comment());
        assert_eq!(e.text(), "-- select 1");
        let mut e = Editor::open("a.html".into(), "<p>x</p>");
        assert!(e.toggle_comment());
        assert_eq!(e.text(), "<!-- <p>x</p> -->");
        assert!(e.toggle_comment());
        assert_eq!(e.text(), "<p>x</p>");
    }

    #[test]
    fn every_caret_comments_its_own_line() {
        let mut e = Editor::open("a.rs".into(), "a\nb\nc");
        at(&mut e, 0, 1);
        assert!(e.add_caret_vertical(1) && e.add_caret_vertical(1));
        assert!(e.toggle_comment());
        assert_eq!(e.text(), "// a\n// b\n// c");
        assert!(e.undo());
        assert_eq!(e.text(), "a\nb\nc");
    }

    #[test]
    fn moving_lines_swaps_them_with_their_neighbour_and_keeps_the_selection() {
        let mut e = Editor::open("a.txt".into(), "one\ntwo\nthree\nfour");
        select(&mut e, (1, 1), (2, 2));
        assert!(e.move_lines(false));
        assert_eq!(e.text(), "two\nthree\none\nfour");
        assert_eq!(e.selected_text(), "wo\nth");
        assert!(e.move_lines(true));
        assert_eq!(e.text(), "one\ntwo\nthree\nfour");
        assert!(e.undo() && e.undo());
        assert_eq!(e.text(), "one\ntwo\nthree\nfour");
    }

    #[test]
    fn moving_lines_stops_at_the_edges_and_can_use_the_empty_last_line_like_any_other() {
        let mut e = Editor::open("a.txt".into(), "one\ntwo\n");
        at(&mut e, 0, 0);
        assert!(!e.move_lines(false));
        at(&mut e, 2, 0);
        assert!(!e.move_lines(true));
        at(&mut e, 1, 0);
        assert!(e.move_lines(true));
        assert_eq!(e.text(), "one\n\ntwo");
    }

    #[test]
    fn moving_lines_with_several_carets_moves_each_line() {
        let mut e = Editor::open("a.txt".into(), "a\nb\nc\nd");
        at(&mut e, 1, 0);
        e.toggle_caret(Pos::new(3, 0));
        assert!(e.move_lines(false));
        assert_eq!(e.text(), "b\na\nd\nc");
    }

    #[test]
    fn duplicating_lines_copies_them_up_or_down() {
        let mut e = Editor::open("a.txt".into(), "one\ntwo\nthree");
        select(&mut e, (0, 1), (1, 1));
        assert!(e.duplicate_lines(true));
        assert_eq!(e.text(), "one\ntwo\none\ntwo\nthree");
        assert!(e.undo());
        assert_eq!(e.text(), "one\ntwo\nthree");
        assert!(e.duplicate_lines(false));
        assert_eq!(e.text(), "one\ntwo\none\ntwo\nthree");
    }

    #[test]
    fn duplicating_the_last_line_without_a_final_newline_keeps_that_shape() {
        let mut e = Editor::open("a.txt".into(), "a\nb");
        at(&mut e, 1, 0);
        assert!(e.duplicate_lines(true));
        assert_eq!(e.text(), "a\nb\nb");
    }

    #[test]
    fn duplicating_with_several_carets_copies_each_line() {
        let mut e = Editor::open("a.txt".into(), "a\nb\nc");
        at(&mut e, 0, 0);
        e.toggle_caret(Pos::new(2, 0));
        assert!(e.duplicate_lines(true));
        assert_eq!(e.text(), "a\na\nb\nc\nc");
    }

    #[test]
    fn deleting_lines_removes_every_touched_line() {
        let mut e = Editor::open("a.txt".into(), "one\ntwo\nthree\nfour\n");
        select(&mut e, (1, 1), (2, 1));
        assert!(e.delete_lines());
        assert_eq!(e.text(), "one\nfour\n");
        assert_eq!(e.caret, Pos::new(1, 1));
        assert!(e.undo());
        assert_eq!(e.text(), "one\ntwo\nthree\nfour\n");
    }

    #[test]
    fn deleting_the_last_line_takes_its_line_break_before_it() {
        let mut e = Editor::open("a.txt".into(), "a\nb");
        at(&mut e, 1, 1);
        assert!(e.delete_lines());
        assert_eq!(e.text(), "a");
        let mut e = Editor::open("a.txt".into(), "only");
        assert!(e.delete_lines());
        assert_eq!(e.text(), "");
    }

    #[test]
    fn deleting_lines_with_several_carets_removes_each_line_once() {
        let mut e = Editor::open("a.txt".into(), "a\nb\nc\nd");
        at(&mut e, 0, 0);
        e.toggle_caret(Pos::new(2, 0));
        e.toggle_caret(Pos::new(2, 1));
        assert!(e.delete_lines());
        assert_eq!(e.text(), "b\nd");
    }

    #[test]
    fn an_opener_brings_its_closer_when_the_next_character_allows_it() {
        let mut e = Editor::open("a.rs".into(), "");
        typed(&mut e, "f(");
        assert_eq!(e.text(), "f()");
        assert_eq!(e.caret, Pos::new(0, 2));
        let mut e = Editor::open("a.rs".into(), "x");
        at(&mut e, 0, 0);
        e.type_text("(");
        assert_eq!(e.text(), "(x", "no closer before a word");
        let mut e = Editor::open("a.rs".into(), "[]");
        at(&mut e, 0, 1);
        e.type_text("{");
        assert_eq!(e.text(), "[{}]");
        for (open, shut) in [("\"", "\""), ("`", "`"), ("[", "]"), ("{", "}")] {
            let mut e = Editor::open("a.rs".into(), "");
            e.type_text(open);
            assert_eq!(e.text(), format!("{open}{shut}"));
        }
    }

    #[test]
    fn typing_the_closer_over_an_inserted_one_skips_it() {
        let mut e = Editor::open("a.rs".into(), "");
        typed(&mut e, "f(a)");
        assert_eq!(e.text(), "f(a)");
        assert_eq!(e.caret, Pos::new(0, 4));
        let mut e = Editor::open("a.rs".into(), "");
        typed(&mut e, "\"hi\"");
        assert_eq!(e.text(), "\"hi\"");
    }

    #[test]
    fn a_quote_after_a_word_is_an_apostrophe_not_a_pair() {
        let mut e = Editor::open("a.txt".into(), "");
        typed(&mut e, "don'");
        assert_eq!(e.text(), "don'");
    }

    #[test]
    fn backspace_between_a_pair_deletes_both() {
        let mut e = Editor::open("a.rs".into(), "");
        e.type_text("(");
        e.backspace();
        assert_eq!(e.text(), "");
        let mut e = Editor::open("a.rs".into(), "(x)");
        at(&mut e, 0, 1);
        e.backspace();
        assert_eq!(e.text(), "x)");
    }

    #[test]
    fn an_opener_over_a_selection_surrounds_it() {
        let mut e = Editor::open("a.rs".into(), "hello world");
        select(&mut e, (0, 6), (0, 11));
        e.type_text("(");
        assert_eq!(e.text(), "hello (world)");
        assert_eq!(e.selected_text(), "world");
        e.type_text("\"");
        assert_eq!(e.text(), "hello (\"world\")");
        assert!(e.undo() && e.undo());
        assert_eq!(e.text(), "hello world");
    }

    #[test]
    fn every_caret_closes_its_own_pair() {
        let mut e = Editor::open("a.rs".into(), "\n\n");
        at(&mut e, 0, 0);
        assert!(e.add_caret_vertical(1));
        e.type_text("(");
        assert_eq!(e.text(), "()\n()\n");
        assert!(e.undo());
        assert_eq!(e.text(), "\n\n");
    }

    #[test]
    fn with_auto_close_off_nothing_is_added_or_skipped() {
        let mut e = Editor::open("a.rs".into(), "");
        e.options.auto_close = false;
        typed(&mut e, "f()");
        assert_eq!(e.text(), "f()");
        e.backspace();
        assert_eq!(e.text(), "f(");
        let mut e = Editor::open("a.rs".into(), "hello");
        e.options.auto_close = false;
        select(&mut e, (0, 0), (0, 5));
        e.type_text("(");
        assert_eq!(e.text(), "(");
    }

    #[test]
    fn typing_in_one_go_is_one_undo_step_and_a_pause_or_a_jump_breaks_it() {
        let mut e = Editor::open("a.txt".into(), "");
        e.window = std::time::Duration::from_secs(3600);
        typed(&mut e, "hello");
        assert!(e.undo());
        assert_eq!(e.text(), "");
        assert!(!e.undo());
        assert!(e.redo());
        assert_eq!(e.text(), "hello");

        let mut e = Editor::open("a.txt".into(), "ab");
        e.window = std::time::Duration::from_secs(3600);
        typed(&mut e, "x");
        e.move_to(Pos::new(0, 0), false);
        typed(&mut e, "y");
        assert_eq!(e.text(), "yxab");
        assert!(e.undo());
        assert_eq!(e.text(), "xab");

        let mut e = Editor::open("a.txt".into(), "");
        e.window = std::time::Duration::ZERO;
        typed(&mut e, "ab");
        assert!(e.undo());
        assert_eq!(e.text(), "a");
    }

    #[test]
    fn typing_on_another_line_or_after_a_newline_starts_a_new_step() {
        let mut e = Editor::open("a.txt".into(), "");
        e.window = std::time::Duration::from_secs(3600);
        typed(&mut e, "ab");
        e.insert("\n");
        typed(&mut e, "cd");
        assert!(e.undo());
        assert_eq!(e.text(), "ab\n");
        assert!(e.undo());
        assert_eq!(e.text(), "ab");
    }

    #[test]
    fn tidying_for_save_trims_and_ends_the_file_only_when_asked() {
        let mut e = Editor::open("a.txt".into(), "a  \nb\t\nc");
        assert!(!e.tidy(false, false));
        assert!(e.tidy(true, true));
        assert_eq!(e.text(), "a\nb\nc\n");
        assert!(!e.tidy(true, true));
        let mut e = Editor::open("a.txt".into(), "a \r\nb");
        assert!(e.tidy(true, true));
        assert_eq!(e.text(), "a\r\nb\r\n");
        assert!(e.undo());
        assert_eq!(e.text(), "a \r\nb");
    }

    #[test]
    fn the_indent_follows_the_settings_unless_the_file_already_uses_tabs() {
        let mut e = Editor::open("a.txt".into(), "x");
        e.options.tab_size = 2;
        at(&mut e, 0, 0);
        e.tab();
        assert_eq!(e.text(), "  x");
        let mut e = Editor::open("a.txt".into(), "x");
        e.options.insert_spaces = false;
        at(&mut e, 0, 0);
        e.tab();
        assert_eq!(e.text(), "\tx");
        let mut e = Editor::open("a.txt".into(), "\ty\nx");
        at(&mut e, 1, 0);
        e.tab();
        assert_eq!(e.text(), "\ty\n\tx");
    }
}
