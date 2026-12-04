use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};

use super::{c, icon_button, pal, text_fit, Action, UiState};
use crate::icons;
use crate::plan::{Status, ASSISTANTS};
use canvas_render::theme;

#[derive(Clone, Debug)]
pub struct PlanCard {
    pub id: String,
    pub rect: Rect,
    pub title: String,
    pub prompt: String,
    pub goal: bool,
    pub status: Status,
    pub waiting: (usize, usize),
    pub unblocks: usize,
    pub assistant: String,
    pub parent: Option<String>,
    pub depends_on: Vec<String>,
    pub can_start: bool,
    pub has_console: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanEdit {
    pub id: Option<String>,
    pub title: String,
    pub prompt: String,
    pub assistant: String,
    pub parent: Option<String>,
    pub depends_on: Vec<String>,
    pub sure_delete: bool,
    pub anchor: Pos2,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlanOp {
    Show,
    Hide,
    Run(bool),
    Start(String),
    Done(String),
    Reset(String),
    Console(String),
    Save(PlanEdit),
    Delete(String),
}

#[derive(Default)]
pub struct PlanView {
    pub present: bool,
    pub shown: bool,
    pub running: bool,
    pub at: Option<Pos2>,
    pub zoom: f32,
    pub cards: Vec<PlanCard>,
    pub done: (usize, usize),
    pub note: Option<String>,
    pub edit: Option<PlanEdit>,
}

const HEADER_H: f32 = 34.0;

pub(super) fn status_color(status: Status) -> Color32 {
    let t = theme::get();
    match status {
        Status::Waiting => c(t.border_strong),
        Status::Working => c(t.accent),
        Status::NeedsYou => c(t.ui_warn),
        Status::Done => c(t.git_added),
    }
}

pub(super) fn toolbar_button(ui: &mut egui::Ui, st: &UiState, size: Vec2, actions: &mut Vec<Action>) {
    let tip = match st.plan.shown {
        true => "Hide the plan of this folder",
        false => "Plan: tasks for your assistants, as cards on the canvas",
    };
    if icon_button(ui, icons::WORKFLOW, size, st.plan.shown, pal().hover).on_hover_text(tip).clicked() {
        actions.push(Action::Plan(if st.plan.shown { PlanOp::Hide } else { PlanOp::Show }));
    }
}

pub(super) fn board(ui: &egui::Ui, painter: &egui::Painter, st: &mut UiState, canvas: Rect, actions: &mut Vec<Action>) {
    if !st.plan.shown {
        st.plan.edit = None;
        return;
    }
    let k = st.plan.zoom.max(0.01);
    for card in &st.plan.cards {
        if !card.rect.intersects(canvas) {
            continue;
        }
        let seen = card.rect.intersect(canvas);
        st.floating.push(seen);
        let resp = ui.interact(seen, egui::Id::unique(("plan card", &card.id)), Sense::click());
        let editing = st.plan.edit.as_ref().is_some_and(|e| e.id.as_deref() == Some(card.id.as_str()));
        draw_card(painter, card, k, resp.hovered() || editing);
        if resp.on_hover_text("Click to change it, start it or mark it done").clicked() {
            st.plan.edit = Some(PlanEdit {
                id: Some(card.id.clone()),
                title: card.title.clone(),
                prompt: card.prompt.clone(),
                assistant: card.assistant.clone(),
                parent: card.parent.clone(),
                depends_on: card.depends_on.clone(),
                sure_delete: false,
                anchor: Pos2::new(card.rect.right() + 10.0, card.rect.top()),
            });
        }
    }
    header(ui, painter, st, canvas, actions);
    editor(ui.ctx(), st, canvas, actions);
}

fn draw_card(painter: &egui::Painter, card: &PlanCard, k: f32, lit: bool) {
    let rect = card.rect;
    let color = status_color(card.status);
    let round = (10.0 * k).clamp(1.0, 10.0);
    let fill = if lit { pal().raised } else { pal().card };
    let width = if card.status == Status::Waiting { 1.0 } else { 2.0 };
    if rect.height() < 30.0 {
        painter.rect(rect, round, color.gamma_multiply(0.35), Stroke::new(1.0, color), StrokeKind::Inside);
        return;
    }
    painter.rect(rect, round, fill, Stroke::new(width, color), StrokeKind::Inside);
    let pad = 12.0 * k;
    let (left, right) = (rect.left() + pad, rect.right() - pad);
    let small = FontId::proportional(10.0 * k);
    let top = rect.top() + pad + 7.0 * k;
    let kind = if card.goal { "GOAL" } else { "TASK" };
    let said = card.status.said();
    let galley = painter.layout_no_wrap(said.to_string(), small.clone(), color);
    let pill = Rect::from_min_max(
        Pos2::new(right - galley.size().x - 14.0 * k, top - 9.0 * k),
        Pos2::new(right, top + 9.0 * k),
    );
    painter.rect_filled(pill, 9.0 * k, color.gamma_multiply(0.18));
    painter.galley(Pos2::new(pill.left() + 7.0 * k, top - galley.size().y * 0.5), galley, color);
    text_fit(painter, Pos2::new(left, top), kind, small.clone(), pal().text_faint, pill.left() - left - 6.0 * k);
    let mut job =
        egui::text::LayoutJob::simple(card.title.clone(), FontId::proportional(14.0 * k), pal().text, right - left);
    job.wrap.max_rows = 2;
    job.wrap.overflow_character = Some('…');
    let title = painter.layout_job(job);
    painter.galley(Pos2::new(left, top + 14.0 * k), title, pal().text);
    let foot = rect.bottom() - pad - 6.0 * k;
    let font = FontId::proportional(11.0 * k);
    let mut used = 0.0;
    if card.unblocks > 0 {
        let unblocks = format!("unblocks {}", card.unblocks);
        let warn = c(theme::get().ui_warn);
        let galley = painter.layout_no_wrap(unblocks, font.clone(), warn);
        used = galley.size().x + 8.0 * k;
        painter.galley(Pos2::new(right - galley.size().x, foot - galley.size().y * 0.5), galley, warn);
    }
    let mut left_text = card.assistant.clone();
    if card.status == Status::Waiting && card.waiting.1 > 0 {
        left_text = format!("{left_text} · Waiting {}/{}", card.waiting.0, card.waiting.1);
    }
    text_fit(painter, Pos2::new(left, foot), &left_text, font, pal().text_dim, right - left - used);
}

fn button(ui: &egui::Ui, painter: &egui::Painter, rect: Rect, id: &str, label: &str, main: bool) -> egui::Response {
    let resp = ui.interact(rect, egui::Id::unique(("plan header", id)), Sense::click());
    let fill = match (main, resp.hovered()) {
        (true, false) => pal().accent.gamma_multiply(0.85),
        (true, true) => pal().accent,
        (false, false) => pal().raised,
        (false, true) => pal().hover,
    };
    painter.rect_filled(rect, 6.0, fill);
    let color = if main { pal().on_accent } else { pal().text };
    painter.text(rect.center(), Align2::CENTER_CENTER, label, FontId::proportional(12.0), color);
    resp
}

fn header(ui: &egui::Ui, painter: &egui::Painter, st: &mut UiState, canvas: Rect, actions: &mut Vec<Action>) {
    let Some(at) = st.plan.at else { return };
    let words = |text: &str| painter.layout_no_wrap(text.to_string(), FontId::proportional(12.0), pal().text).size().x;
    let run = if st.plan.running { "Pause" } else { "Run" };
    let (done, of) = st.plan.done;
    let count = format!("{done}/{of} done");
    let widths = [words(run) + 20.0, words("+ Task") + 20.0, 24.0];
    let width = 34.0 + words("Plan") + 10.0 + words(&count) + 14.0 + widths.iter().sum::<f32>() + 16.0;
    let rect = Rect::from_min_size(at - Vec2::new(0.0, HEADER_H + 10.0), Vec2::new(width, HEADER_H));
    if !rect.intersects(canvas) {
        return;
    }
    st.floating.push(rect.intersect(canvas));
    painter.rect(rect, 10.0, pal().card, Stroke::new(1.0, pal().border), StrokeKind::Inside);
    let mid = rect.center().y;
    painter.text(
        Pos2::new(rect.left() + 12.0, mid),
        Align2::LEFT_CENTER,
        icons::WORKFLOW,
        FontId::proportional(15.0),
        pal().text_dim,
    );
    let mut x = rect.left() + 34.0;
    painter.text(Pos2::new(x, mid), Align2::LEFT_CENTER, "Plan", FontId::proportional(12.5), pal().text);
    x += words("Plan") + 10.0;
    painter.text(Pos2::new(x, mid), Align2::LEFT_CENTER, &count, FontId::proportional(12.0), pal().text_dim);
    x += words(&count) + 14.0;
    let slot = |x: f32, w: f32| Rect::from_min_size(Pos2::new(x, mid - 12.0), Vec2::new(w, 24.0));
    let tip = "Run starts each task whose tasks before it are done; Pause starts nothing new";
    if button(ui, painter, slot(x, widths[0]), "run", run, !st.plan.running).on_hover_text(tip).clicked() {
        actions.push(Action::Plan(PlanOp::Run(!st.plan.running)));
    }
    x += widths[0] + 6.0;
    if button(ui, painter, slot(x, widths[1]), "add", "+ Task", false).clicked() {
        st.plan.edit = Some(PlanEdit {
            assistant: ASSISTANTS[0].to_string(),
            anchor: Pos2::new(rect.left(), rect.bottom() + 6.0),
            ..PlanEdit::default()
        });
    }
    x += widths[1] + 6.0;
    let hide = slot(x, widths[2]);
    let resp = ui.interact(hide, egui::Id::unique(("plan header", "hide")), Sense::click());
    if resp.hovered() {
        painter.rect_filled(hide, 6.0, pal().hover);
    }
    painter.text(hide.center(), Align2::CENTER_CENTER, icons::X, FontId::proportional(14.0), pal().text_dim);
    if resp.on_hover_text("Hide the plan").clicked() {
        actions.push(Action::Plan(PlanOp::Hide));
    }
    let below = Pos2::new(rect.left() + 4.0, rect.bottom() + 14.0);
    let hint = match (&st.plan.note, st.plan.cards.is_empty()) {
        (Some(note), _) => Some((note.clone(), c(theme::get().ui_warn))),
        (None, true) => Some(("No tasks yet: + Task adds one, or write .hawk/plan.json".to_string(), pal().text_dim)),
        (None, false) => None,
    };
    if let Some((text, color)) = hint {
        text_fit(painter, below, &text, FontId::proportional(12.0), color, 520.0);
    }
}

fn chip(ui: &mut egui::Ui, label: &str, on: bool) -> bool {
    let font = FontId::proportional(12.0);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, pal().text);
    let size = Vec2::new(galley.size().x.min(180.0) + 16.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let fill = match (on, resp.hovered()) {
        (true, _) => pal().accent.gamma_multiply(0.3),
        (false, true) => pal().hover,
        (false, false) => pal().raised,
    };
    ui.painter().rect_filled(rect, 11.0, fill);
    let color = if on { pal().text } else { pal().text_dim };
    text_fit(
        ui.painter(),
        Pos2::new(rect.left() + 8.0, rect.center().y),
        label,
        FontId::proportional(12.0),
        color,
        rect.width() - 16.0,
    );
    resp.clicked()
}

fn text_button(ui: &mut egui::Ui, label: &str, main: bool) -> bool {
    let font = FontId::proportional(12.0);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font.clone(), pal().text);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 20.0, 24.0), Sense::click());
    let fill = match (main, resp.hovered()) {
        (true, false) => pal().accent.gamma_multiply(0.85),
        (true, true) => pal().accent,
        (false, false) => pal().raised,
        (false, true) => pal().hover,
    };
    ui.painter().rect_filled(rect, 6.0, fill);
    let color = if main { pal().on_accent } else { pal().text };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, font, color);
    resp.clicked()
}

fn caption(ui: &mut egui::Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text).size(11.0).color(pal().text_faint));
}

fn editor(ctx: &egui::Context, st: &mut UiState, canvas: Rect, actions: &mut Vec<Action>) {
    let Some(mut edit) = st.plan.edit.take() else { return };
    let card = edit.id.as_ref().and_then(|id| st.plan.cards.iter().find(|card| &card.id == id)).cloned();
    if edit.id.is_some() && card.is_none() {
        return;
    }
    let others: Vec<(String, String)> = st
        .plan
        .cards
        .iter()
        .filter(|other| Some(&other.id) != edit.id.as_ref())
        .map(|other| (other.id.clone(), other.title.clone()))
        .collect();
    let width = 300.0;
    let at = Pos2::new(
        edit.anchor.x.min(canvas.right() - width - 30.0).max(canvas.left() + 8.0),
        edit.anchor.y.clamp(canvas.top() + 8.0, (canvas.bottom() - 380.0).max(canvas.top() + 8.0)),
    );
    let mut keep = !ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let area = egui::Area::new(egui::Id::unique("plan editor")).fixed_pos(at).order(egui::Order::Foreground);
    let resp = area.show(ctx, |ui| {
        Frame::NONE
            .fill(pal().card)
            .stroke(Stroke::new(1.0, pal().border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                let heading = match &card {
                    Some(card) => format!("{} · {}", card.id, card.status.said()),
                    None => "New task".to_string(),
                };
                ui.label(RichText::new(heading).size(13.0).color(pal().text));
                ui.add(egui::TextEdit::singleline(&mut edit.title).hint_text("Title").desired_width(f32::INFINITY));
                ui.add(
                    egui::TextEdit::multiline(&mut edit.prompt)
                        .hint_text("What to ask the assistant (the title when empty)")
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                caption(ui, "Assistant");
                ui.horizontal(|ui| {
                    for name in ASSISTANTS {
                        if chip(ui, name, edit.assistant == name) {
                            edit.assistant = name.to_string();
                        }
                    }
                });
                if !others.is_empty() {
                    caption(ui, "Waits for");
                    egui::ScrollArea::vertical().id_salt("plan waits").max_height(76.0).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for (id, title) in &others {
                                let on = edit.depends_on.contains(id);
                                if chip(ui, title, on) {
                                    match on {
                                        true => edit.depends_on.retain(|d| d != id),
                                        false => edit.depends_on.push(id.clone()),
                                    }
                                }
                            }
                        });
                    });
                    caption(ui, "Part of");
                    egui::ScrollArea::vertical().id_salt("plan parent").max_height(52.0).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for (id, title) in &others {
                                let on = edit.parent.as_ref() == Some(id);
                                if chip(ui, title, on) {
                                    edit.parent = if on { None } else { Some(id.clone()) };
                                }
                            }
                        });
                    });
                }
                ui.add_space(6.0);
                if let Some(card) = &card {
                    ui.horizontal_wrapped(|ui| {
                        if card.can_start && text_button(ui, "Start now", false) {
                            actions.push(Action::Plan(PlanOp::Start(card.id.clone())));
                        }
                        if card.status != Status::Done && text_button(ui, "Mark done", false) {
                            actions.push(Action::Plan(PlanOp::Done(card.id.clone())));
                        }
                        if card.status != Status::Waiting && text_button(ui, "Back to waiting", false) {
                            actions.push(Action::Plan(PlanOp::Reset(card.id.clone())));
                        }
                        if card.has_console && text_button(ui, "Console", false) {
                            actions.push(Action::Plan(PlanOp::Console(card.id.clone())));
                        }
                        let delete = if edit.sure_delete { "Sure? Delete" } else { "Delete" };
                        if text_button(ui, delete, false) {
                            match edit.sure_delete {
                                true => {
                                    actions.push(Action::Plan(PlanOp::Delete(card.id.clone())));
                                    keep = false;
                                }
                                false => edit.sure_delete = true,
                            }
                        }
                    });
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    let can_save = !edit.title.trim().is_empty() || !edit.prompt.trim().is_empty();
                    if can_save && text_button(ui, "Save", true) {
                        actions.push(Action::Plan(PlanOp::Save(edit.clone())));
                        keep = false;
                    }
                    if text_button(ui, "Cancel", false) {
                        keep = false;
                    }
                });
            });
    });
    st.floating.push(resp.response.rect);
    if keep {
        st.plan.edit = Some(edit);
    }
}
