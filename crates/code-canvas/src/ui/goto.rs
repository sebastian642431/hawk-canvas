//! What the quick open box does after a prefix: `:` goes to a line of the file in front, `@` to a
//! symbol of that file and `#` to a symbol of the folder.

use canvas_core::{Site, SymRef, SymbolKind};
use egui::{Align2, FontId, Pos2, Rect, RichText, Sense, Vec2};

use super::{kind_glyph, pal, quick_score, Action, QuickOpen};
use crate::page::Page;

const MOST_ROWS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Line,
    Symbol,
    Workspace,
}

impl Mode {
    pub fn of(query: &str) -> Option<(Mode, &str)> {
        let mode = match query.chars().next()? {
            ':' => Mode::Line,
            '@' => Mode::Symbol,
            '#' => Mode::Workspace,
            _ => return None,
        };
        Some((mode, &query[1..]))
    }

    pub fn prefix(self) -> &'static str {
        match self {
            Mode::Line => ":",
            Mode::Symbol => "@",
            Mode::Workspace => "#",
        }
    }
}

pub struct Row {
    pub name: String,
    pub detail: String,
    pub kind: SymbolKind,
    pub site: Site,
}

#[derive(Default)]
pub struct Cache {
    key: Option<(Mode, String, Option<u32>, u32, usize)>,
    rows: Vec<Row>,
}

/// The line (and column) a `:` query names, both counted from zero, with the last line when it is
/// beyond the end. `None` while there are no digits yet.
pub fn parse_line(rest: &str, lines: usize) -> Option<(u32, u32)> {
    let mut parts = rest.trim().splitn(2, [':', ',']);
    let line: usize = parts.next()?.trim().parse().ok()?;
    let col: usize = parts.next().and_then(|col| col.trim().parse().ok()).unwrap_or(1);
    Some((line.clamp(1, lines.max(1)) as u32 - 1, col.max(1) as u32 - 1))
}

pub fn current_file(page: Option<&Page>, front: Option<&std::path::Path>) -> Option<u32> {
    let page = page?;
    let r = page.ready()?;
    let wanted =
        front.and_then(|path| path.strip_prefix(&page.root).ok()).map(|rel| rel.to_string_lossy().replace('\\', "/"));
    if let Some(index) = wanted.and_then(|rel| r.repo.file_index(&rel)) {
        return Some(index as u32);
    }
    if let Some(index) = page.editing.as_deref().and_then(|rel| r.repo.file_index(rel)) {
        return Some(index as u32);
    }
    match r.layout.nodes.get(page.selected?)?.kind {
        canvas_core::NodeKind::File(index) => Some(index as u32),
        canvas_core::NodeKind::Dir => None,
    }
}

fn kind_name(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Function => "Function",
        SymbolKind::Method => "Method",
        SymbolKind::Class | SymbolKind::Type | SymbolKind::Impl | SymbolKind::Struct => "Class",
        SymbolKind::Enum => "Enum",
        SymbolKind::Trait | SymbolKind::Interface => "Interface",
        SymbolKind::Const => "Constant",
        SymbolKind::Module => "Module",
    }
}

fn row(page: &Page, sym: SymRef, with_file: bool) -> Option<Row> {
    let r = page.ready()?;
    let file = r.repo.files.get(sym.file as usize)?;
    let symbol = r.repo.sym(sym);
    let name = r.repo.sym_name(sym).to_string();
    let line = page.symbol_line(sym);
    let place = if with_file { format!("{}:{}", file.rel_path, line + 1) } else { format!("line {}", line + 1) };
    let detail = match r.repo.sym_container(sym) {
        Some(container) => format!("{place}  ·  {container}"),
        None => place,
    };
    let site = Site { file: sym.file, line, col: symbol.col as u32, len: name.chars().count() as u32 };
    Some(Row { name, detail, kind: symbol.kind, site })
}

pub fn in_file(page: &Page, file: u32, query: &str) -> Vec<Row> {
    let Some(r) = page.ready() else { return Vec::new() };
    let Some(f) = r.repo.files.get(file as usize) else { return Vec::new() };
    let query = query.trim().to_lowercase();
    let mut scored: Vec<(i32, SymRef)> = Vec::new();
    for (index, symbol) in f.analysis.symbols.iter().enumerate() {
        if symbol.kind == SymbolKind::Impl {
            continue;
        }
        let sym = SymRef { file, index: index as u32 };
        match query.is_empty() {
            true => scored.push((0, sym)),
            false => scored.extend(quick_score(f.symbol_name(index), &query).map(|score| (score, sym))),
        }
    }
    if !query.is_empty() {
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.index.cmp(&b.1.index)));
    }
    scored.into_iter().take(MOST_ROWS).filter_map(|(_, sym)| row(page, sym, false)).collect()
}

pub fn in_folder(page: &Page, query: &str) -> Vec<Row> {
    let Some(r) = page.ready() else { return Vec::new() };
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(i32, SymRef)> = Vec::new();
    for (file, f) in r.repo.files.iter().enumerate() {
        for (index, symbol) in f.analysis.symbols.iter().enumerate() {
            if symbol.kind == SymbolKind::Impl {
                continue;
            }
            if let Some(score) = quick_score(f.symbol_name(index), &query) {
                scored.push((score, SymRef { file: file as u32, index: index as u32 }));
            }
        }
    }
    let by_name = |sym: &SymRef| (r.repo.sym_name(*sym), r.repo.files[sym.file as usize].rel_path.as_str(), sym.index);
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| by_name(&a.1).cmp(&by_name(&b.1))));
    scored.into_iter().take(MOST_ROWS).filter_map(|(_, sym)| row(page, sym, true)).collect()
}

pub fn placeholder(mode: Mode) -> &'static str {
    match mode {
        Mode::Line => "Go to a line of the file in front: 12, or 12:5 with a column",
        Mode::Symbol => "Go to a symbol of the file in front",
        Mode::Workspace => "Go to a symbol of the folder",
    }
}

/// Paints what the prefix asks for under the box and returns whether the box should close.
pub fn show(
    ui: &mut egui::Ui,
    q: &mut QuickOpen,
    mode: Mode,
    page: Option<&Page>,
    current: Option<u32>,
    edit: &egui::Response,
    actions: &mut Vec<Action>,
) -> bool {
    let rest = q.query[mode.prefix().len()..].to_string();
    let (up, down, enter, esc) = ui.input(|i| {
        (
            i.key_pressed(egui::Key::ArrowUp),
            i.key_pressed(egui::Key::ArrowDown),
            i.key_pressed(egui::Key::Enter),
            i.key_pressed(egui::Key::Escape),
        )
    });
    let mut close = esc || (edit.lost_focus() && !enter && !ui.rect_contains_pointer(ui.min_rect()));
    let ready = page.and_then(|page| page.ready());
    ui.add_space(4.0);
    let Some(r) = ready else {
        ui.label(RichText::new("Nothing is open yet").color(pal().text_dim));
        return close;
    };
    if mode != Mode::Workspace && current.is_none() {
        ui.label(RichText::new("Select a file first").color(pal().text_dim));
        return close;
    }
    if mode == Mode::Line {
        let (file, page) = (current.unwrap_or_default(), page.expect("a page is ready"));
        let rel = &r.repo.files[file as usize].rel_path;
        let lines = page.line_count(rel).unwrap_or_else(|| r.repo.files[file as usize].line_count());
        let message = match parse_line(&rest, lines) {
            Some((line, col)) => {
                let target = Site { file, line, col, len: 0 };
                if enter {
                    actions.push(Action::FlyToSite(target));
                    close = true;
                }
                format!("Go to line {} of {rel}  (1 to {lines})", line + 1)
            }
            None => format!("{}  (1 to {lines})", placeholder(mode)),
        };
        ui.label(RichText::new(message).color(pal().text_dim));
        return close;
    }
    let page = page.expect("a page is ready");
    let key =
        (mode, rest.clone(), current.filter(|_| mode == Mode::Symbol), r.repo.symbols.count as u32, page.id as usize);
    if q.cache.key.as_ref() != Some(&key) {
        q.cache.rows = match mode {
            Mode::Symbol => in_file(page, current.unwrap_or_default(), &rest),
            _ => in_folder(page, &rest),
        };
        q.cache.key = Some(key);
        log::info!("quick '{}{}': {} symbols", mode.prefix(), rest, q.cache.rows.len());
    }
    let count = q.cache.rows.len();
    if down && count > 0 {
        q.selected = (q.selected + 1) % count;
    }
    if up && count > 0 {
        q.selected = (q.selected + count - 1) % count;
    }
    q.selected = q.selected.min(count.saturating_sub(1));
    let mut chosen = None;
    for (i, row) in q.cache.rows.iter().enumerate() {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::click());
        if i == q.selected || resp.hovered() {
            ui.painter().rect_filled(rect, 6.0, if i == q.selected { pal().raised } else { pal().row });
        }
        let (glyph, color) = kind_glyph(kind_name(row.kind));
        let icon_at = Rect::from_center_size(Pos2::new(rect.left() + 16.0, rect.center().y), Vec2::splat(16.0));
        ui.painter().text(icon_at.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(13.0), color);
        let galley = ui.painter().layout_no_wrap(row.name.clone(), FontId::proportional(13.0), pal().text);
        let name_w = galley.size().x;
        ui.painter().galley(Pos2::new(rect.left() + 32.0, rect.center().y - galley.size().y * 0.5), galley, pal().text);
        let clip = Rect::from_min_max(Pos2::new(rect.left() + 44.0 + name_w, rect.top()), rect.right_bottom());
        ui.painter().with_clip_rect(clip).text(
            Pos2::new(rect.left() + 44.0 + name_w, rect.center().y),
            Align2::LEFT_CENTER,
            &row.detail,
            FontId::proportional(11.0),
            pal().text_faint,
        );
        if resp.clicked() {
            chosen = Some(i);
        }
    }
    if count == 0 {
        let text = match (mode, rest.trim().is_empty()) {
            (Mode::Workspace, true) => placeholder(mode),
            _ => "No matching symbols",
        };
        ui.label(RichText::new(text).color(pal().text_dim));
    }
    if enter && count > 0 {
        chosen = chosen.or(Some(q.selected));
    }
    if let Some(site) = chosen.and_then(|i| q.cache.rows.get(i)).map(|row| row.site) {
        actions.push(Action::FlyToSite(site));
        close = true;
    }
    close
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prefix_picks_what_the_box_does() {
        assert_eq!(Mode::of(":12"), Some((Mode::Line, "12")));
        assert_eq!(Mode::of("@run"), Some((Mode::Symbol, "run")));
        assert_eq!(Mode::of("#"), Some((Mode::Workspace, "")));
        assert_eq!(Mode::of("main"), None);
        assert_eq!(Mode::of(">x"), None);
        assert_eq!(Mode::of(""), None);
    }

    #[test]
    fn a_line_is_counted_from_one_and_stays_inside_the_file() {
        assert_eq!(parse_line("12", 100), Some((11, 0)));
        assert_eq!(parse_line(" 12:5 ", 100), Some((11, 4)));
        assert_eq!(parse_line("12,5", 100), Some((11, 4)));
        assert_eq!(parse_line("0", 100), Some((0, 0)));
        assert_eq!(parse_line("999", 100), Some((99, 0)));
        assert_eq!(parse_line("3", 0), Some((0, 0)));
        assert_eq!(parse_line("", 100), None);
        assert_eq!(parse_line("abc", 100), None);
        assert_eq!(parse_line("12:x", 100), Some((11, 0)));
    }
}
