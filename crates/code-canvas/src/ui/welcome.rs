use std::path::{Path, PathBuf};

use egui::{Align2, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, Vec2};

use super::{ask_button, icon, icons, pal, Action, ChoiceLook, UiState};
use crate::keys::Command;

const WIDTH: f32 = 460.0;
const ROW_H: f32 = 34.0;

pub(super) fn recent_label(path: &Path) -> String {
    format!("File: Open Recent: {}", name_of(path))
}

fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn parent_of(path: &Path) -> String {
    path.parent().map(|p| p.display().to_string().replace('\\', "/")).unwrap_or_default()
}

pub(super) fn show(ctx: &egui::Context, st: &mut UiState, canvas: Rect, actions: &mut Vec<Action>) {
    let rows = recent_rows(&st.recent);
    let gestures = gestures(&st.keys);
    let logo = st.logo.as_ref().map(|logo| logo.id());
    let open_key = st.keys.label(Command::OpenFolder);
    let area = egui::Area::new(egui::Id::unique("welcome-card"))
        .order(egui::Order::Middle)
        .fixed_pos(canvas.center())
        .pivot(Align2::CENTER_CENTER)
        .interactable(true);
    area.show(ctx, |ui| {
        Frame::NONE
            .fill(pal().card)
            .stroke(Stroke::new(1.0, pal().border))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(22))
            .show(ui, |ui| {
                ui.set_width(WIDTH);
                ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);
                ui.horizontal(|ui| {
                    if let Some(logo) = logo {
                        let (slot, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                        ui.painter().image(logo, slot, uv, Color32::WHITE);
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new("Hawk Canvas").size(18.0).strong().color(pal().text));
                        let line = "Your code as one canvas. Open a folder to begin.";
                        ui.label(RichText::new(line).size(12.5).color(pal().text_dim));
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ask_button(ui, "Open folder…", ChoiceLook::Main) {
                        actions.push(Action::OpenFolder);
                    }
                    if !open_key.is_empty() {
                        ui.label(RichText::new(open_key).size(12.0).color(pal().text_faint));
                    }
                });
                if !rows.is_empty() {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(icon(icons::FOLDER, 14.0, pal().text_dim));
                        ui.label(RichText::new("Recent folders").size(13.5).color(pal().text));
                    });
                    for (path, name, parent) in &rows {
                        if recent_row(ui, name, parent).clicked() {
                            actions.push(Action::OpenRecent(path.clone()));
                        }
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(icon(icons::MOUSE_POINTER_2, 14.0, pal().text_dim));
                    ui.label(RichText::new("On the canvas").size(13.5).color(pal().text));
                });
                Frame::NONE
                    .fill(pal().well)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_width(WIDTH - 24.0);
                        ui.spacing_mut().item_spacing.y = 3.0;
                        for (what, how) in &gestures {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(*what).size(12.5).color(pal().text));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(RichText::new(how).size(12.0).color(pal().text_dim));
                                });
                            });
                        }
                    });
            });
    });
}

fn recent_rows(recent: &[PathBuf]) -> Vec<(PathBuf, String, String)> {
    recent.iter().take(crate::session::RECENT_FOLDERS).map(|p| (p.clone(), name_of(p), parent_of(p))).collect()
}

fn recent_row(ui: &mut egui::Ui, name: &str, parent: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, pal().hover);
    }
    let name_galley = ui.painter().layout_no_wrap(name.to_string(), FontId::proportional(13.5), pal().text);
    let left = rect.left() + 10.0;
    let name_at = Pos2::new(left, rect.center().y - name_galley.size().y * 0.5);
    let name_w = name_galley.size().x;
    ui.painter().galley(name_at, name_galley, pal().text);
    let room = (rect.right() - left - name_w - 24.0).max(0.0);
    let faint = FontId::proportional(11.5);
    let mut parent_galley = ui.painter().layout_no_wrap(parent.to_string(), faint.clone(), pal().text_faint);
    if parent_galley.size().x > room {
        let job = egui::text::LayoutJob::simple(parent.to_string(), faint, pal().text_faint, room);
        let mut job = job;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        parent_galley = ui.painter().layout_job(job);
    }
    let parent_at = Pos2::new(left + name_w + 12.0, rect.center().y - parent_galley.size().y * 0.5);
    if room > 20.0 {
        ui.painter().galley(parent_at, parent_galley, pal().text_faint);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn gestures(keys: &crate::keys::Keymap) -> Vec<(&'static str, String)> {
    let edit = match keys.label(Command::EditTool) {
        key if key.is_empty() => "the edit tool".to_string(),
        key => format!("Edit tool: {key}"),
    };
    vec![
        ("Pan", "Drag, or the arrow keys".to_string()),
        ("Zoom", "Ctrl + wheel".to_string()),
        ("Open a file or folder", "Double-click".to_string()),
        ("Edit", edit),
    ]
}
