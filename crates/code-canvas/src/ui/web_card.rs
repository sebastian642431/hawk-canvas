use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2};

use super::{pal, Action, UiState};
use crate::icons;
use crate::web_card::Device;
use crate::webview::WebGo;

const GRIP: f32 = 14.0;
const BUTTON: f32 = 24.0;
const ROUND: f32 = 8.0;
const CURVE_STEPS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trail {
    CloseBranch,
    CloseChildren,
    Fit,
    Tidy,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WebOp {
    Ask(Option<(usize, u64)>),
    Focus(usize, u64),
    Move(usize, u64, Vec2),
    Resize(usize, u64, Vec2),
    Go(usize, u64, WebGo),
    FollowHere(usize, u64, bool),
    Outside(usize, u64),
    Close(usize, u64),
    Menu(usize, u64),
    Docs(String, String),
    Device(usize, u64, Device),
    Send(usize, u64, u64),
    Trail(Trail, Option<(usize, u64)>),
}

#[derive(Clone, Debug)]
pub struct ShownWeb {
    pub page: usize,
    pub id: u64,
    pub card: Rect,
    pub title: String,
    pub url: String,
    pub picture: Option<(egui::TextureId, [usize; 2])>,
    pub live: bool,
    pub follow_here: bool,
    pub wanted: bool,
    pub device: Option<Device>,
}

fn glyph(name: &str, or: &'static str) -> &'static str {
    crate::codicons::glyph(name).unwrap_or(or)
}

pub fn header_of(card: Rect) -> Rect {
    Rect::from_min_size(card.min, Vec2::new(card.width(), crate::web_card::HEADER.min(card.height())))
}

pub fn grip_of(card: Rect) -> Rect {
    Rect::from_min_size(card.max - Vec2::splat(GRIP), Vec2::splat(GRIP))
}

pub(super) fn paint(ui: &egui::Ui, painter: &egui::Painter, st: &mut UiState, actions: &mut Vec<Action>) {
    let colour = pal().accent.gamma_multiply(0.75);
    for [from, to] in st.web_trails.drain(..) {
        let points: Vec<Pos2> = (0..=CURVE_STEPS)
            .map(|step| {
                let at =
                    canvas_render::curve::curve_point([from.x, from.y], [to.x, to.y], step as f32 / CURVE_STEPS as f32);
                Pos2::new(at[0], at[1])
            })
            .collect();
        painter.add(Shape::line(points, Stroke::new(2.0, colour)));
        painter.circle_filled(to, 3.0, colour);
    }
    let shown = std::mem::take(&mut st.web);
    for card in &shown {
        one(ui, painter, st, card, actions);
    }
}

fn one(ui: &egui::Ui, painter: &egui::Painter, st: &mut UiState, card: &ShownWeb, actions: &mut Vec<Action>) {
    let clip = painter.clip_rect();
    let (page, id) = (card.page, card.id);
    let rect = card.card;
    let edge = if card.wanted || card.live { pal().accent.gamma_multiply(0.8) } else { pal().border };
    painter.rect(rect, ROUND, pal().card, Stroke::new(1.0, edge), StrokeKind::Inside);
    let head = header_of(rect);
    let body = Rect::from_min_max(Pos2::new(rect.left(), head.bottom()), rect.max);
    if !card.live {
        body_picture(painter, card, body);
    }
    let top = egui::CornerRadius { nw: ROUND as u8, ne: ROUND as u8, sw: 0, se: 0 };
    painter.rect_filled(head.shrink(1.0), top, pal().raised);
    painter.line_segment([head.left_bottom(), head.right_bottom()], Stroke::new(1.0, pal().border));
    if rect.width() < 60.0 || head.height() < 16.0 {
        return;
    }
    let mid = head.center().y;
    let font = FontId::proportional(12.5);
    painter.text(
        Pos2::new(head.left() + 14.0, mid),
        Align2::CENTER_CENTER,
        glyph("globe", icons::NETWORK),
        font.clone(),
        pal().text_dim,
    );
    let mut buttons: Vec<(&'static str, &'static str, Option<WebOp>, bool)> =
        vec![(icons::X, "Close the page", Some(WebOp::Close(page, id)), false)];
    if rect.width() >= 200.0 {
        buttons.push((
            glyph("link-external", icons::ARROW_RIGHT),
            "Open in the browser",
            Some(WebOp::Outside(page, id)),
            false,
        ));
        let (pin, tip) = match card.follow_here {
            true => (glyph("pinned", icons::WAYPOINTS), "Links open here: click to open them as new cards"),
            false => (glyph("pin", icons::WAYPOINTS), "Links open as new cards: click to follow them here"),
        };
        buttons.push((pin, tip, Some(WebOp::FollowHere(page, id, !card.follow_here)), card.follow_here));
    }
    if rect.width() >= 300.0 && (card.live || card.device.is_some()) {
        buttons.push((glyph("refresh", icons::REFRESH_CW), "Reload", Some(WebOp::Go(page, id, WebGo::Reload)), false));
    }
    if rect.width() >= 300.0 && card.live {
        buttons.push((
            glyph("arrow-right", icons::ARROW_RIGHT),
            "Forward",
            Some(WebOp::Go(page, id, WebGo::Forward)),
            false,
        ));
        buttons.push((glyph("arrow-left", icons::ARROW_LEFT), "Back", Some(WebOp::Go(page, id, WebGo::Back)), false));
    }
    if let Some(now) = card.device.filter(|_| rect.width() >= 340.0) {
        for device in Device::ALL.into_iter().rev() {
            let (icon, tip) = match device {
                Device::Phone => (glyph("device-mobile", "P"), "Phone size"),
                Device::Tablet => (glyph("symbol-misc", "T"), "Tablet size"),
                Device::Desktop => (glyph("device-desktop", "D"), "Desktop size"),
            };
            buttons.push((icon, tip, Some(WebOp::Device(page, id, device)), device == now));
        }
    }
    let mut right = head.right() - 4.0;
    for (icon, tip, op, on) in buttons {
        let at = Rect::from_center_size(Pos2::new(right - BUTTON * 0.5, mid), Vec2::new(BUTTON, BUTTON - 4.0));
        right -= BUTTON;
        let Some(seen) = Some(at.intersect(clip)).filter(|seen| seen.is_positive()) else { continue };
        let resp = ui.interact(seen, egui::Id::unique(("web card button", page, id, tip)), Sense::click());
        if resp.hovered() {
            painter.rect_filled(at, 5.0, pal().hover);
        }
        let colour = match (on, resp.hovered()) {
            (true, _) => pal().accent,
            (false, true) => pal().text,
            (false, false) => pal().text_dim,
        };
        painter.text(at.center(), Align2::CENTER_CENTER, icon, FontId::proportional(13.0), colour);
        if resp.on_hover_text(tip).clicked() {
            actions.extend(op.map(Action::Web));
        }
    }
    let words = Rect::from_min_max(Pos2::new(head.left() + 28.0, head.top()), Pos2::new(right - 4.0, head.bottom()));
    if words.width() > 12.0 {
        let mut job = egui::text::LayoutJob::simple_singleline(card.title.clone(), font, pal().text);
        job.wrap = egui::text::TextWrapping::truncate_at_width(words.width());
        let galley = painter.layout_job(job);
        painter.galley(Pos2::new(words.left(), mid - galley.size().y * 0.5), galley, pal().text);
    }
    if let Some(seen) = Some(words.intersect(clip)).filter(|seen| seen.is_positive()) {
        let resp = ui.interact(seen, egui::Id::unique(("web card title", page, id)), Sense::click_and_drag());
        if resp.dragged() && resp.drag_delta() != Vec2::ZERO {
            actions.push(Action::Web(WebOp::Move(page, id, resp.drag_delta())));
        }
        if resp.double_clicked() {
            actions.push(Action::Web(WebOp::Ask(Some((page, id)))));
        } else if resp.clicked() {
            actions.push(Action::Web(WebOp::Focus(page, id)));
        }
        if resp.secondary_clicked() {
            actions.push(Action::Web(WebOp::Menu(page, id)));
        }
        resp.on_hover_text(&card.url);
    }
    if let Some(seen) = Some(head.intersect(clip)).filter(|seen| seen.is_positive()) {
        st.floating.push(seen);
    }
    let grip = grip_of(rect);
    if let Some(seen) = Some(grip.intersect(clip)).filter(|seen| seen.is_positive() && body.height() > GRIP * 2.0) {
        let resp = ui.interact(seen, egui::Id::unique(("web card grip", page, id)), Sense::drag());
        let colour = if resp.hovered() || resp.dragged() { pal().text } else { pal().text_faint };
        painter.rect_filled(grip, egui::CornerRadius { nw: 4, ne: 0, sw: 0, se: ROUND as u8 }, pal().raised);
        for k in [4.0, 8.0] {
            painter.line_segment(
                [grip.right_bottom() - Vec2::new(k, 2.0), grip.right_bottom() - Vec2::new(2.0, k)],
                Stroke::new(1.0, colour),
            );
        }
        if resp.dragged() && resp.drag_delta() != Vec2::ZERO {
            actions.push(Action::Web(WebOp::Resize(page, id, resp.drag_delta())));
        }
        resp.on_hover_cursor(egui::CursorIcon::ResizeNwSe);
        st.floating.push(seen);
    }
}

fn body_picture(painter: &egui::Painter, card: &ShownWeb, body: Rect) {
    if body.height() < 4.0 {
        return;
    }
    let Some((picture, size)) = card.picture else {
        let font = FontId::proportional(12.0);
        let words = match body.width() >= 160.0 && body.height() >= 60.0 {
            true => card.url.as_str(),
            false => "",
        };
        let mut job = egui::text::LayoutJob::simple_singleline(words.to_string(), font, pal().text_faint);
        job.wrap = egui::text::TextWrapping::truncate_at_width((body.width() - 24.0).max(0.0));
        let galley = painter.layout_job(job);
        painter.galley(body.center() - galley.size() * 0.5, galley, pal().text_faint);
        return;
    };
    let inner = Rect::from_min_max(body.min + Vec2::new(1.0, 0.0), body.max - Vec2::new(1.0, 1.0));
    let (shown, tall) = match size {
        [w, h] if w > 0 && h > 0 => {
            let full = inner.width() * h as f32 / w as f32;
            match full >= inner.height() {
                true => (inner, inner.height() / full),
                false => (Rect::from_min_size(inner.min, Vec2::new(inner.width(), full)), 1.0),
            }
        }
        _ => (inner, 1.0),
    };
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, tall));
    painter.image(picture, shown, uv, Color32::WHITE);
}
