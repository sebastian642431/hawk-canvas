use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::{Align2, FontId, Pos2, Rect, Sense, Stroke, Vec2};

use super::{pal, Action, UiState};
use crate::codicons;

pub const MOST: usize = 5;
pub const LASTS: Duration = Duration::from_secs(5);
const HEIGHT: f32 = 24.0;
const EDGE: f32 = 14.0;
const GAP: f32 = 4.0;
const NAME_MOST: f32 = 190.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub page: u32,
    pub rel: String,
    pub until: Instant,
}

#[derive(Default)]
pub struct Markers {
    items: Vec<Marker>,
    agents: HashMap<String, u64>,
    pub cards: Vec<(String, Rect)>,
}

impl Markers {
    pub fn touch(&mut self, now: Instant, page: u32, rel: &str) {
        if rel.is_empty() {
            return;
        }
        self.items.retain(|m| now < m.until && !(m.page == page && m.rel == rel));
        log::info!("change marker: {rel}");
        self.items.push(Marker { page, rel: rel.to_string(), until: now + LASTS });
        let extra = self.items.len().saturating_sub(MOST);
        self.items.drain(..extra);
    }

    pub fn agent_moved(&mut self, key: &str, moved: u64) -> bool {
        match self.agents.get_mut(key) {
            Some(seen) if *seen == moved => false,
            Some(seen) => {
                *seen = moved;
                true
            }
            None => {
                self.agents.insert(key.to_string(), moved);
                true
            }
        }
    }

    pub fn expire(&mut self, now: Instant) {
        self.items.retain(|m| now < m.until);
    }

    pub fn live(&self, now: Instant, page: u32) -> impl Iterator<Item = &Marker> {
        self.items.iter().filter(move |m| m.page == page && now < m.until)
    }

    pub fn next_expiry(&self) -> Option<Instant> {
        self.items.iter().map(|m| m.until).min()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toward {
    Left,
    Right,
    Up,
    Down,
}

impl Toward {
    fn icon(self) -> &'static str {
        let (name, plain) = match self {
            Toward::Left => ("arrow-left", "\u{2190}"),
            Toward::Right => ("arrow-right", "\u{2192}"),
            Toward::Up => ("arrow-up", "\u{2191}"),
            Toward::Down => ("arrow-down", "\u{2193}"),
        };
        codicons::glyph(name).unwrap_or(plain)
    }
}

pub fn toward(canvas: Rect, target: Pos2) -> Toward {
    let from = canvas.center();
    let dx = (target.x - from.x) / canvas.width().max(1.0);
    let dy = (target.y - from.y) / canvas.height().max(1.0);
    match (dx.abs() >= dy.abs(), dx < 0.0, dy < 0.0) {
        (true, true, _) => Toward::Left,
        (true, false, _) => Toward::Right,
        (false, _, true) => Toward::Up,
        (false, _, false) => Toward::Down,
    }
}

pub fn chip_center(area: Rect, size: Vec2, target: Pos2) -> Pos2 {
    let low = area.min + size * 0.5;
    let high = (area.max - size * 0.5).max(low);
    Pos2::new(target.x.clamp(low.x, high.x), target.y.clamp(low.y, high.y))
}

pub(super) fn markers(
    ctx: &egui::Context,
    st: &mut UiState,
    canvas: Rect,
    page: Option<u32>,
    actions: &mut Vec<Action>,
) {
    let Some(page) = page else { return };
    if st.markers.cards.is_empty() {
        return;
    }
    let now = Instant::now();
    let mut area = canvas.shrink(EDGE);
    if st.prefs.minimap && st.tabs.front().is_none() {
        area.max.x = (area.max.x - super::MINIMAP_REACH).max(area.min.x);
    }
    let mut placed: Vec<Rect> = Vec::new();
    let mut flights = Vec::new();
    let mut taken = Vec::new();
    for (rel, card) in &st.markers.cards {
        if card.intersects(canvas) || !st.markers.live(now, page).any(|m| &m.rel == rel) {
            continue;
        }
        let name = rel.rsplit('/').next().unwrap_or(rel);
        let toward = toward(canvas, card.center());
        let font = FontId::proportional(11.5);
        let galley = ctx.fonts_mut(|f| f.layout_no_wrap(name.to_string(), font.clone(), pal().text));
        let size = Vec2::new((galley.size().x.min(NAME_MOST) + 36.0).max(60.0), HEIGHT);
        let mut at = chip_center(area, size, card.center());
        for _ in 0..MOST {
            let rect = Rect::from_center_size(at, size);
            let Some(other) = placed.iter().find(|other| other.expand(GAP * 0.5).intersects(rect)) else { break };
            at.y += match rect.center().y >= other.center().y {
                true => other.bottom() - rect.top() + GAP,
                false => other.top() - rect.bottom() - GAP,
            };
            at = chip_center(area, size, at);
        }
        let rect = Rect::from_center_size(at, size);
        placed.push(rect);
        let id = egui::Id::unique("change marker").with((page, rel.as_str()));
        let shown = egui::Area::new(id).fixed_pos(rect.min).order(egui::Order::Middle).show(ctx, |ui| {
            ui.set_min_size(size);
            let hit = ui.interact(rect, id.with("hit"), Sense::click());
            let (fill, border) =
                if hit.hovered() { (pal().hover, pal().border_strong) } else { (pal().raised, pal().border) };
            let painter = ui.painter();
            painter.rect(rect, 7.0, fill, Stroke::new(1.0, border), egui::StrokeKind::Inside);
            let icon_at = Pos2::new(rect.left() + 13.0, rect.center().y);
            painter.text(icon_at, Align2::CENTER_CENTER, toward.icon(), FontId::proportional(13.0), pal().accent);
            let text = Rect::from_min_max(
                Pos2::new(rect.left() + 26.0, rect.top()),
                Pos2::new(rect.right() - 6.0, rect.bottom()),
            );
            let at = Pos2::new(text.left(), rect.center().y);
            painter.with_clip_rect(text).text(at, Align2::LEFT_CENTER, name, font, pal().text);
            hit
        });
        let hit = shown.inner.on_hover_text(format!("{rel}\nchanged out of view: click to go there"));
        if hit.clicked() {
            flights.push(rel.clone());
        }
        taken.push(shown.response.rect);
    }
    st.floating.extend(taken);
    actions.extend(flights.into_iter().map(Action::FlyToPath));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, secs: u64) -> Instant {
        start + Duration::from_secs(secs)
    }

    #[test]
    fn five_markers_at_most_and_the_oldest_goes() {
        let t0 = Instant::now();
        let mut m = Markers::default();
        for i in 0..8 {
            m.touch(t0, 1, &format!("src/f{i}.rs"));
        }
        let rels: Vec<&str> = m.live(t0, 1).map(|m| m.rel.as_str()).collect();
        assert_eq!(rels, ["src/f3.rs", "src/f4.rs", "src/f5.rs", "src/f6.rs", "src/f7.rs"]);
    }

    #[test]
    fn a_file_has_one_marker_and_touching_again_renews_it() {
        let t0 = Instant::now();
        let mut m = Markers::default();
        m.touch(t0, 1, "a.rs");
        m.touch(at(t0, 3), 1, "a.rs");
        assert_eq!(m.live(at(t0, 3), 1).count(), 1);
        assert_eq!(m.live(at(t0, 7), 1).count(), 1);
        assert_eq!(m.live(at(t0, 9), 1).count(), 0);
    }

    #[test]
    fn markers_end_after_five_seconds() {
        let t0 = Instant::now();
        let mut m = Markers::default();
        m.touch(t0, 1, "a.rs");
        m.touch(at(t0, 2), 1, "b.rs");
        assert_eq!(m.next_expiry(), Some(at(t0, 5)));
        assert_eq!(m.live(at(t0, 4), 1).count(), 2);
        assert_eq!(m.live(at(t0, 5), 1).count(), 1);
        m.expire(at(t0, 5));
        assert_eq!(m.next_expiry(), Some(at(t0, 7)));
        m.expire(at(t0, 8));
        assert_eq!(m.live(at(t0, 8), 1).count(), 0);
        assert_eq!(m.next_expiry(), None);
    }

    #[test]
    fn only_the_page_shown_has_markers() {
        let t0 = Instant::now();
        let mut m = Markers::default();
        m.touch(t0, 1, "a.rs");
        m.touch(t0, 2, "b.rs");
        assert_eq!(m.live(t0, 2).map(|m| m.rel.as_str()).collect::<Vec<_>>(), ["b.rs"]);
    }

    #[test]
    fn an_assistant_counts_once_for_each_move() {
        let mut m = Markers::default();
        assert!(m.agent_moved("a", 3));
        assert!(!m.agent_moved("a", 3));
        assert!(m.agent_moved("a", 4));
        assert!(m.agent_moved("b", 4));
    }

    #[test]
    fn the_arrow_points_where_the_file_is() {
        let canvas = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1000.0, 600.0));
        assert_eq!(toward(canvas, Pos2::new(-400.0, 300.0)), Toward::Left);
        assert_eq!(toward(canvas, Pos2::new(1500.0, 300.0)), Toward::Right);
        assert_eq!(toward(canvas, Pos2::new(500.0, -300.0)), Toward::Up);
        assert_eq!(toward(canvas, Pos2::new(500.0, 900.0)), Toward::Down);
    }

    #[test]
    fn the_chip_stays_inside_the_area() {
        let area = Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(990.0, 590.0));
        let size = Vec2::new(100.0, 24.0);
        let far = chip_center(area, size, Pos2::new(5000.0, -200.0));
        assert!(area.contains_rect(Rect::from_center_size(far, size)));
        assert_eq!(chip_center(area, size, Pos2::new(500.0, 300.0)), Pos2::new(500.0, 300.0));
    }
}
