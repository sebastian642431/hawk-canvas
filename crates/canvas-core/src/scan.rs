use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use rayon::prelude::*;

use crate::syntax::{self, Analysis, Lang, Tokens, CHUNK_LINES};
use crate::TAB_WIDTH;

#[derive(Clone, Debug)]
pub struct ScanOptions {
    pub max_file_bytes: u64,
    pub max_lines: usize,
    pub max_files: usize,
    pub skip_dirs: Vec<String>,
    pub skip_files: Vec<String>,
    pub cache: Option<PathBuf>,
    pub reuse: bool,
    pub only: bool,
    pub extra: Vec<String>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            max_file_bytes: 1024 * 1024,
            max_lines: 100_000,
            max_files: 2_000_000,
            skip_dirs: [".git", "node_modules", "target", ".next", "dist", "build", "__pycache__", ".venv", "venv"]
                .into_iter()
                .map(String::from)
                .collect(),
            skip_files: [
                "pnpm-lock.yaml",
                "package-lock.json",
                "yarn.lock",
                "bun.lockb",
                "Cargo.lock",
                "poetry.lock",
                "composer.lock",
                "Gemfile.lock",
                "go.sum",
                "uv.lock",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            cache: None,
            reuse: true,
            only: false,
            extra: Vec::new(),
        }
    }
}

#[derive(Default, Debug)]
pub struct ScanProgress {
    pub discovered: AtomicUsize,
    pub loaded: AtomicUsize,
}

struct Loaded {
    text: String,
    line_starts: Vec<u32>,
}

static LOADED_BYTES: AtomicUsize = AtomicUsize::new(0);
static CLOCK: AtomicU32 = AtomicU32::new(1);
static SERIAL: AtomicU64 = AtomicU64::new(1);

pub fn loaded_text_bytes() -> usize {
    LOADED_BYTES.load(Ordering::Relaxed)
}

pub struct Text(Loaded);

impl Text {
    pub fn bytes(&self) -> usize {
        self.0.bytes()
    }
}

#[derive(Clone, Debug)]
pub struct WarmJob {
    pub index: usize,
    pub serial: u64,
    pub path: PathBuf,
    pub lines: u32,
    pub bytes: u64,
}

impl WarmJob {
    pub fn read(&self) -> Text {
        Text(read_loaded(Some(&self.path), self.lines, self.bytes))
    }
}

fn read_loaded(path: Option<&Path>, lines: u32, size: u64) -> Loaded {
    let most = size.max(1 << 20).saturating_mul(4);
    let raw = path.and_then(|path| read_bounded(path, size, most).ok());
    let (text, line_starts, _) = normalise_owned(into_text(raw.unwrap_or_default()));
    Loaded::new(text, line_starts).with_lines(lines as usize)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Held {
    pub used: u32,
    pub index: u32,
    pub bytes: usize,
    pub serial: u64,
}

pub fn pick_victims(mut held: Vec<Held>, keep: usize) -> Vec<Held> {
    let mut total: usize = held.iter().map(|h| h.bytes).sum();
    if total <= keep {
        return Vec::new();
    }
    held.sort_unstable();
    let mut going = 0;
    for h in &held {
        if total <= keep / 4 * 3 {
            break;
        }
        total -= h.bytes;
        going += 1;
    }
    held.truncate(going);
    held
}

pub struct Gone {
    index: u32,
    serial: u64,
    filters: bool,
    text: Loaded,
}

pub struct Filters {
    index: u32,
    serial: u64,
    idents: Box<[u64]>,
    threes: Box<[u64]>,
}

impl Gone {
    pub fn bytes(&self) -> usize {
        self.text.bytes()
    }

    pub fn finish(self) -> Option<Filters> {
        let Gone { index, serial, filters, text } = self;
        filters.then(|| {
            let (idents, threes) = crate::scan::filters(&text.text);
            Filters { index, serial, idents, threes }
        })
    }
}

impl Loaded {
    fn new(text: String, line_starts: Vec<u32>) -> Loaded {
        let loaded = Loaded { text, line_starts };
        LOADED_BYTES.fetch_add(loaded.bytes(), Ordering::Relaxed);
        loaded
    }

    fn bytes(&self) -> usize {
        self.text.capacity() + self.line_starts.capacity() * 4
    }

    fn with_lines(mut self, lines: usize) -> Loaded {
        if self.line_starts.len() == lines {
            return self;
        }
        let before = self.bytes();
        if self.line_starts.len() > lines {
            self.text.truncate(self.line_starts[lines] as usize - 1);
            self.line_starts.truncate(lines);
        }
        while self.line_starts.len() < lines {
            self.text.push('\n');
            self.line_starts.push(self.text.len() as u32);
        }
        LOADED_BYTES.fetch_add(self.bytes(), Ordering::Relaxed);
        LOADED_BYTES.fetch_sub(before, Ordering::Relaxed);
        self
    }
}

impl Drop for Loaded {
    fn drop(&mut self) {
        LOADED_BYTES.fetch_sub(self.bytes(), Ordering::Relaxed);
    }
}

pub struct SourceFile {
    pub rel_path: String,
    pub name: String,
    pub lang: Lang,
    loaded: OnceLock<Loaded>,
    pub(crate) root: Option<Arc<Path>>,
    lines: u32,
    used: AtomicU32,
    pub(crate) idents: Box<[u64]>,
    pub(crate) threes: Box<[u64]>,
    pub(crate) names: Box<str>,
    pub(crate) name_at: Box<[u32]>,
    pub(crate) implemented: Box<[(u32, Box<str>)]>,
    pub(crate) stamp: (u64, u64),
    pub analysis: Analysis,
    pub max_cols: u32,
    pub note: Option<String>,
    pub fold: usize,
    pub numbers: Option<Box<[u32]>>,
    serial: u64,
}

fn ident_bits(ident: &[u8], bits: usize) -> [usize; 3] {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in ident {
        hash = (hash ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    [hash as usize & (bits - 1), (hash >> 21) as usize & (bits - 1), (hash >> 42) as usize & (bits - 1)]
}

fn three_bit(a: u8, b: u8, c: u8, bits: usize) -> usize {
    let three =
        a.to_ascii_lowercase() as u32 | (b.to_ascii_lowercase() as u32) << 8 | (c.to_ascii_lowercase() as u32) << 16;
    (three.wrapping_mul(0x9e37_79b1) >> 7) as usize & (bits - 1)
}

fn three_filter(text: &str) -> Vec<u64> {
    let bits = (text.len() / 2).clamp(64, 1 << 23).next_power_of_two();
    let mut filter = vec![0u64; bits / 64];
    for three in text.as_bytes().windows(3) {
        let bit = three_bit(three[0], three[1], three[2], bits);
        filter[bit / 64] |= 1 << (bit % 64);
    }
    filter
}

fn ident_filter(text: &str) -> Vec<u64> {
    let bits = (text.len() / 2).clamp(64, 1 << 22).next_power_of_two();
    let mut filter = vec![0u64; bits / 64];
    for ident in text.as_bytes().split(|b| !crate::refs::ident_byte(*b)).filter(|run| !run.is_empty()) {
        for bit in ident_bits(ident, bits) {
            filter[bit / 64] |= 1 << (bit % 64);
        }
    }
    filter
}

const IDENT_FILL: usize = 25;
const THREE_FILL: usize = 35;

fn fold(mut filter: Vec<u64>, fill: usize, most_words: usize) -> Box<[u64]> {
    let mut words = filter.len();
    while words > 1 {
        let half = words / 2;
        let set: usize = (0..half).map(|i| (filter[i] | filter[i + half]).count_ones() as usize).sum();
        if words <= most_words && set * 100 > fill * half * 64 {
            break;
        }
        for i in 0..half {
            filter[i] |= filter[i + half];
        }
        words = half;
    }
    filter.truncate(words);
    filter.into_boxed_slice()
}

pub(crate) type FilterPair = (Box<[u64]>, Box<[u64]>);

pub(crate) fn filters(text: &str) -> FilterPair {
    let most_words = (text.len() / 128).max(1);
    (fold(ident_filter(text), IDENT_FILL, most_words), fold(three_filter(text), THREE_FILL, most_words))
}

impl SourceFile {
    fn loaded(&self) -> &Loaded {
        self.touch();
        self.loaded.get_or_init(|| self.read())
    }

    fn read(&self) -> Loaded {
        let path = self.root.as_ref().map(|root| root.join(&self.rel_path));
        read_loaded(path.as_deref(), self.lines, self.stamp.0)
    }

    pub fn text(&self) -> &str {
        &self.loaded().text
    }

    pub fn line_starts(&self) -> &[u32] {
        &self.loaded().line_starts
    }

    pub fn has_text(&self) -> bool {
        self.loaded.get().is_some()
    }

    pub fn touch(&self) {
        self.used.store(CLOCK.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    pub fn peek<R>(&self, look: impl FnOnce(&str, &[u32]) -> R) -> R {
        match self.loaded.get() {
            Some(loaded) => look(&loaded.text, &loaded.line_starts),
            None => {
                let read = self.read();
                look(&read.text, &read.line_starts)
            }
        }
    }

    pub fn symbol_name(&self, index: usize) -> &str {
        let start = self.name_at[index] as usize;
        &self.names[start..start + self.analysis.symbols[index].name_len as usize]
    }

    pub fn implemented(&self) -> impl Iterator<Item = (u32, &str)> {
        self.implemented.iter().map(|(symbol, name)| (*symbol, &**name))
    }

    fn keep_names(&mut self, text: &str) {
        let mut names = String::new();
        let mut name_at = Vec::with_capacity(self.analysis.symbols.len());
        for symbol in &self.analysis.symbols {
            name_at.push(names.len() as u32);
            names.push_str(symbol.name(text));
        }
        let traits = self.analysis.impl_traits.iter();
        self.implemented = traits
            .map(|&(symbol, start, len)| (symbol, text[start as usize..start as usize + len as usize].into()))
            .collect();
        (self.names, self.name_at) = (names.into(), name_at.into());
    }

    pub fn may_hold(&self, needle: &[u8]) -> bool {
        let bits = self.threes.len() * 64;
        bits == 0
            || needle.windows(3).all(|t| {
                let bit = three_bit(t[0], t[1], t[2], bits);
                self.threes[bit / 64] >> (bit % 64) & 1 == 1
            })
    }

    pub fn may_contain(&self, ident: &str) -> bool {
        let bits = self.idents.len() * 64;
        let whole = !ident.is_empty() && ident.bytes().all(crate::refs::ident_byte);
        !whole
            || bits == 0
            || ident_bits(ident.as_bytes(), bits).iter().all(|bit| self.idents[bit / 64] >> (bit % 64) & 1 == 1)
    }

    fn forget_text(&mut self) -> usize {
        match (&self.root, self.loaded.get()) {
            (Some(_), Some(loaded)) => {
                let bytes = loaded.bytes();
                if self.idents.is_empty() {
                    (self.idents, self.threes) = filters(&loaded.text);
                }
                self.loaded = OnceLock::new();
                bytes
            }
            _ => 0,
        }
    }

    fn give_up_text(&mut self, index: usize) -> Option<Gone> {
        self.root.as_ref()?;
        let text = self.loaded.take()?;
        Some(Gone { index: index as u32, serial: self.serial, filters: self.idents.is_empty(), text })
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }

    pub fn line_count(&self) -> usize {
        self.lines as usize
    }

    pub fn chunk_count(&self) -> usize {
        self.line_count().div_ceil(CHUNK_LINES)
    }

    pub fn chunk_lines(&self, c: usize) -> std::ops::Range<usize> {
        let first = c * CHUNK_LINES;
        first..(first + CHUNK_LINES).min(self.line_count())
    }

    pub fn tokenize_chunk(&self, c: usize) -> Tokens {
        let in_comment = self.analysis.chunk_in_comment.get(c).copied().unwrap_or(false);
        let loaded = self.loaded();
        syntax::tokenize_range(&loaded.text, &loaded.line_starts, self.lang, self.chunk_lines(c), in_comment)
    }

    pub fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        let analysis = &self.analysis;
        let implemented = self.implemented.iter().map(|(_, name)| size_of::<(u32, Box<str>)>() + name.len());
        size_of::<SourceFile>()
            + self.loaded.get().map_or(0, Loaded::bytes)
            + (self.idents.len() + self.threes.len()) * 8
            + self.names.len()
            + self.name_at.len() * 4
            + implemented.sum::<usize>()
            + analysis.blocks.capacity() * size_of::<syntax::Block>()
            + analysis.painted.as_ref().map_or(0, |painted| painted.len() * size_of::<syntax::Block>())
            + analysis.chunk_in_comment.capacity()
            + analysis.symbols.capacity() * size_of::<crate::symbols::Symbol>()
            + analysis.impl_traits.capacity() * size_of::<(u32, u32, u16)>()
            + self.rel_path.capacity()
            + self.name.capacity()
            + self.note.as_ref().map_or(0, String::capacity)
            + self.numbers.as_ref().map_or(0, |numbers| numbers.len() * 4)
    }

    pub fn line(&self, i: usize) -> &str {
        let loaded = self.loaded();
        let Some(&start) = loaded.line_starts.get(i) else { return "" };
        let end = loaded.line_starts.get(i + 1).map(|&e| e as usize - 1).unwrap_or(loaded.text.len());
        &loaded.text[start as usize..end]
    }

    fn with_text(rel_path: String, text: String, line_starts: Vec<u32>, max_cols: u32) -> Self {
        SourceFile {
            name: file_name(&rel_path),
            lang: Lang::from_path(&rel_path),
            rel_path,
            lines: line_starts.len() as u32,
            idents: Box::default(),
            threes: Box::default(),
            names: Box::default(),
            name_at: Box::default(),
            implemented: Box::default(),
            stamp: (0, 0),
            loaded: OnceLock::from(Loaded::new(text, line_starts)),
            root: None,
            used: AtomicU32::new(0),
            analysis: Analysis::default(),
            max_cols,
            note: None,
            fold: 0,
            numbers: None,
            serial: SERIAL.fetch_add(1, Ordering::Relaxed),
        }
    }

    pub(crate) fn kept(
        rel_path: String,
        root: Arc<Path>,
        lines: u32,
        max_cols: u32,
        note: Option<String>,
        analysis: Analysis,
    ) -> Self {
        let mut file = SourceFile::with_text(rel_path, String::new(), vec![0], max_cols);
        if note.as_ref().is_none_or(|note| note.starts_with("truncated")) {
            (file.root, file.loaded, file.lines) = (Some(root), OnceLock::new(), lines);
        } else {
            file = file.tall_as(lines);
        }
        (file.note, file.analysis) = (note, analysis);
        file
    }

    fn tall_as(mut self, lines: u32) -> Self {
        let empty = Loaded::new(String::new(), vec![0]).with_lines(lines as usize);
        (self.lines, self.loaded) = (lines, OnceLock::from(empty));
        self
    }

    fn media(rel_path: String, what: &str) -> Self {
        let mut file = SourceFile::placeholder(rel_path, what.to_string()).tall_as(MEDIA_LINES);
        file.max_cols = MEDIA_COLS;
        file
    }

    fn placeholder(rel_path: String, note: String) -> Self {
        let mut file = SourceFile::with_text(rel_path, String::new(), vec![0], 0);
        file.note = Some(note);
        file
    }
}

#[derive(Default, Debug)]
pub struct Dir {
    pub name: String,
    pub rel_path: String,
    pub dirs: Vec<Dir>,
    pub files: Vec<usize>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ScanTimings {
    pub walk_ms: u128,
    pub load_ms: u128,
    pub tree_ms: u128,
    pub index_ms: u128,
}

pub struct Repo {
    pub root: PathBuf,
    pub name: String,
    pub tree: Dir,
    pub files: Vec<SourceFile>,
    pub total_lines: usize,
    pub scan_ms: u128,
    pub timings: ScanTimings,
    pub symbols: crate::refs::SymbolIndex,
    pub kept_deps: Vec<Option<crate::deps::FileDeps>>,
    pub reused: usize,
    pub text_bytes: u64,
    pub(crate) reuse: Option<crate::store::Reuse>,
    stale: Vec<(usize, SourceFile)>,
}

impl Repo {
    pub fn warm_job(&self, index: usize) -> Option<WarmJob> {
        let f = self.files.get(index)?;
        let root = f.root.as_ref().filter(|_| !f.has_text())?;
        Some(WarmJob { index, serial: f.serial, path: root.join(&f.rel_path), lines: f.lines, bytes: f.stamp.0 })
    }

    pub fn warm_plan(&self, from: usize, look: usize, count: usize) -> (usize, Vec<WarmJob>) {
        let mut jobs = Vec::new();
        let end = (from + look).min(self.files.len());
        for index in from..end {
            if jobs.len() >= count {
                return (index, jobs);
            }
            jobs.extend(self.warm_job(index));
        }
        (end, jobs)
    }

    pub fn put_text(&self, index: usize, serial: u64, text: Text) -> bool {
        let Some(f) = self.files.get(index).filter(|f| f.serial == serial && f.root.is_some()) else { return false };
        if f.lines as usize != text.0.line_starts.len() {
            return false;
        }
        f.touch();
        f.loaded.set(text.0).is_ok()
    }

    pub fn held_text(&self) -> Vec<Held> {
        CLOCK.fetch_add(1, Ordering::Relaxed);
        let held = self.files.iter().enumerate().filter_map(|(index, f)| {
            let loaded = f.loaded.get().filter(|_| f.root.is_some())?;
            let used = f.used.load(Ordering::Relaxed);
            Some(Held { used, index: index as u32, bytes: loaded.bytes(), serial: f.serial })
        });
        held.collect()
    }

    pub fn give_up_text(&mut self, victims: &[Held]) -> Vec<Gone> {
        let mut gone = Vec::with_capacity(victims.len());
        for v in victims {
            let Some(f) = self.files.get_mut(v.index as usize) else { continue };
            if f.serial == v.serial && f.used.load(Ordering::Relaxed) == v.used {
                gone.extend(f.give_up_text(v.index as usize));
            }
        }
        gone
    }

    pub fn set_filters(&mut self, filters: Filters) -> bool {
        let Some(f) = self.files.get_mut(filters.index as usize) else { return false };
        if f.serial != filters.serial || !f.idents.is_empty() {
            return false;
        }
        (f.idents, f.threes) = (filters.idents, filters.threes);
        true
    }

    pub fn trim_text(&mut self, keep: usize) -> usize {
        let victims = pick_victims(self.held_text(), keep);
        let mut going = vec![false; self.files.len()];
        for v in &victims {
            going[v.index as usize] = true;
        }
        let let_go = |(index, file): (usize, &mut SourceFile)| if going[index] { file.forget_text() } else { 0 };
        self.files.par_iter_mut().enumerate().map(let_go).sum()
    }

    pub fn file_index(&self, rel_path: &str) -> Option<usize> {
        self.files.binary_search_by(|f| Path::new(&f.rel_path).cmp(Path::new(rel_path))).ok()
    }

    pub fn files_under<'a>(&'a self, dir: &str) -> impl Iterator<Item = &'a SourceFile> + 'a {
        let first = self.files.partition_point(|f| Path::new(&f.rel_path) < Path::new(dir));
        let inside = format!("{dir}/");
        self.files[first..].iter().take_while(move |f| f.rel_path.starts_with(&inside))
    }

    fn set_file(&mut self, index: usize, file: SourceFile) {
        let old = std::mem::replace(&mut self.files[index], file);
        self.total_lines = self.total_lines + self.files[index].line_count() - old.line_count();
        if let Some(kept) = self.kept_deps.get_mut(index) {
            *kept = None;
        }
        if self.stale.iter().all(|(at, _)| *at != index) {
            self.stale.push((index, old));
        }
    }

    pub fn replace_source(&mut self, index: usize, source: &str, opts: &ScanOptions) {
        let rel = self.files[index].rel_path.clone();
        self.set_file(index, build_file(rel, source, opts));
    }

    pub fn splice_lines(
        &mut self,
        index: usize,
        first: usize,
        old_count: usize,
        new: &[&str],
        opts: &ScanOptions,
    ) -> Option<syntax::Splice> {
        let file = &mut self.files[index];
        let total = file.line_count();
        let new_total = (total + new.len()).checked_sub(old_count)?;
        let refused = file.note.is_some()
            || file.numbers.is_some()
            || file.fold != 0
            || first + old_count > total
            || new_total == 0
            || new_total > opts.max_lines
            || new.iter().any(|line| line.starts_with('\u{feff}') || line.contains('\n'));
        let loaded = file.loaded.get_mut().filter(|_| !refused)?;
        let mut region = String::new();
        let mut widths = 0usize;
        let mut starts = Vec::with_capacity(new.len());
        for line in new {
            starts.push(region.len());
            let mut col = 0usize;
            for ch in line.chars() {
                match ch {
                    '\r' => {}
                    '\t' => {
                        let spaces = TAB_WIDTH - (col % TAB_WIDTH);
                        region.extend(std::iter::repeat_n(' ', spaces));
                        col += spaces;
                    }
                    c => {
                        region.push(c);
                        col += 1;
                    }
                }
            }
            widths = widths.max(col);
            region.push('\n');
        }
        let before = loaded.bytes();
        let end_of =
            |line: usize, text: &String, starts: &[u32]| starts.get(line).map_or(text.len() + 1, |&s| s as usize);
        let from = end_of(first, &loaded.text, &loaded.line_starts);
        let to = end_of(first + old_count, &loaded.text, &loaded.line_starts);
        let removed_widest = (first..first + old_count).any(|line| {
            let (s, e) = (loaded.line_starts[line] as usize, end_of(line + 1, &loaded.text, &loaded.line_starts) - 1);
            loaded.text[s..e].chars().count() >= file.max_cols as usize
        });
        let byte_delta = region.len() as i64 - (to - from) as i64;
        loaded.text.push('\n');
        loaded.text.replace_range(from..to, &region);
        loaded.text.pop();
        let moved = |s: &u32| (*s as i64 + byte_delta) as u32;
        let tail: Vec<u32> = loaded.line_starts[first + old_count..].iter().map(moved).collect();
        loaded.line_starts.truncate(first);
        loaded.line_starts.extend(starts.iter().map(|&s| (from + s) as u32));
        loaded.line_starts.extend(tail);
        LOADED_BYTES.fetch_add(loaded.bytes(), Ordering::Relaxed);
        LOADED_BYTES.fetch_sub(before, Ordering::Relaxed);
        file.max_cols = match widths as u32 >= file.max_cols || !removed_widest {
            true => file.max_cols.max(widths as u32),
            false => (0..new_total)
                .map(|line| {
                    let s = loaded.line_starts[line] as usize;
                    let e = end_of(line + 1, &loaded.text, &loaded.line_starts) - 1;
                    loaded.text[s..e].chars().count() as u32
                })
                .max()
                .unwrap_or(0),
        };
        let splice = syntax::Splice { first, old_count, new_count: new.len(), byte_delta };
        file.analysis = syntax::respliced(&file.analysis, &loaded.text, &loaded.line_starts, file.lang, &splice);
        (file.idents, file.threes, file.root, file.lines) = (Box::default(), Box::default(), None, new_total as u32);
        file.serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        self.total_lines = self.total_lines + new_total - total;
        if let Some(kept) = self.kept_deps.get_mut(index) {
            *kept = None;
        }
        Some(splice)
    }

    pub fn take_analysis(&mut self, index: usize, mut done: SourceFile) -> Option<Vec<u32>> {
        let now = self.files.get_mut(index)?;
        if now.serial != done.serial || now.lines != done.lines || now.rel_path != done.rel_path || now.note.is_some() {
            return None;
        }
        let flags = (&now.analysis.chunk_in_comment, &done.analysis.chunk_in_comment);
        let changed = (0..flags.1.len()).filter(|&c| flags.0.get(c) != flags.1.get(c)).map(|c| c as u32).collect();
        done.analysis.painted = now.analysis.painted.take();
        done.loaded = std::mem::take(&mut now.loaded);
        (done.max_cols, done.stamp) = (now.max_cols, now.stamp);
        self.set_file(index, done);
        Some(changed)
    }

    pub fn replace_shown(
        &mut self,
        index: usize,
        shown: &str,
        real: &str,
        row_of: impl Fn(u32) -> (u32, bool),
        opts: &ScanOptions,
    ) -> Vec<(u32, u32)> {
        let rel = self.files[index].rel_path.clone();
        let mut file = build_file(rel.clone(), shown, opts);
        let SourceFile { analysis, names, name_at, implemented, loaded, .. } = build_file(rel, real, opts);
        let starts =
            |loaded: &OnceLock<Loaded>| loaded.get().map(|loaded| loaded.line_starts.clone()).unwrap_or_default();
        let (of_real, of_shown) = (starts(&loaded), starts(&file.loaded));
        let start = |starts: &[u32], line: u32| starts.get(line as usize).copied().unwrap_or(0);
        let mut symbols = analysis.symbols;
        let places: Vec<(u32, u32)> = symbols.iter().map(|symbol| (symbol.line, symbol.body_end)).collect();
        let rows = file.lines.max(1);
        for symbol in &mut symbols {
            let (row, seen) = row_of(symbol.line);
            let (last, _) = row_of(symbol.body_end.saturating_sub(1).max(symbol.line));
            let (row, last, seen) = (row.min(rows - 1), last.min(rows - 1), seen && row < rows);
            let within = symbol.name_start.saturating_sub(start(&of_real, symbol.line));
            symbol.name_start = if seen { start(&of_shown, row) + within } else { u32::MAX };
            (symbol.line, symbol.body_end) = (row, last.max(row) + 1);
        }
        (file.analysis.symbols, file.analysis.impl_traits) = (symbols, Vec::new());
        (file.names, file.name_at, file.implemented) = (names, name_at, implemented);
        self.set_file(index, file);
        places
    }

    pub fn lensed_file(&self, index: usize, opts: &ScanOptions) -> Option<(SourceFile, crate::lens::Lensed, String)> {
        use crate::lens::Part;
        let real = &self.files[index];
        let dialect = crate::symbols::Dialect::from_path(&real.rel_path);
        let plain = real.note.is_none() && real.numbers.is_none() && real.fold == 0;
        if !plain || dialect == crate::symbols::Dialect::None || real.analysis.symbols.is_empty() {
            return None;
        }
        let (lensed, within, plain) = real.peek(|text, starts| {
            let lensed = crate::lens::lens(text, starts, &real.analysis.symbols, dialect)?;
            let start = |line: u32| starts.get(line as usize).copied().unwrap_or(0);
            let within: Vec<u32> =
                real.analysis.symbols.iter().map(|s| s.name_start.saturating_sub(start(s.line))).collect();
            Some((lensed, within, text.to_string()))
        })?;
        let mut file = build_file(real.rel_path.clone(), &lensed.text, opts);
        let rows = lensed.rows.len().max(1) as u32;
        let mut row_at = vec![u32::MAX; real.line_count()];
        for (at, row) in lensed.rows.iter().enumerate() {
            let slot = row_at.get_mut(row.line as usize).filter(|slot| **slot == u32::MAX || row.part != Part::Fold);
            if let Some(slot) = slot {
                *slot = at as u32;
            }
        }
        let mut last = 0;
        for slot in &mut row_at {
            if *slot == u32::MAX {
                *slot = last;
            }
            last = *slot;
        }
        let row_of = |line: u32| row_at.get(line as usize).copied().unwrap_or(rows - 1).min(rows - 1);
        let shown_starts = file.loaded.get().map(|loaded| loaded.line_starts.clone()).unwrap_or_default();
        let mut symbols = real.analysis.symbols.clone();
        for (symbol, within) in symbols.iter_mut().zip(within) {
            let row = row_of(symbol.line);
            let seen = lensed.rows.get(row as usize).is_some_and(|r| r.line == symbol.line && r.part != Part::Fold);
            let last = row_of(symbol.body_end.saturating_sub(1).max(symbol.line));
            let start = shown_starts.get(row as usize).copied();
            symbol.name_start = match (seen && symbol.name_start != u32::MAX, start) {
                (true, Some(start)) => start + within,
                _ => u32::MAX,
            };
            (symbol.line, symbol.body_end) = (row, last.max(row) + 1);
        }
        (file.analysis.symbols, file.analysis.impl_traits) = (symbols, Vec::new());
        (file.names, file.name_at, file.implemented) =
            (real.names.clone(), real.name_at.clone(), real.implemented.clone());
        file.stamp = real.stamp;
        let numbered = |row: &crate::lens::Row| if row.part == Part::Fold { 0 } else { row.line + 1 };
        file.numbers = Some(lensed.rows.iter().map(numbered).collect());
        Some((file, lensed, plain))
    }

    pub fn put_file(&mut self, index: usize, file: SourceFile) -> SourceFile {
        let old = std::mem::replace(&mut self.files[index], file);
        self.total_lines = self.total_lines + self.files[index].line_count() - old.line_count();
        if let Some(kept) = self.kept_deps.get_mut(index) {
            *kept = None;
        }
        if self.stale.iter().all(|(at, _)| *at != index) {
            let mut husk = SourceFile::with_text(old.rel_path.clone(), String::new(), Vec::new(), 0);
            husk.analysis.symbols = old.analysis.symbols.clone();
            (husk.names, husk.name_at, husk.implemented) =
                (old.names.clone(), old.name_at.clone(), old.implemented.clone());
            self.stale.push((index, husk));
        }
        old
    }

    pub fn reindex_symbols(&mut self) -> Vec<usize> {
        let stale = std::mem::take(&mut self.stale);
        for (index, old) in &stale {
            self.symbols.replace_file(&self.files, *index as u32, old);
        }
        stale.into_iter().map(|(index, _)| index).collect()
    }

    pub fn reload_file(&mut self, index: usize, opts: &ScanOptions) {
        let rel = self.files[index].rel_path.clone();
        let path = self.root.join(&rel);
        let known = std::fs::metadata(&path).ok();
        let mut file = load_file(&path, rel, known.as_ref().map(|m| m.len()), opts);
        if file.note.as_ref().is_none_or(|note| note.starts_with("truncated")) {
            file.root = Some(Arc::from(self.root.as_path()));
        }
        if let Some(known) = known {
            let changed = known.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
            file.stamp = (known.len(), changed.map_or(0, |since| since.as_nanos() as u64));
        }
        self.set_file(index, file);
        self.reindex_symbols();
    }

    pub fn add_file(&mut self, rel_path: &str, opts: &ScanOptions) -> Option<usize> {
        let Err(index) = self.files.binary_search_by(|f| Path::new(&f.rel_path).cmp(Path::new(rel_path))) else {
            return None;
        };
        let path = self.root.join(rel_path);
        let known = std::fs::metadata(&path).ok().filter(|m| m.is_file())?;
        self.reindex_symbols();
        let mut file = load_file(&path, rel_path.to_string(), Some(known.len()), opts);
        if file.note.as_ref().is_none_or(|note| note.starts_with("truncated")) {
            file.root = Some(Arc::from(self.root.as_path()));
        }
        let changed = known.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
        file.stamp = (known.len(), changed.map_or(0, |since| since.as_nanos() as u64));
        self.total_lines += file.line_count();
        self.files.insert(index, file);
        self.reuse = None;
        if !self.kept_deps.is_empty() {
            self.kept_deps.insert(index, None);
        }
        shift_tree(&mut self.tree, index, true);
        let mut dir = &mut self.tree;
        let mut parts: Vec<&str> = rel_path.split('/').collect();
        parts.pop();
        let mut rel = String::new();
        for part in parts {
            if !rel.is_empty() {
                rel.push('/');
            }
            rel.push_str(part);
            let at = match dir.dirs.binary_search_by(|d| Path::new(&d.name).cmp(Path::new(part))) {
                Ok(at) => at,
                Err(at) => {
                    dir.dirs.insert(at, Dir { name: part.to_string(), rel_path: rel.clone(), ..Default::default() });
                    at
                }
            };
            dir = &mut dir.dirs[at];
        }
        let at = dir.files.partition_point(|&f| f < index);
        dir.files.insert(at, index);
        self.symbols.insert_file(&self.files, index as u32);
        Some(index)
    }

    pub fn remove_file(&mut self, index: usize) -> SourceFile {
        self.reindex_symbols();
        let old = self.files.remove(index);
        self.total_lines -= old.line_count();
        self.reuse = None;
        if !self.kept_deps.is_empty() {
            self.kept_deps.remove(index);
        }
        let parts: Vec<&str> = old.rel_path.split('/').collect();
        unhang(&mut self.tree, &parts[..parts.len() - 1], index);
        shift_tree(&mut self.tree, index + 1, false);
        self.symbols.remove_file(&self.files, index as u32, &old);
        old
    }
}

fn shift_tree(dir: &mut Dir, from: usize, up: bool) {
    for f in dir.files.iter_mut().filter(|f| **f >= from) {
        *f = if up { *f + 1 } else { *f - 1 };
    }
    for sub in &mut dir.dirs {
        shift_tree(sub, from, up);
    }
}

fn unhang(dir: &mut Dir, parts: &[&str], index: usize) {
    match parts.split_first() {
        None => dir.files.retain(|&f| f != index),
        Some((first, rest)) => {
            let Some(at) = dir.dirs.iter().position(|d| d.name == *first) else { return };
            unhang(&mut dir.dirs[at], rest, index);
            if dir.dirs[at].files.is_empty() && dir.dirs[at].dirs.is_empty() {
                dir.dirs.remove(at);
            }
        }
    }
}

pub fn clean_path(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => p,
    }
}

fn file_name(rel: &str) -> String {
    rel.rsplit('/').next().unwrap_or(rel).to_string()
}

pub fn normalise(raw: &str) -> (String, Vec<u32>, u32) {
    spread(raw.strip_prefix('\u{feff}').unwrap_or(raw))
}

pub(crate) fn normalise_owned(mut raw: String) -> (String, Vec<u32>, u32) {
    if raw.starts_with('\u{feff}') {
        raw.drain(..'\u{feff}'.len_utf8());
    }
    match plain_lines(&raw) {
        Some((starts, max_cols)) => finish(raw, starts, max_cols),
        None => spread(&raw),
    }
}

fn plain_lines(raw: &str) -> Option<(Vec<u32>, u32)> {
    let bytes = raw.as_bytes();
    let mut starts = Vec::with_capacity(bytes.iter().filter(|&&b| b == b'\n').count() + 1);
    starts.push(0);
    let (mut col, mut max_cols) = (0usize, 0usize);
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\n' => {
                max_cols = max_cols.max(col);
                col = 0;
                starts.push(i as u32 + 1);
            }
            b'\r' | b'\t' => return None,
            _ => col += (b & 0xc0 != 0x80) as usize,
        }
    }
    Some((starts, max_cols.max(col) as u32))
}

fn spread(raw: &str) -> (String, Vec<u32>, u32) {
    let mut text = String::with_capacity(raw.len());
    let mut starts = vec![0u32];
    let (mut col, mut max_cols, mut run) = (0usize, 0usize, 0usize);
    for (i, &b) in raw.as_bytes().iter().enumerate() {
        if !matches!(b, b'\n' | b'\r' | b'\t') {
            col += (b & 0xc0 != 0x80) as usize;
            continue;
        }
        text.push_str(&raw[run..i]);
        run = i + 1;
        match b {
            b'\n' => {
                max_cols = max_cols.max(col);
                col = 0;
                text.push('\n');
                starts.push(text.len() as u32);
            }
            b'\t' => {
                let spaces = TAB_WIDTH - (col % TAB_WIDTH);
                text.extend(std::iter::repeat_n(' ', spaces));
                col += spaces;
            }
            _ => {}
        }
    }
    text.push_str(&raw[run..]);
    finish(text, starts, max_cols.max(col) as u32)
}

fn finish(mut text: String, mut starts: Vec<u32>, max_cols: u32) -> (String, Vec<u32>, u32) {
    if starts.len() > 1 && *starts.last().unwrap() as usize == text.len() {
        starts.pop();
        text.pop();
    }
    (text, starts, max_cols)
}

fn into_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|bad| String::from_utf8_lossy(bad.as_bytes()).into_owned())
}

pub static LOAD_PROFILE: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

fn lap(step: usize, since: &mut Instant) {
    let now = Instant::now();
    LOAD_PROFILE[step].fetch_add(now.duration_since(*since).as_nanos() as u64, Ordering::Relaxed);
    *since = now;
}

fn read_bounded(path: &Path, size: u64, most: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::with_capacity(usize::try_from(size.min(most)).unwrap_or(0).saturating_add(1));
    std::fs::File::open(path)?.take(most.saturating_add(1)).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn filters_on_disk(path: &Path, size: u64, most: u64, lines: usize) -> Option<FilterPair> {
    let bytes = read_bounded(path, size, most).ok().filter(|bytes| bytes.len() as u64 <= most)?;
    let (text, starts, _) = normalise_owned(into_text(bytes));
    (starts.len() == lines).then(|| filters(&text))
}

fn too_large(rel_path: String, size: u64) -> SourceFile {
    SourceFile::placeholder(rel_path, format!("too large ({} KB)", size / 1024))
}

fn binary_note(size: Option<u64>) -> String {
    match size {
        None => "binary".to_string(),
        Some(1) => "binary, 1 byte".to_string(),
        Some(bytes) if bytes < 10_000 => format!("binary, {bytes} bytes"),
        Some(bytes) if bytes < 10_000_000 => format!("binary, {} KB", bytes / 1024),
        Some(bytes) => format!("binary, {} MB", bytes / (1024 * 1024)),
    }
}

fn load_file(path: &Path, rel_path: String, size: Option<u64>, opts: &ScanOptions) -> SourceFile {
    let mut t = Instant::now();
    if let Some(what) = media_kind(&rel_path) {
        return SourceFile::media(rel_path, what);
    }
    if is_binary_name(&rel_path) {
        let size = size.or_else(|| std::fs::metadata(path).ok().map(|m| m.len()));
        return SourceFile::placeholder(rel_path, binary_note(size));
    }
    let size = match size.map(Ok).unwrap_or_else(|| std::fs::metadata(path).map(|m| m.len())) {
        Ok(size) => size,
        Err(e) => return SourceFile::placeholder(rel_path, format!("unreadable: {e}")),
    };
    if size > opts.max_file_bytes {
        return too_large(rel_path, size);
    }
    lap(0, &mut t);
    let bytes = match read_bounded(path, size, opts.max_file_bytes) {
        Ok(b) => b,
        Err(e) => return SourceFile::placeholder(rel_path, format!("unreadable: {e}")),
    };
    if bytes.len() as u64 > opts.max_file_bytes {
        return too_large(rel_path, size.max(bytes.len() as u64));
    }
    lap(1, &mut t);
    if bytes[..bytes.len().min(8000)].contains(&0) {
        return SourceFile::placeholder(rel_path, binary_note(Some(size)));
    }
    let lines = normalise_owned(into_text(bytes));
    build_lines(rel_path, lines, opts, &mut t)
}

pub(crate) fn build_file(rel_path: String, raw: &str, opts: &ScanOptions) -> SourceFile {
    let mut t = Instant::now();
    build_lines(rel_path, normalise(raw), opts, &mut t)
}

fn build_lines(rel_path: String, lines: (String, Vec<u32>, u32), opts: &ScanOptions, t: &mut Instant) -> SourceFile {
    let (mut text, mut line_starts, max_cols) = lines;
    let mut note = None;
    if line_starts.len() > opts.max_lines {
        note = Some(format!("truncated at {} of {} lines", opts.max_lines, line_starts.len()));
        let cut = line_starts[opts.max_lines] as usize - 1;
        text.truncate(cut);
        line_starts.truncate(opts.max_lines);
    }
    lap(2, t);
    let lang = Lang::from_path(&rel_path);
    let analysis = syntax::analyze(&text, &line_starts, lang, crate::symbols::Dialect::from_path(&rel_path));
    text.shrink_to_fit();
    let mut file = SourceFile::with_text(rel_path, String::new(), Vec::new(), max_cols);
    (file.analysis, file.note) = (analysis, note);
    file.keep_names(&text);
    file.lines = line_starts.len() as u32;
    file.loaded = OnceLock::from(Loaded::new(text, line_starts));
    lap(3, t);
    file
}

pub fn analysed(rel_path: String, text: String, line_starts: Vec<u32>, serial: u64) -> SourceFile {
    let lang = Lang::from_path(&rel_path);
    let analysis = syntax::analyze(&text, &line_starts, lang, crate::symbols::Dialect::from_path(&rel_path));
    let mut file = SourceFile::with_text(rel_path, String::new(), Vec::new(), 0);
    file.analysis = analysis;
    file.keep_names(&text);
    (file.lines, file.serial) = (line_starts.len() as u32, serial);
    file
}

type Found = (PathBuf, String, Option<u64>, Option<u64>);

const BINARY_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "bmp", "ico", "icns", "cur", "webp", "avif", "tif", "tiff", "psd", "woff", "woff2",
    "ttf", "otf", "eot", "pdf", "zip", "gz", "tgz", "bz2", "xz", "zst", "7z", "rar", "jar", "war", "apk", "aab", "crx",
    "exe", "dll", "so", "dylib", "a", "lib", "o", "obj", "pdb", "class", "wasm", "pyc", "mp3", "mp4", "m4a", "aac",
    "wav", "ogg", "opus", "flac", "webm", "mov", "avi", "mkv", "sqlite", "db", "pak", "nib", "keystore",
];

pub const MEDIA_LINES: u32 = 24;
pub const MEDIA_COLS: u32 = 72;

pub fn media_kind(rel_path: &str) -> Option<&'static str> {
    let name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "ico" | "webp" | "avif" | "tif" | "tiff" => "picture",
        "mp4" | "m4v" | "webm" | "mov" | "mkv" | "avi" | "ogv" => "video",
        "mp3" | "m4a" | "aac" | "wav" | "ogg" | "opus" | "flac" => "sound",
        "pdf" => "document",
        _ => return None,
    })
}

fn is_binary_name(rel_path: &str) -> bool {
    let name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    match name.rsplit_once('.') {
        Some((_, ext)) => BINARY_EXTENSIONS.iter().any(|b| ext.eq_ignore_ascii_case(b)),
        None => false,
    }
}

struct Collector<'a> {
    root: &'a Path,
    opts: &'a ScanOptions,
    progress: Option<&'a ScanProgress>,
    shared: &'a Mutex<Vec<Found>>,
}

struct Visitor<'a> {
    c: Collector<'a>,
    local: Vec<Found>,
}

impl<'s> ignore::ParallelVisitorBuilder<'s> for Collector<'s> {
    fn build(&mut self) -> Box<dyn ignore::ParallelVisitor + 's> {
        let c = Collector { root: self.root, opts: self.opts, progress: self.progress, shared: self.shared };
        Box::new(Visitor { c, local: Vec::new() })
    }
}

impl Visitor<'_> {
    fn flush(&mut self) -> usize {
        let mut all = self.c.shared.lock().unwrap();
        all.append(&mut self.local);
        all.len()
    }
}

impl ignore::ParallelVisitor for Visitor<'_> {
    fn visit(&mut self, entry: Result<ignore::DirEntry, ignore::Error>) -> ignore::WalkState {
        let Ok(entry) = entry else { return ignore::WalkState::Continue };
        if !entry.file_type().is_some_and(|t| t.is_file())
            || self.c.opts.skip_files.iter().any(|f| entry.file_name() == f.as_str())
        {
            return ignore::WalkState::Continue;
        }
        let rel = entry.path().strip_prefix(self.c.root).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
        let known = if cfg!(windows) || self.c.opts.cache.is_some() { entry.metadata().ok() } else { None };
        let size = known.as_ref().map(|m| m.len());
        let changed =
            known.and_then(|m| m.modified().ok()).and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
        self.local.push((entry.into_path(), rel, size, changed.map(|since| since.as_nanos() as u64)));
        if let Some(p) = self.c.progress {
            p.discovered.fetch_add(1, Ordering::Relaxed);
        }
        if self.local.len() >= 512 && self.flush() >= self.c.opts.max_files {
            return ignore::WalkState::Quit;
        }
        ignore::WalkState::Continue
    }
}

impl Drop for Visitor<'_> {
    fn drop(&mut self) {
        if !self.local.is_empty() {
            self.flush();
        }
    }
}

fn open_workers() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(2).max(1)
}

pub fn in_open_pool<R: Send>(job: impl FnOnce() -> R + Send) -> R {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        let workers = rayon::ThreadPoolBuilder::new().num_threads(open_workers());
        workers.thread_name(|i| format!("open {i}")).build().ok()
    });
    match pool {
        Some(pool) => pool.install(job),
        None => job(),
    }
}

pub fn scan(root: &Path, opts: &ScanOptions, progress: Option<Arc<ScanProgress>>) -> Repo {
    in_open_pool(|| scan_here(root, opts, progress))
}

fn scan_here(root: &Path, opts: &ScanOptions, progress: Option<Arc<ScanProgress>>) -> Repo {
    let started = Instant::now();
    let root = clean_path(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()));
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.to_string_lossy().into_owned());

    let workers = open_workers();

    let skip = opts.skip_dirs.clone();
    let walker = ignore::WalkBuilder::new(&root)
        .hidden(false)
        .git_ignore(true)
        .git_exclude(true)
        .require_git(false)
        .filter_entry(move |e| {
            !(e.file_type().is_some_and(|t| t.is_dir()) && skip.iter().any(|s| e.file_name() == s.as_str()))
        })
        .threads(workers)
        .build_parallel();

    let shared = Mutex::new(Vec::<Found>::new());
    let mut builder = Collector { root: &root, opts, progress: progress.as_deref(), shared: &shared };
    if !opts.only {
        walker.visit(&mut builder);
    }
    let mut paths = shared.into_inner().unwrap();
    for rel in &opts.extra {
        let path = root.join(rel);
        let Some(known) = std::fs::metadata(&path).ok().filter(|m| m.is_file()) else { continue };
        if paths.iter().all(|found| found.1 != *rel) {
            let changed = known.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
            paths.push((path, rel.clone(), Some(known.len()), changed.map(|since| since.as_nanos() as u64)));
        }
    }
    paths.sort_unstable_by(|a, b| Path::new(&a.1).cmp(Path::new(&b.1)));
    if paths.len() > opts.max_files {
        log::warn!("file limit {} reached, the rest is skipped", opts.max_files);
        paths.truncate(opts.max_files);
    }

    let walk_ms = started.elapsed().as_millis();
    let t_load = Instant::now();
    let dir: Arc<Path> = Arc::from(root.as_path());
    let kept = opts.cache.as_deref().filter(|_| opts.reuse).and_then(|file| crate::store::Kept::read(file, opts));
    let (files, found): (Vec<SourceFile>, Vec<crate::store::Found>) = paths
        .par_iter()
        .map(|(path, rel, size, changed)| {
            let stamp = size.zip(*changed);
            let slot = kept.as_ref().and_then(|kept| kept.find(rel));
            let had =
                kept.as_ref().zip(slot.zip(stamp)).and_then(|(kept, (slot, stamp))| kept.file(slot, stamp, rel, &dir));
            let (file, deps) = match had {
                Some((file, deps)) => (file, Some(deps)),
                None => {
                    let mut f = load_file(path, rel.clone(), *size, opts);
                    if f.note.as_ref().is_none_or(|note| note.starts_with("truncated")) {
                        f.root = Some(dir.clone());
                    }
                    f.stamp = stamp.unwrap_or_default();
                    (f, None)
                }
            };
            if let Some(p) = &progress {
                p.loaded.fetch_add(1, Ordering::Relaxed);
            }
            (file, (deps, slot))
        })
        .unzip();
    let reused = found.iter().filter(|(deps, _)| deps.is_some()).count();
    let (kept_deps, reuse) = match kept {
        Some(kept) => crate::store::settle(kept, &files, found),
        None => (Vec::new(), None),
    };
    let text_bytes = files.iter().filter(|f| f.root.is_some()).map(|f| f.stamp.0).sum();

    let load_ms = t_load.elapsed().as_millis();
    let t_tree = Instant::now();
    let mut tree = Dir { name: name.clone(), rel_path: String::new(), ..Default::default() };
    let mut seat: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (idx, f) in files.iter().enumerate() {
        let mut dir = &mut tree;
        if let Some((dir_path, _)) = f.rel_path.rsplit_once('/') {
            let mut at = 0;
            for part in dir_path.split('/') {
                let rel = &dir_path[..at + part.len()];
                at += part.len() + 1;
                let pos = match dir.dirs.last() {
                    Some(last) if last.name == part => dir.dirs.len() - 1,
                    _ => match seat.get(rel) {
                        Some(&p) => p,
                        None => {
                            dir.dirs.push(Dir {
                                name: part.to_string(),
                                rel_path: rel.to_string(),
                                ..Default::default()
                            });
                            seat.insert(rel.to_string(), dir.dirs.len() - 1);
                            dir.dirs.len() - 1
                        }
                    },
                };
                dir = &mut dir.dirs[pos];
            }
        }
        dir.files.push(idx);
    }

    let tree_ms = t_tree.elapsed().as_millis();
    let t_index = Instant::now();
    let symbols = crate::refs::SymbolIndex::build(&files);
    let index_ms = t_index.elapsed().as_millis();
    let total_lines = files.iter().map(|f| f.line_count()).sum();
    Repo {
        root,
        name,
        tree,
        files,
        total_lines,
        scan_ms: started.elapsed().as_millis(),
        timings: ScanTimings { walk_ms, load_ms, tree_ms, index_ms },
        symbols,
        kept_deps,
        reused,
        text_bytes,
        reuse,
        stale: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalise_tabs_and_crlf() {
        let (t, starts, cols) = normalise("a\tb\r\nxy\n");
        assert_eq!(t, "a   b\nxy");
        assert_eq!(starts, vec![0, 6]);
        assert_eq!(cols, 5);
    }

    #[test]
    fn the_quick_way_and_the_long_way_give_the_same_lines() {
        let samples = [
            "",
            "\n",
            "one line",
            "two\nlines\n",
            "\u{feff}fn main() {}\n",
            "naïve ñandú → 日本語\nsecond\n\n",
            "a\tb\r\nxy\n",
            "\t\tindent\n  \tmixed\r\n",
            "\r\r\n",
            "last line without end\nend",
        ];
        for raw in samples {
            let long = normalise(raw);
            assert_eq!(normalise_owned(raw.to_string()), long, "{raw:?}");
            let plain = raw.strip_prefix('\u{feff}').unwrap_or(raw);
            if !plain.contains(['\r', '\t']) {
                assert_eq!(long.0, plain.strip_suffix('\n').unwrap_or(plain));
                assert_eq!(long.2 as usize, plain.lines().map(|line| line.chars().count()).max().unwrap_or(0));
            }
        }
    }

    #[test]
    fn a_file_that_grew_past_the_limit_is_too_large_even_if_its_size_said_otherwise() {
        let folder = std::env::temp_dir().join(format!("code-canvas-bounded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("big.rs");
        std::fs::write(&path, "x".repeat(101)).unwrap();
        assert_eq!(read_bounded(&path, 10, 100).unwrap().len(), 101, "one byte past the limit and no more");
        assert_eq!(read_bounded(&path, 10, 1000).unwrap().len(), 101);
        let opts = ScanOptions { max_file_bytes: 100, ..Default::default() };
        let file = load_file(&path, "big.rs".to_string(), Some(50), &opts);
        assert!(file.note.as_deref().is_some_and(|note| note.starts_with("too large")), "{:?}", file.note);
        let opts = ScanOptions { max_file_bytes: 101, ..Default::default() };
        assert!(load_file(&path, "big.rs".to_string(), Some(50), &opts).note.is_none());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_folded_filter_still_finds_every_word_and_triple_and_stays_small() {
        let text: String = (0..4000).map(|i| format!("fn item_{i}(value: u32) -> u32 {{ value * {i} }}\n")).collect();
        let (idents, threes) = filters(&text);
        assert!(idents.len().is_power_of_two() && threes.len().is_power_of_two());
        assert!((idents.len() + threes.len()) * 8 <= text.len() / 8, "{} and {} words", idents.len(), threes.len());
        let mut file = SourceFile::placeholder("a.rs".to_string(), String::new());
        (file.idents, file.threes) = (idents, threes);
        for i in (0..4000).step_by(7) {
            assert!(file.may_contain(&format!("item_{i}")));
            assert!(file.may_hold(format!("fn item_{i}(value").as_bytes()));
        }
        let missing = (0..200).filter(|i| !file.may_contain(&format!("absent_{i}_name"))).count();
        assert!(missing > 150, "only {missing} of 200 absent names were ruled out");
        let small = filters("fn a() {}\n");
        assert_eq!((small.0.len(), small.1.len()), (1, 1));
    }

    #[test]
    fn a_symbol_takes_24_bytes() {
        assert_eq!(std::mem::size_of::<crate::symbols::Symbol>(), 24);
    }

    #[test]
    fn a_binary_file_says_how_big_it_is() {
        assert_eq!(binary_note(None), "binary");
        assert_eq!(binary_note(Some(1)), "binary, 1 byte");
        assert_eq!(binary_note(Some(2048)), "binary, 2048 bytes");
        assert_eq!(binary_note(Some(250_000)), "binary, 244 KB");
        assert_eq!(binary_note(Some(64 << 20)), "binary, 64 MB");
    }

    #[test]
    fn scans_this_crate() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo = scan(root, &ScanOptions::default(), None);
        assert!(repo.files.iter().any(|f| f.rel_path == "src/scan.rs"));
        assert!(repo.tree.dirs.iter().any(|d| d.name == "src"));
        for (i, f) in repo.files.iter().enumerate() {
            assert_eq!(repo.file_index(&f.rel_path), Some(i), "{}", f.rel_path);
        }
        assert_eq!(repo.file_index("src/nope.rs"), None);
        let f = repo.files.iter().find(|f| f.name == "lib.rs").unwrap();
        assert_eq!(f.analysis.blocks.len(), f.line_count().div_ceil(syntax::BLOCK_LINES));
        let all: usize = (0..f.chunk_count()).map(|c| f.tokenize_chunk(c).lines()).sum();
        assert_eq!(all, f.line_count());
    }

    #[test]
    fn text_is_let_go_and_read_again() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut repo = scan(root, &ScanOptions::default(), None);
        let at = repo.file_index("src/scan.rs").unwrap();
        let (text, lines) = (repo.files[at].text().to_string(), repo.files[at].line_count());
        let absent = ["never", "written", "anywhere"].join("_");
        assert!(repo.files[at].may_contain(&absent), "nothing is ruled out while the text is at hand");
        assert!(repo.trim_text(0) > 0);
        assert!(repo.files[at].may_contain("trim_text") && !repo.files[at].may_contain(&absent));
        let unseen = absent.replace('_', "#~");
        assert!(repo.files[at].may_hold(b"pub fn trim_text(&mut self") && !repo.files[at].may_hold(unseen.as_bytes()));
        assert!(repo.files.iter().all(|f| !f.has_text() || f.note.is_some()));
        assert_eq!(repo.files[at].peek(|text, starts| (text.len(), starts.len())), (text.len(), lines));
        assert!(!repo.files[at].has_text(), "a look does not keep the text");
        assert_eq!(repo.files[at].text(), text);
        assert!(repo.files[at].has_text());
        assert_eq!(repo.files[at].line(lines + 5), "");

        repo.replace_source(at, "only this\nand this", &ScanOptions::default());
        assert_eq!(repo.trim_text(0), repo.trim_text(0), "nothing left to let go");
        assert_eq!(repo.files[at].line(1), "and this", "text given by hand is all there is: it stays");
    }

    #[test]
    fn the_classes_lens_shows_members_and_puts_the_file_back() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut repo = scan(root, &ScanOptions::default(), None);
        let at = repo.file_index("src/lens.rs").unwrap();
        let (lines, symbols) = (repo.files[at].line_count(), repo.files[at].analysis.symbols.len());
        let (shown, lensed, plain) = repo.lensed_file(at, &ScanOptions::default()).expect("lens.rs has types");
        assert_eq!(plain.lines().count(), lines);
        assert!(shown.line_count() < lines / 2, "{} of {lines} lines", shown.line_count());
        assert_eq!(shown.line_count(), lensed.rows.len());
        assert_eq!(shown.numbers.as_ref().map(|n| n.len()), Some(lensed.rows.len()));
        let lens_fn = shown.analysis.symbols.iter().position(|s| s.name_start != u32::MAX && s.line > 0);
        let named = lens_fn.map(|i| (shown.symbol_name(i).to_string(), shown.analysis.symbols[i]));
        let (name, symbol) = named.expect("a symbol is still named");
        assert!(shown.line(symbol.line as usize).contains(&name), "{name} sits on its row");
        let real = repo.put_file(at, shown);
        assert_eq!(real.line_count(), lines);
        assert!(repo.lensed_file(at, &ScanOptions::default()).is_none(), "a shown file is not lensed again");
        repo.reindex_symbols();
        let shown = repo.put_file(at, real);
        assert_eq!((repo.files[at].line_count(), repo.files[at].analysis.symbols.len()), (lines, symbols));
        assert!(shown.numbers.is_some());
        repo.reindex_symbols();
    }

    #[test]
    fn text_is_read_and_let_go_away_from_the_repo() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut repo = scan(root, &ScanOptions::default(), None);
        let at = repo.file_index("src/scan.rs").unwrap();
        let text = repo.files[at].text().to_string();
        assert!(repo.warm_job(at).is_none(), "text at hand needs no reading");
        repo.trim_text(0);
        assert!(!repo.files[at].has_text());

        let (next, jobs) = repo.warm_plan(0, repo.files.len(), 2);
        assert_eq!(jobs.len(), 2);
        assert!(next <= repo.files.len() && jobs.iter().all(|job| job.index < next));
        let job = repo.warm_job(at).unwrap();
        let read = job.read();
        assert!(read.bytes() >= text.len());
        assert!(!repo.put_text(at, job.serial + 1, job.read()), "an answer for another version is dropped");
        assert!(repo.put_text(at, job.serial, read));
        assert!(repo.files[at].has_text());
        assert_eq!(repo.files[at].text(), text);

        let held = repo.held_text();
        assert!(held.iter().any(|h| h.index as usize == at));
        assert!(pick_victims(held.clone(), usize::MAX).is_empty());
        let victims = pick_victims(held, 0);
        let mine = victims.iter().copied().find(|h| h.index as usize == at).unwrap();
        repo.files[at].used.store(mine.used + 1, Ordering::Relaxed);
        assert!(repo.give_up_text(&[mine]).is_empty(), "text looked at since it was picked stays");
        repo.files[at].used.store(mine.used, Ordering::Relaxed);
        repo.files[at].idents = Box::default();
        let gone = repo.give_up_text(&[mine]);
        assert_eq!(gone.len(), 1);
        assert!(!repo.files[at].has_text());
        let filters = gone.into_iter().next().unwrap().finish().unwrap();
        assert!(repo.set_filters(filters));
        assert!(repo.files[at].may_contain("give_up_text"));
        assert!(!repo.files[at].may_contain(&["never", "written", "anywhere"].join("_")));
    }

    #[test]
    fn victims_are_the_least_recently_used_until_a_quarter_is_free() {
        let held = |used, index| Held { used, index, bytes: 100, serial: 1 };
        let all = vec![held(5, 0), held(1, 1), held(3, 2), held(2, 3)];
        assert!(pick_victims(all.clone(), 400).is_empty());
        let going: Vec<u32> = pick_victims(all, 399).iter().map(|h| h.index).collect();
        assert_eq!(going, vec![1, 3], "down to three quarters of what may stay");
    }
    fn lone(rel: &str, lines: &[String]) -> Repo {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("no such folder");
        let mut repo = scan(&root, &ScanOptions::default(), None);
        repo.files = vec![build_file(rel.into(), &lines.join("\n"), &ScanOptions::default())];
        (repo.total_lines, repo.kept_deps) = (repo.files[0].line_count(), vec![None]);
        repo
    }

    fn same_as_rebuilt(repo: &Repo, lines: &[String], exact: bool) {
        let whole = build_file("a.rs".into(), &lines.join("\n"), &ScanOptions::default());
        let file = &repo.files[0];
        assert_eq!((file.text(), file.line_starts()), (whole.text(), whole.line_starts()));
        assert_eq!((file.max_cols, file.line_count()), (whole.max_cols, whole.line_count()));
        assert_eq!(repo.total_lines, whole.line_count());
        if exact {
            assert_eq!(file.analysis.blocks, whole.analysis.blocks);
            assert_eq!(file.analysis.chunk_in_comment, whole.analysis.chunk_in_comment);
        }
        assert_eq!(file.analysis.blocks.len(), whole.analysis.blocks.len());
        assert_eq!(file.analysis.chunk_in_comment.len(), whole.analysis.chunk_in_comment.len());
    }

    #[test]
    fn spliced_lines_end_up_as_a_whole_rebuild_would() {
        let mut lines: Vec<String> = (0..400)
            .map(|i| match i {
                120 => "/* opens here".to_string(),
                140 => "   closes here */".to_string(),
                i if i % 10 == 0 => format!("fn f{i}() {{"),
                i if i % 10 == 9 => "}".to_string(),
                i => format!("\tlet v{i} = \"{i}\";\r"),
            })
            .collect();
        let mut repo = lone("a.rs", &lines);
        let last = lines.len() - 1;
        let edits: [(usize, usize, Vec<&str>); 6] = [
            (200, 1, vec!["\tlet typed = 1;"]),
            (5, 0, vec!["fn new() {", "\t\tlet wider_than_anything_else_in_this_file_by_far = 0;", "}"]),
            (8, 3, vec![]),
            (130, 1, vec!["*/ let x = 2; /*"]),
            (0, 1, vec!["// first"]),
            (last, 1, vec!["}", "fn last() {}"]),
        ];
        for (first, old, new) in edits {
            let serial = repo.files[0].serial();
            assert!(repo.splice_lines(0, first, old, &new, &ScanOptions::default()).is_some());
            assert_ne!(repo.files[0].serial(), serial);
            lines.splice(first..first + old, new.iter().map(|l| l.to_string()));
            same_as_rebuilt(&repo, &lines, old == new.len());
            let file = &repo.files[0];
            let done = analysed("a.rs".into(), file.text().to_string(), file.line_starts().to_vec(), file.serial());
            assert!(repo.take_analysis(0, done).is_some());
            same_as_rebuilt(&repo, &lines, true);
            let whole = build_file("a.rs".into(), &lines.join("\n"), &ScanOptions::default());
            assert_eq!(repo.files[0].analysis.symbols, whole.analysis.symbols);
            assert_eq!(&*repo.files[0].names, &*whole.names);
        }
        assert_eq!(repo.reindex_symbols(), vec![0]);
    }

    #[test]
    fn a_splice_it_cannot_follow_is_refused_and_late_analysis_is_ignored() {
        let lines: Vec<String> = vec!["fn a() {}".into(), "fn b() {}".into()];
        let mut repo = lone("a.rs", &lines);
        let opts = ScanOptions::default();
        assert!(repo.splice_lines(0, 1, 2, &["x"], &opts).is_none(), "past the end");
        assert!(repo.splice_lines(0, 0, 2, &[], &opts).is_none(), "nothing left");
        assert!(repo.splice_lines(0, 0, 1, &["\u{feff}x"], &opts).is_none(), "a byte order mark");
        let file = &repo.files[0];
        let old = analysed("a.rs".into(), file.text().into(), file.line_starts().to_vec(), file.serial());
        assert!(repo.splice_lines(0, 1, 1, &["fn c() {}"], &opts).is_some());
        assert!(repo.take_analysis(0, old).is_none(), "made for the text before the edit");
        assert_eq!(repo.files[0].line(1), "fn c() {}");
    }
}
