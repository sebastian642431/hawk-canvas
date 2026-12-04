use canvas_core::deps::DepKind;
use canvas_core::RelKind;
use egui::{Align2, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, Vec2};

use super::{pal, Action, UiState};
use crate::icons;
use crate::page::Page;

const GLOW_SECS: f64 = 1.5;

enum Clear {
    Changed,
    Classes,
    Connected,
    Fold(crate::page::DiffView),
    Hidden,
    Relations,
    Links,
}

struct Item {
    key: &'static str,
    label: String,
    tip: &'static str,
    clear: Clear,
}

fn hidden_names<'a>(names: impl Iterator<Item = (bool, &'a str)>) -> Option<String> {
    let off: Vec<&str> = names.filter(|(on, _)| !on).map(|(_, name)| name).collect();
    match off.len() {
        0 => None,
        1..=2 => Some(off.join(", ").to_lowercase()),
        n => Some(format!("{n} kinds")),
    }
}

fn items(st: &UiState, page: &Page) -> Vec<Item> {
    let mut out = Vec::new();
    let mut add = |on: bool, key, label: String, tip, clear| {
        if on {
            out.push(Item { key, label, tip, clear });
        }
    };
    add(
        page.only_changed,
        "changed",
        "Only changed files".into(),
        "The canvas shows only the files with changes",
        Clear::Changed,
    );
    add(
        page.classes,
        "classes",
        "Classes lens".into(),
        "Cards show only their types, fields and methods",
        Clear::Classes,
    );
    add(
        page.only_connected,
        "connected",
        "Only connected".into(),
        "The canvas shows only what the selection is connected to",
        Clear::Connected,
    );
    let fold = page.diff.on && page.diff.fold;
    let unfolded = crate::page::DiffView { fold: false, ..page.diff };
    add(
        fold,
        "fold",
        "Unchanged lines folded".into(),
        "Diffs keep only the lines around each change",
        Clear::Fold(unfolded),
    );
    let hidden = page.filter.hidden.len();
    let files = if hidden == 1 { "1 file hidden".to_string() } else { format!("{hidden} files hidden") };
    add(hidden > 0, "hidden", files, "Files taken off the canvas by hand", Clear::Hidden);
    let relations = hidden_names(RelKind::ALL.iter().map(|kind| (st.filters.enabled[kind.index()], kind.label())));
    if let Some(names) = relations {
        add(
            true,
            "relations",
            format!("Hidden: {names}"),
            "Relation kinds turned off in the Relations panel",
            Clear::Relations,
        );
    }
    let links = hidden_names(DepKind::ALL.iter().map(|kind| (st.deps.kinds[kind.index()], kind.label())));
    if let Some(names) = links {
        add(
            true,
            "links",
            format!("Hidden links: {names}"),
            "Dependency kinds turned off in the Dependencies panel",
            Clear::Links,
        );
    }
    out
}

/// The pill in the bottom-right corner that lists every option changing what the canvas shows,
/// each with an x that turns it off; it glows for a moment when one turns on.
pub fn pill(ctx: &egui::Context, st: &mut UiState, canvas: Rect, page: Option<&Page>, actions: &mut Vec<Action>) {
    let id = egui::Id::unique("altered-view-pill");
    let now = ctx.input(|i| i.time);
    let list = page.map(|page| items(st, page)).unwrap_or_default();
    let keys: Vec<&'static str> = list.iter().map(|item| item.key).collect();
    let (was, since) = ctx.data(|d| d.get_temp::<(Vec<&'static str>, f64)>(id)).unwrap_or((Vec::new(), f64::MIN));
    let mut since = since;
    if keys != was {
        if keys.iter().any(|key| !was.contains(key)) {
            since = now;
        }
        let said = if keys.is_empty() { "nothing".to_string() } else { keys.join(", ") };
        log::info!("altered view: {said}");
        ctx.data_mut(|d| d.insert_temp(id, (keys.clone(), since)));
    }
    if list.is_empty() {
        return;
    }
    let glow = (1.0 - (now - since) / GLOW_SECS).clamp(0.0, 1.0) as f32;
    if glow > 0.0 {
        ctx.request_repaint();
    }
    let border = match glow > 0.0 {
        true => egui::Color32::from_rgba_unmultiplied(
            pal().accent.r(),
            pal().accent.g(),
            pal().accent.b(),
            (glow * 255.0) as u8,
        ),
        false => pal().border,
    };
    let corner = Pos2::new(canvas.right() - 12.0, canvas.bottom() - 12.0);
    let resp = egui::Area::new(id).pivot(Align2::RIGHT_BOTTOM).fixed_pos(corner).order(egui::Order::Foreground).show(
        ctx,
        |ui| {
            Frame::NONE
                .fill(pal().card)
                .stroke(Stroke::new(1.0 + glow * 1.5, border))
                .corner_radius(CornerRadius::same(15))
                .inner_margin(Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(RichText::new(icons::EYE).size(14.0).color(pal().text_dim))
                            .on_hover_text("The canvas shows less than everything");
                        for item in &list {
                            ui.add_space(4.0);
                            ui.label(RichText::new(&item.label).size(12.5).color(pal().text)).on_hover_text(item.tip);
                            let (rect, x) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                            if x.hovered() {
                                ui.painter().rect_filled(rect, 9.0, pal().hover);
                            }
                            let color = if x.hovered() { pal().text } else { pal().text_dim };
                            ui.painter().text(
                                rect.center(),
                                Align2::CENTER_CENTER,
                                icons::X,
                                FontId::proportional(12.0),
                                color,
                            );
                            if x.on_hover_text(format!("Turn off: {}", item.label)).clicked() {
                                match &item.clear {
                                    Clear::Changed => actions.push(Action::SetOnlyChanged(false)),
                                    Clear::Classes => actions.push(Action::ClassesLens(false)),
                                    Clear::Connected => actions.push(Action::SetOnlyConnected(false)),
                                    Clear::Fold(view) => actions.push(Action::SetDiff(*view)),
                                    Clear::Hidden => actions.push(Action::ShowAll),
                                    Clear::Relations => {
                                        st.filters.enabled = [true; 5];
                                        actions.push(Action::FiltersChanged);
                                    }
                                    Clear::Links => {
                                        st.deps.kinds = [true; 5];
                                        actions.push(Action::DepsChanged);
                                    }
                                }
                            }
                        }
                    });
                });
        },
    );
    st.floating.push(resp.response.rect);
}
