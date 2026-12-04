use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use rayon::prelude::*;

use crate::deps::{DepKind, FileDeps};
use crate::scan::{filters, Repo, ScanOptions, SourceFile};
use crate::symbols::{Symbol, SymbolKind};
use crate::syntax::{Analysis, Block, TokenKind};

const MAGIC: &[u8; 4] = b"CCSC";
const FORMAT: u32 = include!(concat!(env!("OUT_DIR"), "/store_format.rs"));
const WHOLE: u64 = 512 << 20;
const BATCH: usize = 1024;
const ENTRY: usize = 4 + 8 + 8 + 8 + 4 + 4;

const SYMBOL_KINDS: [SymbolKind; 11] = [
    SymbolKind::Function,
    SymbolKind::Method,
    SymbolKind::Class,
    SymbolKind::Struct,
    SymbolKind::Enum,
    SymbolKind::Trait,
    SymbolKind::Interface,
    SymbolKind::Type,
    SymbolKind::Const,
    SymbolKind::Module,
    SymbolKind::Impl,
];

const TOKEN_KINDS: [TokenKind; 11] = [
    TokenKind::Keyword,
    TokenKind::Type,
    TokenKind::Function,
    TokenKind::Macro,
    TokenKind::String,
    TokenKind::Number,
    TokenKind::Comment,
    TokenKind::Punct,
    TokenKind::Ident,
    TokenKind::Heading,
    TokenKind::Text,
];

#[derive(Default)]
struct Out(Vec<u8>);

impl Out {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }

    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
    }

    fn words(&mut self, v: &[u64]) {
        self.u32(v.len() as u32);
        for word in v {
            self.u64(*word);
        }
    }
}

struct In<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let part = self.bytes.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(part)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    fn text(&mut self) -> Option<&'a str> {
        std::str::from_utf8(self.bytes()?).ok()
    }

    fn count(&mut self, size: usize) -> Option<usize> {
        let n = self.u32()? as usize;
        (n.checked_mul(size)? <= self.bytes.len().saturating_sub(self.at)).then_some(n)
    }

    fn words(&mut self) -> Option<Box<[u64]>> {
        let n = self.count(8)?;
        let raw = self.take(n * 8)?;
        Some(raw.chunks_exact(8).map(|w| u64::from_le_bytes(w.try_into().unwrap())).collect())
    }
}

fn made_with(opts: &ScanOptions) -> Vec<u8> {
    let mut out = Out::default();
    out.u32(FORMAT);
    out.bytes(env!("CARGO_PKG_VERSION").as_bytes());
    out.u32(crate::TAB_WIDTH as u32);
    out.u64(opts.max_file_bytes);
    out.u64(opts.max_lines as u64);
    out.0
}

pub fn names_hash<'a>(paths: impl Iterator<Item = &'a str>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for path in paths {
        for &byte in path.as_bytes().iter().chain(&[0u8]) {
            hash = (hash ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn encode_file(f: &SourceFile) -> (Vec<u8>, Option<(PathBuf, u32)>) {
    let analysis = &f.analysis;
    let later = match (&f.root, f.idents.is_empty() && f.has_text() && f.note.is_none()) {
        (Some(root), true) => Some((root.join(&f.rel_path), f.line_count() as u32)),
        _ => None,
    };
    let implemented: usize = f.implemented.iter().map(|(_, name)| 8 + name.len()).sum();
    let size = 41
        + f.note.as_ref().map_or(0, |note| 4 + note.len())
        + analysis.blocks.len() * 5
        + analysis.chunk_in_comment.len()
        + analysis.symbols.len() * 25
        + analysis.impl_traits.len() * 10
        + f.names.len()
        + implemented
        + (f.idents.len() + f.threes.len()) * 8;
    let mut out = Out(Vec::with_capacity(size));
    out.u32(f.line_count() as u32);
    out.u32(f.max_cols);
    match &f.note {
        Some(note) => {
            out.u8(1);
            out.bytes(note.as_bytes());
        }
        None => out.u8(0),
    }
    out.u32(analysis.blocks.len() as u32);
    for block in &analysis.blocks {
        out.u16(block.lo);
        out.u16(block.hi);
        out.u8(block.kind as u8);
    }
    out.u32(analysis.chunk_in_comment.len() as u32);
    for inside in &analysis.chunk_in_comment {
        out.u8(*inside as u8);
    }
    out.u32(analysis.symbols.len() as u32);
    for (symbol, at) in analysis.symbols.iter().zip(f.name_at.iter()) {
        out.u8(symbol.kind as u8);
        out.u32(symbol.name_start);
        out.u16(symbol.name_len);
        out.u16(symbol.col);
        out.u32(symbol.line);
        out.u32(symbol.body_end);
        out.u32(symbol.parent);
        out.u32(*at);
    }
    out.u32(analysis.impl_traits.len() as u32);
    for &(symbol, start, len) in &analysis.impl_traits {
        out.u32(symbol);
        out.u32(start);
        out.u16(len);
    }
    out.bytes(f.names.as_bytes());
    out.u32(f.implemented.len() as u32);
    for (symbol, name) in f.implemented.iter() {
        out.u32(*symbol);
        out.bytes(name.as_bytes());
    }
    if later.is_none() {
        let made;
        let (idents, threes) = match (f.idents.is_empty(), f.has_text()) {
            (true, true) => {
                made = filters(f.text());
                (&made.0, &made.1)
            }
            _ => (&f.idents, &f.threes),
        };
        out.words(idents);
        out.words(threes);
    }
    (out.0, later)
}

fn encode_deps(out: &mut Out, deps: &FileDeps, rank: &[u32]) {
    out.u32(deps.edges.len() as u32);
    for &(to, line, kind) in &deps.edges {
        out.u32(rank.get(to as usize).copied().unwrap_or(u32::MAX));
        out.u32(line);
        out.u8(kind.index() as u8);
    }
    out.u32(deps.unresolved);
    out.u32(deps.external);
    out.u32(deps.asked.len() as u32);
    for &key in &deps.asked {
        out.u32(key);
    }
}

fn decode_deps(part: &[u8]) -> Option<FileDeps> {
    let mut r = In { bytes: part, at: 0 };
    let n = r.count(9)?;
    let mut edges = Vec::with_capacity(n);
    for _ in 0..n {
        let (to, line) = (r.u32()?, r.u32()?);
        edges.push((to, line, *DepKind::ALL.get(r.u8()? as usize)?));
    }
    let (unresolved, external) = (r.u32()?, r.u32()?);
    let n = r.count(4)?;
    let mut asked = Vec::with_capacity(n);
    for _ in 0..n {
        asked.push(r.u32()?);
    }
    Some(FileDeps { edges, unresolved, external, asked })
}

fn decode(record: &[u8], rel_path: &str, root: &Arc<Path>, stamp: (u64, u64)) -> Option<SourceFile> {
    let mut r = In { bytes: record, at: 0 };
    let lines = r.u32()?;
    let max_cols = r.u32()?;
    let note = match r.u8()? {
        0 => None,
        _ => Some(r.text()?.to_string()),
    };
    let mut analysis = Analysis::default();
    let n = r.count(5)?;
    analysis.blocks.reserve_exact(n);
    for _ in 0..n {
        let (lo, hi) = (r.u16()?, r.u16()?);
        analysis.blocks.push(Block { lo, hi, kind: *TOKEN_KINDS.get(r.u8()? as usize)? });
    }
    let n = r.count(1)?;
    analysis.chunk_in_comment = r.take(n)?.iter().map(|&inside| inside != 0).collect();
    let symbols = r.count(25)?;
    analysis.symbols.reserve_exact(symbols);
    let mut name_at = Vec::with_capacity(symbols);
    for _ in 0..symbols {
        analysis.symbols.push(Symbol {
            kind: *SYMBOL_KINDS.get(r.u8()? as usize)?,
            name_start: r.u32()?,
            name_len: r.u16()?,
            col: r.u16()?,
            line: r.u32()?,
            body_end: r.u32()?,
            parent: r.u32()?,
        });
        name_at.push(r.u32()?);
    }
    let sound_parents =
        analysis.symbols.iter().enumerate().all(|(i, s)| s.parent == u32::MAX || (s.parent as usize) < i);
    if !sound_parents {
        return None;
    }
    let n = r.count(10)?;
    analysis.impl_traits.reserve_exact(n);
    for _ in 0..n {
        let traits = (r.u32()?, r.u32()?, r.u16()?);
        if traits.0 as usize >= symbols {
            return None;
        }
        analysis.impl_traits.push(traits);
    }
    let names: Box<str> = r.text()?.into();
    let whole = analysis.symbols.iter().zip(&name_at).all(|(symbol, at)| {
        let end = *at as usize + symbol.name_len as usize;
        names.is_char_boundary(*at as usize) && names.is_char_boundary(end) && end <= names.len()
    });
    if !whole {
        return None;
    }
    let n = r.count(8)?;
    let mut implemented = Vec::with_capacity(n);
    for _ in 0..n {
        let symbol = r.u32()?;
        if symbol as usize >= symbols {
            return None;
        }
        implemented.push((symbol, Box::<str>::from(r.text()?)));
    }
    let (idents, threes) = (r.words()?, r.words()?);
    if !idents.len().is_power_of_two() && !idents.is_empty() || !threes.len().is_power_of_two() && !threes.is_empty() {
        return None;
    }
    let mut file = SourceFile::kept(rel_path.to_string(), root.clone(), lines, max_cols, note, analysis);
    (file.names, file.name_at, file.implemented) = (names, name_at.into(), implemented.into());
    (file.idents, file.threes, file.stamp) = (idents, threes, stamp);
    Some(file)
}

fn wanted(f: &SourceFile) -> bool {
    f.stamp != (0, 0) && f.note.as_ref().is_none_or(|note| !note.starts_with("unreadable"))
}

fn read_at(file: &std::fs::File, buf: &mut [u8], at: u64) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < buf.len() {
            match file.seek_read(&mut buf[done..], at + done as u64)? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                n => done += n,
            }
        }
        Ok(())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buf, at)
    }
}

struct Entry {
    end: u32,
    stamp: (u64, u64),
    at: u64,
    file_len: u32,
    deps_len: u32,
}

pub struct Kept {
    file: std::fs::File,
    whole: Option<Vec<u8>>,
    paths: String,
    entries: Vec<Entry>,
    source: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
}

pub(crate) type Found = (Option<FileDeps>, Option<u32>);

impl Kept {
    pub fn read(path: &Path, opts: &ScanOptions) -> Option<Kept> {
        let file = std::fs::File::open(path).ok()?;
        let known = file.metadata().ok()?;
        let size = known.len();
        let made = made_with(opts);
        let mut head = vec![0u8; MAGIC.len() + 4 + made.len()];
        read_at(&file, &mut head, 0).ok()?;
        let mut r = In { bytes: &head, at: 0 };
        if r.take(4)? != MAGIC || r.bytes()? != made {
            return None;
        }
        let mut end = [0u8; 8];
        read_at(&file, &mut end, size.checked_sub(8)?).ok()?;
        let table_at = u64::from_le_bytes(end);
        if table_at < head.len() as u64 {
            return None;
        }
        let mut table = vec![0u8; usize::try_from((size - 8).checked_sub(table_at)?).ok()?];
        read_at(&file, &mut table, table_at).ok()?;
        let mut r = In { bytes: &table, at: 0 };
        let paths = r.text()?.to_string();
        let count = r.count(ENTRY)?;
        let mut entries = Vec::with_capacity(count);
        let (mut start, mut before) = (0usize, None::<usize>);
        for _ in 0..count {
            let (end, stamp) = (r.u32()?, (r.u64()?, r.u64()?));
            let (at, file_len, deps_len) = (r.u64()?, r.u32()?, r.u32()?);
            let stop = end as usize;
            if stop < start || !paths.is_char_boundary(stop) {
                return None;
            }
            if before.is_some_and(|from| paths[from..start] >= paths[start..stop]) {
                return None;
            }
            if at.checked_add(file_len as u64 + deps_len as u64).is_none_or(|last| last > table_at) {
                return None;
            }
            entries.push(Entry { end, stamp, at, file_len, deps_len });
            (before, start) = (Some(start), stop);
        }
        let whole = (size <= WHOLE).then(|| std::fs::read(path).ok()).flatten().filter(|all| all.len() as u64 == size);
        let modified = known.modified().ok();
        Some(Kept { file, whole, paths, entries, source: path.to_path_buf(), size, modified })
    }

    fn path(&self, slot: usize) -> &str {
        let start = slot.checked_sub(1).map_or(0, |before| self.entries[before].end as usize);
        &self.paths[start..self.entries[slot].end as usize]
    }

    pub(crate) fn find(&self, rel_path: &str) -> Option<u32> {
        let (mut low, mut high) = (0, self.entries.len());
        while low < high {
            let middle = (low + high) / 2;
            match self.path(middle).cmp(rel_path) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => return Some(middle as u32),
            }
        }
        None
    }

    pub(crate) fn file(
        &self,
        slot: u32,
        stamp: (u64, u64),
        rel_path: &str,
        root: &Arc<Path>,
    ) -> Option<(SourceFile, FileDeps)> {
        let entry = self.entries.get(slot as usize)?;
        if entry.stamp != stamp || entry.file_len == 0 {
            return None;
        }
        let (file_len, len) = (entry.file_len as usize, entry.file_len as usize + entry.deps_len as usize);
        let read;
        let record = match &self.whole {
            Some(whole) => {
                let at = usize::try_from(entry.at).ok()?;
                whole.get(at..at.checked_add(len)?)?
            }
            None => {
                let mut record = vec![0u8; len];
                read_at(&self.file, &mut record, entry.at).ok()?;
                read = record;
                &read
            }
        };
        let deps = decode_deps(&record[file_len..])?;
        let count = self.entries.len();
        if deps.edges.iter().any(|(to, _, _)| *to as usize >= count) {
            return None;
        }
        Some((decode(&record[..file_len], rel_path, root, stamp)?, deps))
    }
}

pub(crate) struct Reuse {
    source: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    old: Vec<(u64, u32, (u64, u64))>,
    hits: Vec<Option<u32>>,
    same_set: bool,
}

pub(crate) fn settle(kept: Kept, files: &[SourceFile], found: Vec<Found>) -> (Vec<Option<FileDeps>>, Option<Reuse>) {
    let mut new_of = vec![u32::MAX; kept.entries.len()];
    let mut changed = Vec::new();
    for (index, (_, slot)) in found.iter().enumerate() {
        match slot {
            Some(slot) => new_of[*slot as usize] = index as u32,
            None => crate::deps::path_keys(&files[index].rel_path, &mut changed),
        }
    }
    for (slot, _) in new_of.iter().enumerate().filter(|(_, new)| **new == u32::MAX) {
        crate::deps::path_keys(kept.path(slot), &mut changed);
    }
    changed.sort_unstable();
    changed.dedup();
    let hits: Vec<Option<u32>> = found.iter().map(|(deps, slot)| deps.as_ref().and(*slot)).collect();
    let remap = |deps: Option<FileDeps>| {
        let mut deps = deps?;
        if deps.asked.iter().any(|key| changed.binary_search(key).is_ok()) {
            return None;
        }
        for edge in &mut deps.edges {
            edge.0 = new_of.get(edge.0 as usize).copied().filter(|to| *to != u32::MAX)?;
        }
        deps.edges.sort_unstable_by_key(|&(to, line, kind)| (to, line, kind.index()));
        Some(deps)
    };
    let kept_deps = found.into_iter().map(|(deps, _)| remap(deps)).collect();
    let old = kept.entries.iter().map(|e| (e.at, e.file_len, e.stamp)).collect();
    let (source, size, modified, same_set) = (kept.source, kept.size, kept.modified, changed.is_empty());
    (kept_deps, Some(Reuse { source, size, modified, old, hits, same_set }))
}

enum Part {
    Absent,
    Fresh(Vec<u8>, Option<(PathBuf, u32)>),
    Old(u64, u32),
}

pub struct Pending {
    path: PathBuf,
    made: Vec<u8>,
    most: u64,
    touch: bool,
    order: Vec<u32>,
    paths: String,
    ends: Vec<u32>,
    stamps: Vec<(u64, u64)>,
    parts: Vec<Part>,
    old: Option<(PathBuf, u64, Option<SystemTime>)>,
}

pub fn prepare(repo: &mut Repo, opts: &ScanOptions) -> Option<Pending> {
    repo.kept_deps = Vec::new();
    let reuse = repo.reuse.take().filter(|reuse| reuse.hits.len() == repo.files.len());
    let mut pending = Pending {
        path: opts.cache.clone()?,
        made: made_with(opts),
        most: opts.max_file_bytes,
        touch: true,
        order: Vec::new(),
        paths: String::new(),
        ends: Vec::new(),
        stamps: Vec::new(),
        parts: Vec::new(),
        old: None,
    };
    let unchanged = reuse.as_ref().is_some_and(|reuse| {
        reuse.same_set && repo.files.iter().zip(&reuse.hits).all(|(f, hit)| hit.is_some() || !wanted(f))
    });
    if unchanged {
        return Some(pending);
    }
    let files = &repo.files;
    let mut order: Vec<u32> = (0..files.len() as u32).collect();
    order.par_sort_unstable_by(|&a, &b| files[a as usize].rel_path.cmp(&files[b as usize].rel_path));
    pending.parts = order
        .par_iter()
        .map(|&index| {
            let f = &files[index as usize];
            if !wanted(f) {
                return Part::Absent;
            }
            let old = reuse.as_ref().and_then(|reuse| {
                let (at, len, stamp) = reuse.old[reuse.hits[index as usize]? as usize];
                (stamp == f.stamp && len > 0).then_some(Part::Old(at, len))
            });
            old.unwrap_or_else(|| {
                let (record, later) = encode_file(f);
                Part::Fresh(record, later)
            })
        })
        .collect();
    pending.paths.reserve_exact(order.iter().map(|&index| files[index as usize].rel_path.len()).sum());
    pending.ends.reserve_exact(order.len());
    pending.stamps.reserve_exact(order.len());
    for &index in &order {
        let f = &files[index as usize];
        pending.paths.push_str(&f.rel_path);
        pending.ends.push(pending.paths.len() as u32);
        pending.stamps.push(f.stamp);
    }
    (pending.touch, pending.order) = (false, order);
    pending.old = reuse.map(|reuse| (reuse.source, reuse.size, reuse.modified));
    Some(pending)
}

impl Pending {
    pub fn write(self, deps: &[FileDeps]) -> std::io::Result<bool> {
        if self.touch {
            let kept = std::fs::File::options().write(true).open(&self.path)?;
            kept.set_modified(SystemTime::now())?;
            return Ok(false);
        }
        let copies = self.parts.iter().any(|part| matches!(part, Part::Old(..)));
        let old = match &self.old {
            Some((source, size, modified)) if copies => {
                let old = std::fs::File::open(source)?;
                let known = old.metadata()?;
                if known.len() != *size || known.modified().ok() != *modified {
                    return Ok(false);
                }
                Some(old)
            }
            _ => None,
        };
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let unfinished = self.path.with_extension(format!("unfinished-{}", std::process::id()));
        let written = self.write_to(&unfinished, old.as_ref(), deps);
        drop(old);
        match written.and_then(|()| std::fs::rename(&unfinished, &self.path)) {
            Ok(()) => Ok(true),
            Err(why) => {
                let _ = std::fs::remove_file(&unfinished);
                Err(why)
            }
        }
    }

    fn tail(&self, slot: usize) -> Vec<u8> {
        let Part::Fresh(_, Some((path, lines))) = &self.parts[slot] else { return Vec::new() };
        let made = crate::scan::filters_on_disk(path, self.stamps[slot].0, self.most, *lines as usize);
        let (idents, threes) = made.as_ref().map_or((&[][..], &[][..]), |(idents, threes)| (&idents[..], &threes[..]));
        let mut out = Out(Vec::with_capacity(8 + (idents.len() + threes.len()) * 8));
        out.words(idents);
        out.words(threes);
        out.0
    }

    fn write_to(&self, unfinished: &Path, old: Option<&std::fs::File>, deps: &[FileDeps]) -> std::io::Result<()> {
        use std::io::Write;
        let mut rank = vec![u32::MAX; self.order.len()];
        for (at, &index) in self.order.iter().enumerate() {
            rank[index as usize] = at as u32;
        }
        let mut file = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(unfinished)?);
        let mut head = Out::default();
        head.0.extend_from_slice(MAGIC);
        head.bytes(&self.made);
        file.write_all(&head.0)?;
        let mut at = head.0.len() as u64;
        let mut table = Out(Vec::with_capacity(8 + self.paths.len() + self.order.len() * ENTRY));
        table.bytes(self.paths.as_bytes());
        table.u32(self.order.len() as u32);
        let (mut copied, mut part) = (Vec::new(), Out::default());
        let nothing = FileDeps::default();
        for (batch, indices) in self.order.chunks(BATCH).enumerate() {
            let first = batch * BATCH;
            let tails: Vec<Vec<u8>> =
                (first..first + indices.len()).into_par_iter().map(|slot| self.tail(slot)).collect();
            for ((slot, &index), tail) in (first..).zip(indices).zip(tails) {
                let file_len = match &self.parts[slot] {
                    Part::Absent => 0,
                    Part::Fresh(record, _) => {
                        file.write_all(record)?;
                        file.write_all(&tail)?;
                        record.len() + tail.len()
                    }
                    Part::Old(from, len) => {
                        let old = old.ok_or(std::io::ErrorKind::NotFound)?;
                        copied.resize(*len as usize, 0);
                        read_at(old, &mut copied, *from)?;
                        file.write_all(&copied)?;
                        copied.len()
                    }
                };
                part.0.clear();
                if file_len > 0 {
                    encode_deps(&mut part, deps.get(index as usize).unwrap_or(&nothing), &rank);
                    file.write_all(&part.0)?;
                }
                table.u32(self.ends[slot]);
                table.u64(self.stamps[slot].0);
                table.u64(self.stamps[slot].1);
                table.u64(at);
                table.u32(file_len as u32);
                table.u32(part.0.len() as u32);
                at += (file_len + part.0.len()) as u64;
            }
        }
        file.write_all(&table.0)?;
        file.write_all(&at.to_le_bytes())?;
        file.into_inner().map_err(|e| e.into_error())?.sync_data().ok();
        Ok(())
    }
}

pub fn keep(repo: &mut Repo, deps: &[FileDeps], opts: &ScanOptions) -> std::io::Result<bool> {
    match prepare(repo, opts) {
        Some(pending) => pending.write(deps),
        None => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::scan;

    #[test]
    fn a_folder_opened_again_reads_only_what_changed() {
        let folder = std::env::temp_dir().join(format!("code-canvas-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("src")).unwrap();
        let put = |name: &str, text: &str| std::fs::write(folder.join("src").join(name), text).unwrap();
        put("a.rs", "mod b;\n\nfn main() {\n    b::go();\n}\n");
        put("b.rs", "pub fn go() {}\n");
        put("notes.txt", "nothing here\n");
        let opts = ScanOptions { cache: Some(folder.join("kept.bin")), ..Default::default() };
        let open = |opts: &ScanOptions| opened(&folder.join("src"), opts);

        let (first, first_deps, _) = open(&opts);
        assert_eq!((first.reused, first.files.len()), (0, 3));
        assert_eq!(first_deps.edges.len(), 1, "a.rs declares the module b.rs is");

        let (again, again_deps, reused_deps) = open(&opts);
        assert_eq!((again.reused, reused_deps), (3, 3));
        assert!(again.files.iter().all(|f| !f.has_text()), "no file was opened");
        assert_eq!(again_deps.edges, first_deps.edges);
        assert_eq!(again.symbols.count, first.symbols.count);
        assert_eq!(again.symbols.defs("go").len(), 1);
        for (was, is) in first.files.iter().zip(&again.files) {
            assert_eq!((was.line_count(), was.max_cols), (is.line_count(), is.max_cols));
            assert_eq!(was.analysis.blocks, is.analysis.blocks);
            assert_eq!(was.analysis.symbols, is.analysis.symbols);
            assert_eq!(was.text(), is.text(), "and the text is there when it is asked for");
        }
        assert!(again.files[1].may_contain("go") && again.files[1].may_hold(b"pub fn go"));

        put("b.rs", "pub fn go() {}\n\npub fn stop() {}\n");
        let (changed, _, reused_deps) = open(&opts);
        assert_eq!((changed.reused, reused_deps), (2, 2), "only the file that changed was read");
        assert_eq!(changed.symbols.defs("stop").len(), 1);

        put("c.rs", "pub fn more() {}\n");
        let (grown, grown_deps, reused_deps) = open(&opts);
        assert_eq!((grown.reused, reused_deps), (3, 3), "no import was looking for the new file");
        assert_eq!(grown_deps.edges, crate::deps::analyze(&grown).edges);
        assert_eq!(grown_deps.edges.len(), 1);

        std::fs::remove_file(folder.join("src").join("c.rs")).unwrap();
        let (shrunk, shrunk_deps, reused_deps) = open(&opts);
        assert_eq!((shrunk.files.len(), shrunk.reused, reused_deps), (3, 3, 3));
        assert_eq!(shrunk_deps.edges, crate::deps::analyze(&shrunk).edges);

        let fresh = ScanOptions { reuse: false, ..opts.clone() };
        assert_eq!(open(&fresh).0.reused, 0, "asked to read everything again");
        let _ = std::fs::remove_dir_all(&folder);
    }

    fn opened(root: &Path, opts: &ScanOptions) -> (crate::scan::Repo, crate::deps::Deps, usize) {
        let mut repo = scan(root, opts, None);
        let reused_deps = repo.kept_deps.iter().filter(|kept| kept.is_some()).count();
        let (deps, per_file) = crate::deps::analyze_keeping(&mut repo);
        keep(&mut repo, &per_file, opts).unwrap();
        (repo, deps, reused_deps)
    }

    #[test]
    fn a_file_an_import_was_looking_for_is_linked_when_it_appears_and_unlinked_when_it_goes() {
        let folder = std::env::temp_dir().join(format!("code-canvas-store-asked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("src")).unwrap();
        let src = folder.join("src");
        std::fs::write(src.join("a.rs"), "mod d;\n\nfn main() {}\n").unwrap();
        std::fs::write(src.join("b.rs"), "pub fn go() {}\n").unwrap();
        let opts = ScanOptions { cache: Some(folder.join("kept.bin")), ..Default::default() };
        let (_, deps, _) = opened(&src, &opts);
        assert!(deps.edges.is_empty());

        std::fs::write(src.join("d.rs"), "pub fn found() {}\n").unwrap();
        let (grown, deps, reused_deps) = opened(&src, &opts);
        assert_eq!((grown.reused, reused_deps), (2, 1), "a.rs asked for d.rs, so only b.rs keeps its links");
        assert_eq!(deps.edges.len(), 1);
        assert_eq!(deps.edges, crate::deps::analyze(&grown).edges);

        let (again, deps, reused_deps) = opened(&src, &opts);
        assert_eq!((again.reused, reused_deps), (3, 3));
        assert_eq!(deps.edges.len(), 1, "the kept link points at the right file");
        assert_eq!(deps.edges, crate::deps::analyze(&again).edges);

        std::fs::remove_file(src.join("d.rs")).unwrap();
        let (shrunk, deps, reused_deps) = opened(&src, &opts);
        assert_eq!((shrunk.reused, reused_deps), (2, 1));
        assert!(deps.edges.is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_store_written_in_parts_reads_back_the_same() {
        let folder = std::env::temp_dir().join(format!("code-canvas-store-parts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("src").join("deep")).unwrap();
        let src = folder.join("src");
        std::fs::write(src.join("lib.rs"), "mod deep;\nmod z;\n\npub fn top() {}\n").unwrap();
        std::fs::write(src.join("deep").join("mod.rs"), "pub fn under() {}\n").unwrap();
        std::fs::write(src.join("z.rs"), "use crate::deep;\npub fn last() {}\n").unwrap();
        std::fs::write(src.join("deep.txt"), "plain words\n").unwrap();
        let opts = ScanOptions { cache: Some(folder.join("kept.bin")), ..Default::default() };
        let (first, first_deps, _) = opened(&src, &opts);
        std::fs::write(src.join("z.rs"), "use crate::deep;\npub fn last() {}\npub fn later() {}\n").unwrap();
        let (_, _, _) = opened(&src, &opts);
        let (again, again_deps, reused_deps) = opened(&src, &opts);
        assert_eq!((again.reused, reused_deps), (first.files.len(), first.files.len()));
        assert_eq!(again_deps.edges, first_deps.edges);
        assert_eq!(again.symbols.defs("later").len(), 1);
        for (was, is) in first.files.iter().zip(&again.files) {
            assert_eq!(was.rel_path, is.rel_path);
            assert_eq!(was.text(), is.text().replace("\npub fn later() {}", ""));
        }
        let kept = Kept::read(opts.cache.as_ref().unwrap(), &opts).unwrap();
        let paths: Vec<&str> = (0..kept.entries.len()).map(|slot| kept.path(slot)).collect();
        assert!(paths.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(paths.iter().all(|path| kept.find(path).is_some()) && kept.find("nope.rs").is_none());
        let _ = std::fs::remove_dir_all(&folder);
    }

    fn crafted(opts: &ScanOptions, at: u64, len: u32) -> Vec<u8> {
        let mut out = Out::default();
        out.0.extend_from_slice(MAGIC);
        out.bytes(&made_with(opts));
        let table_at = out.0.len() as u64;
        out.bytes(b"a.rs");
        out.u32(1);
        out.u32(4);
        out.u64(1);
        out.u64(2);
        out.u64(at);
        out.u32(len);
        out.u32(0);
        out.u64(table_at);
        out.0
    }

    #[test]
    fn a_cache_with_a_record_far_past_its_end_is_refused_without_panicking() {
        let folder = std::env::temp_dir().join(format!("code-canvas-store-crafted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let opts = ScanOptions::default();
        let path = folder.join("crafted.bin");
        std::fs::write(&path, crafted(&opts, u64::MAX - 1, 10)).unwrap();
        assert!(Kept::read(&path, &opts).is_none());
        std::fs::write(&path, crafted(&opts, 0, 10)).unwrap();
        assert!(Kept::read(&path, &opts).is_some(), "a sane table is still read");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_file_edited_before_its_record_is_written_gets_filters_that_say_maybe() {
        let folder = std::env::temp_dir().join(format!("code-canvas-store-late-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("src")).unwrap();
        let src = folder.join("src");
        std::fs::write(src.join("a.rs"), "mod b;\n\nfn main() {\n    b::go();\n}\n").unwrap();
        std::fs::write(src.join("b.rs"), "pub fn go() {}\n").unwrap();
        let opts = ScanOptions { cache: Some(folder.join("kept.bin")), ..Default::default() };
        let mut repo = scan(&src, &opts, None);
        let (_, per_file) = crate::deps::analyze_keeping(&mut repo);
        let pending = prepare(&mut repo, &opts).unwrap();
        std::fs::write(src.join("b.rs"), "pub fn go() {}\npub fn gone() {}\n").unwrap();
        assert!(pending.write(&per_file).unwrap());
        let root: Arc<Path> = Arc::from(src.as_path());
        let kept = Kept::read(opts.cache.as_ref().unwrap(), &opts).unwrap();
        let stamp = |name: &str| repo.files.iter().find(|f| f.rel_path == name).unwrap().stamp;
        let (a, _) = kept.file(kept.find("a.rs").unwrap(), stamp("a.rs"), "a.rs", &root).unwrap();
        let (b, _) = kept.file(kept.find("b.rs").unwrap(), stamp("b.rs"), "b.rs", &root).unwrap();
        assert!(!a.idents.is_empty() && !a.threes.is_empty());
        assert!(b.idents.is_empty() && b.threes.is_empty() && b.may_contain("gone"));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_record_whose_links_point_outside_is_refused() {
        let folder = std::env::temp_dir().join(format!("code-canvas-store-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("src")).unwrap();
        std::fs::write(folder.join("src").join("a.rs"), "mod b;\n\nfn main() {\n    b::go();\n}\n").unwrap();
        std::fs::write(folder.join("src").join("b.rs"), "pub fn go() {}\n").unwrap();
        let opts = ScanOptions { cache: Some(folder.join("kept.bin")), ..Default::default() };
        let mut repo = scan(&folder.join("src"), &opts, None);
        let (_, per_file) = crate::deps::analyze_keeping(&mut repo);
        keep(&mut repo, &per_file, &opts).unwrap();
        let root: Arc<Path> = Arc::from(folder.join("src").as_path());
        let kept = Kept::read(&opts.cache.clone().unwrap(), &opts).unwrap();
        let stamp = repo.files[0].stamp;
        assert!(kept.file(kept.find("a.rs").unwrap(), stamp, "a.rs", &root).is_some());

        let mut bad = FileDeps::default();
        bad.edges.push((99, 1, DepKind::ALL[0]));
        let mut again = scan(&folder.join("src"), &ScanOptions { reuse: false, ..opts.clone() }, None);
        keep(&mut again, &[bad, FileDeps::default()], &opts).unwrap();
        let kept = Kept::read(&opts.cache.clone().unwrap(), &opts).unwrap();
        assert!(kept.file(0, stamp, "a.rs", &root).is_none(), "an edge to a file that is not there");
        assert!(kept.file(1, repo.files[1].stamp, "b.rs", &root).is_some());

        assert!(!repo.files[0].analysis.symbols.is_empty());
        repo.files[0].analysis.symbols[0].parent = 7;
        let record = encode_file(&repo.files[0]).0;
        assert!(decode(&record, "a.rs", &root, stamp).is_none(), "a parent that does not exist");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
