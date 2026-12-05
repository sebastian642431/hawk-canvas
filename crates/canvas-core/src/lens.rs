use crate::symbols::{Dialect, Symbol, SymbolKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Type,
    Method,
    Function,
    Field,
    Fold,
    Blank,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vis {
    Public,
    Protected,
    Package,
    Private,
}

impl Vis {
    pub fn mark(self) -> char {
        match self {
            Vis::Public => '+',
            Vis::Protected => '#',
            Vis::Package => '~',
            Vis::Private => '-',
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    pub line: u32,
    pub part: Part,
    pub vis: Option<Vis>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub line: u32,
    pub part: Part,
    pub vis: Option<Vis>,
    pub col: u16,
}

pub struct Lensed {
    pub text: String,
    pub rows: Vec<Row>,
    pub types: Vec<(u32, String)>,
}

fn line_at<'a>(text: &'a str, starts: &[u32], i: usize) -> &'a str {
    let start = starts.get(i).map_or(text.len(), |&s| s as usize).min(text.len());
    let end = starts.get(i + 1).map_or(text.len(), |&s| s as usize).clamp(start, text.len());
    text[start..end].trim_end_matches(['\n', '\r'])
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

const MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "internal",
    "static",
    "readonly",
    "async",
    "abstract",
    "override",
    "declare",
    "export",
    "default",
    "final",
    "const",
    "virtual",
    "sealed",
    "open",
    "mut",
    "let",
    "var",
    "val",
    "fn",
    "func",
    "def",
    "get",
    "set",
];

fn words_before_name(line: &str) -> (Vec<&str>, &str) {
    let mut rest = line.trim_start();
    let mut words = Vec::new();
    loop {
        let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
        let word = &rest[..end];
        let spaced = rest[end..].starts_with([' ', '\t']);
        if end == 0 || !spaced || !MODIFIERS.contains(&word) {
            return (words, rest);
        }
        words.push(word);
        rest = rest[end..].trim_start();
    }
}

fn name_from(rest: &str) -> &str {
    let end = rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '#' | '$'))).unwrap_or(rest.len());
    &rest[..end]
}

struct Context {
    dialect: Dialect,
    open: bool,
    section: Option<Vis>,
}

fn visibility(line: &str, name: Option<&str>, at: &Context) -> Option<Vis> {
    let trimmed = line.trim_start();
    let (words, rest) = words_before_name(trimmed);
    let name = name.unwrap_or_else(|| name_from(rest));
    let said = |word: &str| words.contains(&word);
    Some(match at.dialect {
        Dialect::Rust if trimmed.starts_with("pub(") => Vis::Package,
        Dialect::Rust if trimmed.starts_with("pub ") || at.open => Vis::Public,
        Dialect::Rust => Vis::Private,
        Dialect::Js if said("private") || name.starts_with('#') => Vis::Private,
        Dialect::Js if said("protected") => Vis::Protected,
        Dialect::Js => Vis::Public,
        Dialect::Python if name.starts_with("__") && !name.ends_with("__") => Vis::Private,
        Dialect::Python if name.starts_with('_') && !name.starts_with("__") => Vis::Protected,
        Dialect::Python => Vis::Public,
        Dialect::Go if name.starts_with(|c: char| c.is_uppercase()) => Vis::Public,
        Dialect::Go => Vis::Package,
        Dialect::CFamily if said("private") => Vis::Private,
        Dialect::CFamily if said("protected") => Vis::Protected,
        Dialect::CFamily if said("public") || at.open => Vis::Public,
        Dialect::CFamily if said("internal") => Vis::Package,
        Dialect::CFamily => at.section.unwrap_or(Vis::Package),
        Dialect::None => return None,
    })
}

fn is_header(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Class
            | SymbolKind::Struct
            | SymbolKind::Enum
            | SymbolKind::Trait
            | SymbolKind::Interface
            | SymbolKind::Type
            | SymbolKind::Impl
            | SymbolKind::Module
    )
}

fn holds_fields(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Class | SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Interface | SymbolKind::Trait
    )
}

fn in_callable(symbols: &[Symbol], mut parent: u32) -> bool {
    let mut steps = 0;
    while let Some(up) = symbols.get(parent as usize) {
        if up.kind.is_callable() {
            return true;
        }
        parent = up.parent;
        steps += 1;
        if steps > 64 {
            break;
        }
    }
    false
}

fn section_label(trimmed: &str) -> Option<Vis> {
    match trimmed.trim_end().strip_suffix(':')?.trim_end() {
        "public" => Some(Vis::Public),
        "protected" => Some(Vis::Protected),
        "private" => Some(Vis::Private),
        _ => None,
    }
}

fn skipped(trimmed: &str, dialect: Dialect) -> bool {
    let comment = trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*');
    let hash = trimmed.starts_with('#') && dialect != Dialect::Js;
    let attribute = trimmed.starts_with('@') || (trimmed.starts_with('[') && dialect == Dialect::CFamily);
    let punct = trimmed.chars().all(|c| matches!(c, '{' | '}' | '(' | ')' | '[' | ']' | ';' | ',' | ' '));
    let python = dialect == Dialect::Python
        && (trimmed.starts_with(['"', '\''])
            || !trimmed.contains([':', '='])
            || ["if ", "for ", "while ", "with ", "try", "return", "pass", "raise "]
                .iter()
                .any(|k| trimmed.starts_with(k)));
    trimmed.is_empty() || comment || hash || attribute || punct || python
}

fn fields(text: &str, starts: &[u32], symbols: &[Symbol], at: usize, dialect: Dialect, out: &mut [Option<Kept>]) {
    let owner = &symbols[at];
    let end = (owner.body_end as usize).min(starts.len());
    let first = owner.line as usize + 1;
    if first >= end {
        return;
    }
    let mut covered = vec![false; end - first];
    for child in symbols.iter().filter(|s| s.parent == at as u32) {
        for line in (child.line as usize).max(first)..(child.body_end as usize).min(end) {
            covered[line - first] = true;
        }
    }
    let header = line_at(text, starts, owner.line as usize);
    let open = match dialect {
        Dialect::Rust => matches!(owner.kind, SymbolKind::Trait | SymbolKind::Enum),
        _ => matches!(owner.kind, SymbolKind::Interface | SymbolKind::Enum),
    };
    let struct_default = dialect == Dialect::CFamily && header.trim_start().starts_with("struct ");
    let mut at_ctx = Context {
        dialect,
        open,
        section: (dialect == Dialect::CFamily).then_some(if struct_default { Vis::Public } else { Vis::Package }),
    };
    let mut quoted: Option<&str> = None;
    let mut candidates = Vec::new();
    for line in first..end {
        let raw = line_at(text, starts, line);
        let trimmed = raw.trim();
        if dialect == Dialect::Python {
            if let Some(quote) = quoted {
                if trimmed.contains(quote) {
                    quoted = None;
                }
                continue;
            }
            if let Some(quote) = ["\"\"\"", "'''"].into_iter().find(|q| trimmed.starts_with(q)) {
                if trimmed.matches(quote).count() == 1 {
                    quoted = Some(quote);
                }
                continue;
            }
        }
        if covered[line - first] {
            continue;
        }
        if dialect == Dialect::CFamily {
            if let Some(vis) = section_label(trimmed) {
                candidates.push((line, usize::MAX, Some(vis)));
                continue;
            }
        }
        if skipped(trimmed, dialect) {
            continue;
        }
        candidates.push((line, indent_of(raw), None));
    }
    let Some(depth) = candidates.iter().filter(|c| c.2.is_none()).map(|c| c.1).min() else { return };
    for (line, indent, section) in candidates {
        if let Some(vis) = section {
            at_ctx.section = Some(vis);
            continue;
        }
        if indent != depth || out[line].is_some() {
            continue;
        }
        let vis = visibility(line_at(text, starts, line), None, &at_ctx);
        out[line] = Some(Kept { line: line as u32, part: Part::Field, vis });
    }
}

pub fn select(text: &str, starts: &[u32], symbols: &[Symbol], dialect: Dialect) -> Vec<Kept> {
    let count = starts.len();
    let mut out: Vec<Option<Kept>> = vec![None; count];
    for (at, symbol) in symbols.iter().enumerate() {
        let line = symbol.line as usize;
        if line >= count || in_callable(symbols, symbol.parent) {
            continue;
        }
        let parent = symbols.get(symbol.parent as usize);
        let part = match symbol.kind {
            kind if is_header(kind) => Part::Type,
            SymbolKind::Method => Part::Method,
            SymbolKind::Function if parent.is_some_and(|p| p.kind.is_container()) => Part::Method,
            SymbolKind::Function => Part::Function,
            _ => Part::Field,
        };
        let vis = match part {
            Part::Type => None,
            _ => {
                let open = parent.is_some_and(|p| {
                    let header = line_at(text, starts, p.line as usize);
                    match dialect {
                        Dialect::Rust => {
                            p.kind == SymbolKind::Trait || (p.kind == SymbolKind::Impl && header.contains(" for "))
                        }
                        _ => p.kind == SymbolKind::Interface,
                    }
                });
                let name = (symbol.name_start != u32::MAX).then(|| symbol.name(text));
                let ctx = Context { dialect, open, section: None };
                visibility(line_at(text, starts, line), name, &ctx)
            }
        };
        if out[line].is_none_or(|kept| part == Part::Type && kept.part != Part::Type) {
            out[line] = Some(Kept { line: line as u32, part, vis });
        }
        if holds_fields(symbol.kind) {
            fields(text, starts, symbols, at, dialect, &mut out);
        }
    }
    out.into_iter().flatten().collect()
}

pub fn lens(text: &str, starts: &[u32], symbols: &[Symbol], dialect: Dialect) -> Option<Lensed> {
    let kept = select(text, starts, symbols, dialect);
    if kept.is_empty() {
        return None;
    }
    let count = starts.len() as u32;
    let mut lines: Vec<String> = Vec::with_capacity(kept.len() * 2);
    let mut rows = Vec::with_capacity(kept.len() * 2);
    let gap = |from: u32, to: u32, col: usize, lines: &mut Vec<String>, rows: &mut Vec<Row>| {
        if from >= to {
            return;
        }
        if (from..to).all(|line| line_at(text, starts, line as usize).trim().is_empty()) {
            rows.push(Row { line: from, part: Part::Blank, vis: None, col: 0 });
            lines.push(String::new());
            return;
        }
        let n = to - from;
        let said = if n == 1 { "1 line".to_string() } else { format!("{n} lines") };
        rows.push(Row { line: from, part: Part::Fold, vis: None, col: col.min(u16::MAX as usize) as u16 });
        lines.push(format!("{}··· {said} ···", " ".repeat(col)));
    };
    let mut next = 0u32;
    for keep in &kept {
        let raw = line_at(text, starts, keep.line as usize);
        let col = indent_of(raw);
        gap(next, keep.line, col, &mut lines, &mut rows);
        rows.push(Row { line: keep.line, part: keep.part, vis: keep.vis, col: col.min(u16::MAX as usize) as u16 });
        lines.push(raw.to_string());
        next = keep.line + 1;
    }
    gap(next, count, 0, &mut lines, &mut rows);
    let types = symbols
        .iter()
        .filter(|s| is_header(s.kind) && s.kind != SymbolKind::Impl && s.name_start != u32::MAX)
        .filter_map(|s| rows.iter().position(|row| row.line == s.line && row.part == Part::Type).map(|row| (row, s)))
        .map(|(row, s)| (row as u32, s.name(text).to_string()))
        .collect();
    Some(Lensed { text: lines.join("\n"), rows, types })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{self, Lang};

    fn kept(src: &str, path: &str) -> Vec<(String, Part, Option<char>)> {
        let (text, starts, _) = crate::scan::normalise(src);
        let dialect = Dialect::from_path(path);
        let a = syntax::analyze(&text, &starts, Lang::from_path(path), dialect);
        select(&text, &starts, &a.symbols, dialect)
            .into_iter()
            .map(|k| (line_at(&text, &starts, k.line as usize).trim().to_string(), k.part, k.vis.map(Vis::mark)))
            .collect()
    }

    fn has(all: &[(String, Part, Option<char>)], line: &str, part: Part, mark: Option<char>) {
        assert!(
            all.iter().any(|k| k.0 == line && k.1 == part && k.2 == mark),
            "{line} {part:?} {mark:?} missing: {all:?}"
        );
    }

    #[test]
    fn rust_keeps_types_fields_and_methods() {
        let src = "\
use std::fmt;

/// An atlas.
#[derive(Debug)]
pub struct Atlas {
    pub size: u32,
    pub(crate) pages: Vec<u8>,
    hidden: bool,
}

impl Atlas {
    pub fn new(size: u32) -> Self {
        let inner = |x: u32| x + 1;
        Atlas { size: inner(size), pages: Vec::new(), hidden: false }
    }

    fn draw(&self) {}
}

pub enum Shape {
    Dot,
    Line(u32),
}

trait Paint {
    fn paint(&self);
}

pub fn rasterize(a: &Atlas) -> u32 {
    a.size
}
";
        let all = kept(src, "atlas.rs");
        has(&all, "pub struct Atlas {", Part::Type, None);
        has(&all, "pub size: u32,", Part::Field, Some('+'));
        has(&all, "pub(crate) pages: Vec<u8>,", Part::Field, Some('~'));
        has(&all, "hidden: bool,", Part::Field, Some('-'));
        has(&all, "impl Atlas {", Part::Type, None);
        has(&all, "pub fn new(size: u32) -> Self {", Part::Method, Some('+'));
        has(&all, "fn draw(&self) {}", Part::Method, Some('-'));
        has(&all, "Dot,", Part::Field, Some('+'));
        has(&all, "Line(u32),", Part::Field, Some('+'));
        has(&all, "fn paint(&self);", Part::Method, Some('+'));
        has(&all, "pub fn rasterize(a: &Atlas) -> u32 {", Part::Function, Some('+'));
        for gone in ["use std::fmt;", "#[derive(Debug)]", "/// An atlas.", "a.size", "}", "let inner = |x: u32| x + 1;"]
        {
            assert!(!all.iter().any(|k| k.0 == gone), "{gone} kept: {all:?}");
        }
    }

    #[test]
    fn typescript_keeps_members_with_their_visibility() {
        let src = "\
import { x } from './x'

export class Service extends Base {
  private cache = new Map()
  protected count: number = 0
  #secret = 1
  name: string

  async load(id: string): Promise<void> {
    const inner = () => id
    await this.fetch(inner())
  }

  private handle(e: Event) {
    console.log(e)
  }
}

interface Props {
  title: string
}

export function formatNumber(value: number) {
  return value.toFixed(2)
}
";
        let all = kept(src, "a.ts");
        has(&all, "export class Service extends Base {", Part::Type, None);
        has(&all, "private cache = new Map()", Part::Field, Some('-'));
        has(&all, "protected count: number = 0", Part::Field, Some('#'));
        has(&all, "#secret = 1", Part::Field, Some('-'));
        has(&all, "name: string", Part::Field, Some('+'));
        has(&all, "async load(id: string): Promise<void> {", Part::Method, Some('+'));
        has(&all, "private handle(e: Event) {", Part::Method, Some('-'));
        has(&all, "interface Props {", Part::Type, None);
        has(&all, "title: string", Part::Field, Some('+'));
        has(&all, "export function formatNumber(value: number) {", Part::Function, Some('+'));
        for gone in ["import { x } from './x'", "console.log(e)", "const inner = () => id", "return value.toFixed(2)"] {
            assert!(!all.iter().any(|k| k.0 == gone), "{gone} kept: {all:?}");
        }
    }

    #[test]
    fn python_keeps_class_attributes_and_methods() {
        let src = "\
import os

class Repo:
    \"\"\"A repo: holds files.\"\"\"
    root: str = '.'
    _cache = {}

    def scan(self, root):
        for p in root:
            yield p

    def __hidden(self):
        pass

def main():
    Repo().scan('.')
";
        let all = kept(src, "a.py");
        has(&all, "class Repo:", Part::Type, None);
        has(&all, "root: str = '.'", Part::Field, Some('+'));
        has(&all, "_cache = {}", Part::Field, Some('#'));
        has(&all, "def scan(self, root):", Part::Method, Some('+'));
        has(&all, "def __hidden(self):", Part::Method, Some('-'));
        has(&all, "def main():", Part::Function, Some('+'));
        for gone in ["import os", "\"\"\"A repo: holds files.\"\"\"", "yield p", "pass", "Repo().scan('.')"] {
            assert!(!all.iter().any(|k| k.0 == gone), "{gone} kept: {all:?}");
        }
    }

    #[test]
    fn folded_rows_say_how_many_lines_they_hold() {
        let src = "use a;\nuse b;\n\npub struct A {\n    x: u32,\n}\n";
        let (text, starts, _) = crate::scan::normalise(src);
        let a = syntax::analyze(&text, &starts, Lang::from_path("a.rs"), Dialect::Rust);
        let lensed = lens(&text, &starts, &a.symbols, Dialect::Rust).expect("a struct is kept");
        let lines: Vec<&str> = lensed.text.lines().collect();
        assert_eq!(lines[0], "··· 3 lines ···");
        assert_eq!(lines[1], "pub struct A {");
        assert_eq!(lines[2], "    x: u32,");
        assert_eq!(lensed.rows.len(), lensed.text.split('\n').count());
        assert_eq!(lensed.rows[0], Row { line: 0, part: Part::Fold, vis: None, col: 0 });
        assert_eq!(lensed.rows[2].vis, Some(Vis::Private));
        assert_eq!(lensed.types, vec![(1, "A".to_string())]);
        assert!(lens("x\n", &[0], &[], Dialect::Rust).is_none());
    }
}
