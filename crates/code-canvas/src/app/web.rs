use super::*;
use crate::ui::{Trail, WebOp};
use crate::web_card::{self, Snapshots};
use crate::webview::WebEvent;

const CAPTURE_AFTER: Duration = Duration::from_millis(1200);
const LONGEST_URL: usize = 8192;

#[derive(Default)]
pub(super) struct WebState {
    snapshots: Option<Snapshots>,
    live: Vec<Live>,
    due: Vec<(String, Instant)>,
}

struct Live {
    handle: String,
    whole: bool,
}

fn on_screen(view: &canvas_render::View, r: Rect) -> Rect {
    let [x0, y0] = view.to_screen([r.x, r.y]);
    let [x1, y1] = view.to_screen([r.right(), r.bottom()]);
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

fn body_of(card: Rect, s: f32) -> Rect {
    let head = (web_card::HEADER * s).min(card.h);
    Rect::new(card.x.round(), (card.y + head).round(), card.w.round(), (card.h - head).round())
}

fn points(r: Rect, s: f32) -> egui::Rect {
    egui::Rect::from_min_size(egui::pos2(r.x / s, r.y / s), egui::vec2(r.w / s, r.h / s))
}

impl App {
    pub(super) fn open_web_card(&mut self, url: &str) -> bool {
        if !web_card::allowed(url) || url.len() > LONGEST_URL {
            return false;
        }
        let (vp, follow, clear) = (self.viewport(), self.ui.prefs.web_follow_here, self.clear());
        let Some(page) = self.pages.get_mut(self.active) else { return false };
        let view = page.camera.view(vp);
        let center = view.to_world(clear.center());
        let Some(id) = page.web.open(url, center, follow) else { return false };
        let (w, h) = (clear.w * 0.6 / view.zoom, clear.h * 0.7 / view.zoom);
        if let Some(card) = page.web.get_mut(id) {
            card.set_rect(Rect::new(center[0] - w * 0.5, center[1] - h * 0.5, w, h));
        }
        self.want_web(self.active, id);
        log::info!("a web page opens as card {id}");
        true
    }

    fn web_card_of(&self, handle: &str) -> Option<(usize, u64)> {
        let (page_id, id) = web_card::of_handle(handle)?;
        let i = self.pages.iter().position(|page| page.id == page_id)?;
        self.pages[i].web.get(id).map(|_| (i, id))
    }

    fn web_handle(&self, i: usize, id: u64) -> Option<String> {
        let page = self.pages.get(i)?;
        page.web.get(id).map(|_| web_card::handle(page.id, id))
    }

    fn want_web(&mut self, i: usize, id: u64) {
        for (at, page) in self.pages.iter_mut().enumerate() {
            page.web.wanted = (at == i).then_some(id).filter(|id| page.web.get(*id).is_some());
        }
        self.session_dirty = true;
        self.request_redraw();
    }

    fn current_web(&self) -> Option<(usize, u64)> {
        let active = self.pages.get(self.active).and_then(|page| page.web.wanted).map(|id| (self.active, id));
        let wanted = || self.pages.iter().enumerate().find_map(|(i, page)| page.web.wanted.map(|id| (i, id)));
        let live = || self.web.live.first().and_then(|live| self.web_card_of(&live.handle));
        active.or_else(wanted).or_else(live)
    }

    pub(super) fn place_web(&mut self) {
        let (vp, s, area) = (self.viewport(), self.scale(), self.canvas);
        let focus = self.clear().center();
        let in_tab = self.ui.tabs.front().is_some();
        let shown = self.shown();
        self.ui.web.clear();
        self.ui.web_trails.clear();
        let snapshots = self.web.snapshots.get_or_insert_with(|| Snapshots::new(web_card::snapshot_dir()));
        let fresh = self.gfx.as_ref().is_some_and(|g| snapshots.poll(&g.egui));
        let mut seen: Vec<((usize, u64), Rect)> = Vec::new();
        let mut wanted = None;
        for i in shown.into_iter().filter(|_| !in_tab) {
            let Some(page) = self.pages.get(i).filter(|page| !page.web.is_empty()) else { continue };
            if wanted.is_none() || i == self.active {
                wanted = page.web.wanted.map(|id| (i, id)).or(wanted);
            }
            let view = page.camera.view(vp);
            for card in &page.web.cards {
                let at = on_screen(&view, card.rect());
                if !at.intersects(&area) {
                    continue;
                }
                seen.push(((i, card.id), body_of(at, s)));
                self.ui.web.push(ui::ShownWeb {
                    page: i,
                    id: card.id,
                    card: points(at, s),
                    title: card.label(),
                    url: web_card::plain(&card.url, web_card::URL_CHARS),
                    picture: snapshots.get(&card.url),
                    live: false,
                    follow_here: card.follow_here,
                    wanted: page.web.wanted == Some(card.id),
                });
            }
            for (parent, child) in page.web.trails() {
                let (Some(a), Some(b)) = (page.web.get(parent), page.web.get(child)) else { continue };
                let (a, b) = (on_screen(&view, a.rect()), on_screen(&view, b.rect()));
                let from = egui::pos2(a.right() / s, (a.y + a.h * 0.5) / s);
                let to = egui::pos2(b.x / s, (b.y + b.h * 0.5) / s);
                let reach = Rect::new(
                    a.right().min(b.x),
                    a.y.min(b.y),
                    (a.right() - b.x).abs(),
                    a.bottom().max(b.bottom()) - a.y.min(b.y),
                );
                if reach.intersects(&area) {
                    self.ui.web_trails.push([from, to]);
                }
            }
        }
        let cap = match (cfg!(windows), self.ui.prefs.web_two_live) {
            (false, _) => 0,
            (true, true) => 2,
            (true, false) => 1,
        };
        let live = match cap {
            0 => Vec::new(),
            _ => web_card::choose_live(&seen, area, focus, s, cap, wanted),
        };
        for card in &mut self.ui.web {
            card.live = live.contains(&(card.page, card.id));
        }
        let now_live: Vec<(String, Rect, String, bool)> = live
            .iter()
            .filter_map(|&(i, id)| {
                let page = self.pages.get(i)?;
                let card = page.web.get(id)?;
                let body = seen.iter().find(|(at, _)| *at == (i, id))?.1;
                Some((web_card::handle(page.id, id), body, card.url.clone(), card.follow_here))
            })
            .collect();
        let before = std::mem::take(&mut self.web.live);
        for gone in before.iter().filter(|was| !now_live.iter().any(|(handle, ..)| *handle == was.handle)) {
            if gone.whole {
                self.snap(&gone.handle);
            }
            log::info!("a web page stops being live: {}", gone.handle);
            self.webviews.close(&gone.handle);
            self.web.due.retain(|(handle, _)| *handle != gone.handle);
        }
        for (handle, body, url, follow) in now_live {
            if !before.iter().any(|was| was.handle == handle) {
                log::info!("a web page is live: {handle}");
            }
            self.webviews.open_web(&handle, &url, follow);
            self.web.live.push(Live { handle, whole: area.contains_rect(&body) });
        }
        let now = Instant::now();
        let ready: Vec<String> =
            self.web.due.iter().filter(|(_, at)| now >= *at).map(|(handle, _)| handle.clone()).collect();
        self.web.due.retain(|(_, at)| now < *at);
        for handle in ready {
            if self.web.live.iter().any(|live| live.handle == handle && live.whole) {
                self.snap(&handle);
            }
        }
        if let Some(next) = self.web.due.iter().map(|(_, at)| *at).min() {
            self.next_repaint = Some(self.next_repaint.map_or(next, |was| was.min(next)));
        }
        if fresh {
            self.request_redraw();
        }
    }

    fn snap(&mut self, handle: &str) {
        let Some((i, id)) = self.web_card_of(handle) else { return };
        let Some(url) = self.pages[i].web.get(id).map(|card| card.url.clone()) else { return };
        let Some(picture) = self.webviews.capture(handle) else { return };
        let (Some(g), Some(snapshots)) = (self.gfx.as_ref(), self.web.snapshots.as_mut()) else { return };
        snapshots.store(&g.egui, &url, picture);
        log::info!("a web page snapshot was stored for {handle}");
    }

    pub(super) fn web_places(&self) -> Vec<(String, Rect)> {
        if self.ui.tabs.front().is_some() {
            return Vec::new();
        }
        let (vp, s) = (self.viewport(), self.scale());
        let place = |live: &Live| {
            let (i, id) = self.web_card_of(&live.handle)?;
            let page = &self.pages[i];
            let at = on_screen(&page.camera.view(vp), page.web.get(id)?.rect());
            Some((live.handle.clone(), body_of(at, s)))
        };
        self.web.live.iter().filter_map(place).collect()
    }

    pub(super) fn web_events(&mut self) {
        for (handle, event) in self.webviews.take_web() {
            let Some((i, id)) = self.web_card_of(&handle) else { continue };
            let active = i == self.active;
            let page = &mut self.pages[i];
            match event {
                WebEvent::Title(title) => {
                    if let Some(card) = page.web.get_mut(id) {
                        card.title = web_card::plain(&title, web_card::TITLE_CHARS);
                    }
                }
                WebEvent::Address(url) | WebEvent::Loaded(url)
                    if !web_card::allowed(&url) || url.len() > LONGEST_URL => {}
                WebEvent::Address(url) => {
                    if let Some(card) = page.web.get_mut(id).filter(|card| card.url != url) {
                        card.url = url;
                        card.title.clear();
                    }
                }
                WebEvent::Loaded(url) => {
                    if let Some(card) = page.web.get_mut(id) {
                        card.url = url;
                    }
                    log::info!("a web page loaded in {handle}");
                    self.web.due.retain(|(due, _)| *due != handle);
                    self.web.due.push((handle, Instant::now() + CAPTURE_AFTER));
                }
                WebEvent::Opens(url) => {
                    if url.len() > LONGEST_URL {
                        continue;
                    }
                    let Some(child) = page.web.open_child(id, &url) else { continue };
                    log::info!("a link opens web card {child} from card {id}");
                    if active {
                        self.want_web(i, child);
                    }
                }
            }
            self.session_dirty = true;
            self.request_redraw();
        }
    }

    pub(super) fn web_click(&mut self, pos: [f32; 2]) -> bool {
        let vp = self.viewport();
        let hit = self.shown().into_iter().rev().find_map(|i| {
            let page = self.pages.get(i)?;
            page.web.hit(page.camera.view(vp).to_world(pos)).map(|id| (i, id))
        });
        let Some((i, id)) = hit.filter(|_| self.ui.tabs.front().is_none()) else { return false };
        self.want_web(i, id);
        true
    }

    pub(super) fn web_menu(&mut self, point: [f32; 2]) -> bool {
        let vp = self.viewport();
        let hit = self.shown().into_iter().rev().find_map(|i| {
            let page = self.pages.get(i)?;
            page.web.hit(page.camera.view(vp).to_world(point)).map(|id| (i, id))
        });
        let Some((i, id)) = hit.filter(|_| self.ui.tabs.front().is_none()) else { return false };
        self.open_web_menu(i, id, point);
        true
    }

    fn open_web_menu(&mut self, i: usize, id: u64, point: [f32; 2]) {
        let Some(handle) = self.web_handle(i, id) else { return };
        let Some(card) = self.pages[i].web.get(id) else { return };
        let live = self.web.live.iter().any(|live| live.handle == handle);
        let s = self.scale();
        self.ui.card_menu = Some(ui::CardMenu {
            at: egui::Pos2::new(point[0] / s, point[1] / s),
            folder: None,
            on: ui::MenuOn::Web { page: i, id, follow_here: card.follow_here, live },
            line: None,
            staged: false,
            unstaged: false,
            untracked: false,
            place: None,
            nothing_open: false,
        });
        self.request_redraw();
    }

    pub(super) fn web_address(&mut self, card: Option<(usize, u64)>, typed: &str) {
        let Some(url) = web_card::address(typed).filter(|url| url.len() <= LONGEST_URL) else {
            let why = "That is not a web address: only http, https and about:blank pages open on the canvas.";
            return self.ext.notice(ext::Level::Warn, "web", why);
        };
        match card {
            Some((i, id)) => {
                let Some(handle) = self.web_handle(i, id) else { return };
                if let Some(card) = self.pages[i].web.get_mut(id) {
                    card.url = url.clone();
                    card.title.clear();
                }
                self.webviews.web_load(&handle, &url);
                self.want_web(i, id);
            }
            None => {
                if !self.open_web_card(&url) {
                    let why = "Open a folder first: a web page is a card on a folder's canvas.";
                    self.ext.notice(ext::Level::Info, "web", why);
                }
            }
        }
    }

    fn close_web(&mut self, i: usize, gone: Vec<u64>) {
        let Some(page_id) = self.pages.get(i).map(|page| page.id) else { return };
        log::info!("web page cards closed: {}", gone.len());
        for id in gone {
            let handle = web_card::handle(page_id, id);
            self.webviews.close(&handle);
            self.web.live.retain(|live| live.handle != handle);
            self.web.due.retain(|(due, _)| *due != handle);
        }
        self.session_dirty = true;
    }

    pub(super) fn web_op(&mut self, op: WebOp) {
        let (vp, s) = (self.viewport(), self.scale());
        match op {
            WebOp::Ask(card) => {
                let shown = card.and_then(|(i, id)| self.pages.get(i)?.web.get(id)).map(|card| card.url.clone());
                let title = if card.is_some() { "Go to an address" } else { "Open a web page" };
                let text = "It opens as a card on the canvas. Only http, https and about:blank pages open.".to_string();
                let mut ask = ui::Ask::new(ui::Asked::WebAddress { card, name: String::new() }, title, text)
                    .choice("Open", ui::ChoiceLook::Main, ui::Answer::Yes)
                    .choice("Cancel", ui::ChoiceLook::Plain, ui::Answer::Cancel);
                ask.danger = false;
                ask.field = Some("https://docs.rs or localhost:3000");
                ask.typed = shown.filter(|url| url != "about:blank").unwrap_or_default();
                self.ui.ask = Some(ask);
            }
            WebOp::Focus(i, id) => self.want_web(i, id),
            WebOp::Move(i, id, by) => {
                let Some(page) = self.pages.get_mut(i) else { return };
                let zoom = page.camera.view(vp).zoom;
                if let Some(card) = page.web.get_mut(id) {
                    card.at[0] += by.x * s / zoom;
                    card.at[1] += by.y * s / zoom;
                    self.session_dirty = true;
                }
            }
            WebOp::Resize(i, id, by) => {
                let Some(page) = self.pages.get_mut(i) else { return };
                let zoom = page.camera.view(vp).zoom;
                if let Some(card) = page.web.get_mut(id) {
                    let r = card.rect();
                    card.set_rect(Rect::new(r.x, r.y, r.w + by.x * s / zoom, r.h + by.y * s / zoom));
                    self.session_dirty = true;
                }
            }
            WebOp::Go(i, id, go) => {
                if let Some(handle) = self.web_handle(i, id) {
                    self.webviews.web_go(&handle, go);
                }
            }
            WebOp::FollowHere(i, id, on) => {
                let Some(handle) = self.web_handle(i, id) else { return };
                let Some(card) = self.pages[i].web.get_mut(id) else { return };
                card.follow_here = on;
                let url = card.url.clone();
                if self.webviews.is_web(&handle) {
                    self.webviews.open_web(&handle, &url, on);
                }
                self.session_dirty = true;
            }
            WebOp::Outside(i, id) => {
                let url = self.pages.get(i).and_then(|page| page.web.get(id)).map(|card| card.url.clone());
                let Some(url) = url.filter(|url| url.starts_with("http://") || url.starts_with("https://")) else {
                    return;
                };
                if let Err(why) = crate::files::open_web_link(&url) {
                    self.ext.notice(ext::Level::Warn, "web", format!("The page was not opened in the browser: {why}."));
                }
            }
            WebOp::Close(i, id) => {
                let Some(page) = self.pages.get_mut(i) else { return };
                let gone = page.web.close(id);
                self.close_web(i, gone);
            }
            WebOp::Menu(i, id) => self.open_web_menu(i, id, self.cursor),
            WebOp::Trail(trail, at) => {
                let Some((i, id)) = at.or_else(|| self.current_web()) else {
                    return self.ext.notice(ext::Level::Info, "web", "No web page card is in focus: click one first.");
                };
                self.web_trail(trail, i, id);
            }
        }
        self.request_redraw();
    }

    fn web_trail(&mut self, trail: Trail, i: usize, id: u64) {
        let (vp, s, clear) = (self.viewport(), self.scale(), self.clear());
        let Some(page) = self.pages.get_mut(i) else { return };
        if page.web.get(id).is_none() {
            return;
        }
        match trail {
            Trail::Fit => {
                let Some(bounds) = page.web.trail_bounds(id) else { return };
                page.target = Some(Camera::fit(bounds, clear, vp, 24.0 * s));
            }
            Trail::Tidy => {
                let root = page.web.root_of(id);
                page.web.tidy(root);
                self.session_dirty = true;
            }
            Trail::CloseBranch => {
                let gone = page.web.close_branch(id);
                self.close_web(i, gone);
            }
            Trail::CloseChildren => {
                let gone = page.web.close_children(id);
                self.close_web(i, gone);
            }
        }
    }

    pub(super) fn script_web(&mut self, arg: &str) {
        let (verb, rest) = arg.split_once(' ').map_or((arg, ""), |(verb, rest)| (verb, rest.trim()));
        match verb {
            "open" => {
                let opened = self.open_web_card(rest);
                log::info!("script: web open {}", if opened { "done" } else { "refused" });
            }
            "report" => {
                for (i, page) in self.pages.iter().enumerate() {
                    for card in &page.web.cards {
                        let handle = web_card::handle(page.id, card.id);
                        let live = self.web.live.iter().any(|live| live.handle == handle);
                        let path = web_card::snapshot_path(&web_card::snapshot_dir(), &card.url);
                        log::info!(
                            "script: web card {} of folder {i} parent {:?} {} snapshot {} follow {} url {} title {:?}",
                            card.id,
                            card.parent,
                            if live { "live" } else { "picture" },
                            if path.exists() { "saved" } else { "none" },
                            card.follow_here,
                            web_card::plain(&card.url, web_card::URL_CHARS),
                            card.label(),
                        );
                    }
                }
            }
            "click" => {
                let Some((i, id)) = self.current_web() else { return log::warn!("script: web click with no card") };
                let Some(handle) = self.web_handle(i, id) else { return };
                let target = serde_json::to_string(rest).unwrap_or_default();
                self.webviews.run_in(&handle, &format!("document.querySelector({target}).click()"));
            }
            "focus" => {
                let id = rest
                    .parse()
                    .ok()
                    .filter(|id| self.pages.get(self.active).is_some_and(|page| page.web.get(*id).is_some()));
                match id {
                    Some(id) => self.want_web(self.active, id),
                    None => log::warn!("script: web focus {rest}: no such card"),
                }
            }
            "follow" => {
                if let Some((i, id)) = self.current_web() {
                    self.web_op(WebOp::FollowHere(i, id, rest == "on"));
                }
            }
            "fit" => self.web_op(WebOp::Trail(Trail::Fit, None)),
            "tidy" => self.web_op(WebOp::Trail(Trail::Tidy, None)),
            "close-branch" => self.web_op(WebOp::Trail(Trail::CloseBranch, None)),
            "close-children" => self.web_op(WebOp::Trail(Trail::CloseChildren, None)),
            _ => log::warn!("script: web {arg}: unknown"),
        }
    }
}
