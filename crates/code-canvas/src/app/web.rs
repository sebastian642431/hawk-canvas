use super::*;
use crate::ui::{Trail, WebOp};
use crate::web_card::{self, Device, Pin, Snapshots};
use crate::webview::{WebEvent, WebGo};

const CAPTURE_AFTER: Duration = Duration::from_millis(1200);
const LONGEST_URL: usize = 8192;
const RELOAD_WAIT: Duration = Duration::from_millis(web_card::RELOAD_AFTER_MS);

#[derive(Default)]
pub(super) struct WebState {
    snapshots: Option<Snapshots>,
    live: Vec<Live>,
    due: Vec<(String, Instant)>,
    reload_at: Option<Instant>,
    asking: Vec<(String, u64)>,
    sent: Vec<(String, u64)>,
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

fn head_in(console: &crate::consoles::Consoles, tab: u64) -> Option<egui::Rect> {
    console.heads.get(&console.tab(tab)?.card).copied()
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
                    device: card.device,
                });
                let handle = web_card::handle(page.id, card.id);
                let head = self
                    .web
                    .sent
                    .iter()
                    .find(|(sent, _)| *sent == handle)
                    .and_then(|(_, tab)| head_in(&self.ui.console, *tab));
                if let Some(head) = head.filter(|_| i == self.active) {
                    self.ui.web_trails.push([egui::pos2(at.right() / s, (at.y + at.h * 0.5) / s), head.center()]);
                }
            }
            for (id, pin) in page.web.pins() {
                let Some(card) = page.web.get(id) else { continue };
                let b = on_screen(&view, card.rect());
                let to = egui::pos2(b.x / s, (b.y + b.h * 0.5) / s);
                let from = match pin {
                    Pin::File(path) => page
                        .ready()
                        .and_then(|r| {
                            Some(on_screen(&view, r.layout.nodes[r.layout.node_for_path(&r.repo, &path)?].rect))
                        })
                        .map(|a| egui::pos2(a.right() / s, (a.y + a.h * 0.5) / s)),
                    Pin::Console(tab) => {
                        head_in(&self.ui.console, tab).filter(|_| i == self.active).map(|head| head.center())
                    }
                };
                if let Some(from) = from {
                    self.ui.web_trails.push([from, to]);
                }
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
        if self.web.reload_at.is_some_and(|at| now >= at) {
            self.web_reload();
        }
        let next = self.web.due.iter().map(|(_, at)| *at).chain(self.web.reload_at).min();
        if let Some(next) = next {
            self.next_repaint = Some(self.next_repaint.map_or(next, |was| was.min(next)));
        }
        if fresh {
            self.request_redraw();
        }
    }

    pub(super) fn web_changed(&mut self, files: &[PathBuf]) {
        let wanted = self.pages.iter().any(|page| page.web.has_preview());
        if wanted && files.iter().any(|file| web_card::reloads_for(file)) {
            self.web.reload_at = Some(Instant::now() + RELOAD_WAIT);
            self.request_redraw();
        }
    }

    fn web_reload(&mut self) {
        let mut waiting = false;
        let mut now = Vec::new();
        for page in &self.pages {
            for card in page.web.cards.iter().filter(|card| card.device.is_some()) {
                let quiet = match card.pin {
                    Some(Pin::Console(tab)) => self
                        .ui
                        .console
                        .tab(tab)
                        .and_then(|tab| tab.term.as_ref())
                        .is_none_or(|term| term.quiet_for(RELOAD_WAIT)),
                    _ => true,
                };
                match quiet {
                    true => now.push(web_card::handle(page.id, card.id)),
                    false => waiting = true,
                }
            }
        }
        for handle in now {
            log::info!("a preview reloads after a change: {handle}");
            self.webviews.web_go(&handle, WebGo::Reload);
        }
        self.web.reload_at = waiting.then(|| Instant::now() + RELOAD_WAIT);
    }

    fn assistants(&self) -> Vec<(u64, String)> {
        let found = self.ui.console.tabs.iter().filter(|tab| !tab.ended());
        let found = found
            .filter(|tab| tab.term.as_ref().and_then(|term| term.command()).and_then(web_card::assistant_of).is_some());
        found.map(|tab| (tab.id, tab.title())).collect()
    }

    fn world_size(&self, size: [f32; 2]) -> [f32; 2] {
        let zoom = self.pages.get(self.active).map_or(1.0, |page| page.camera.view(self.viewport()).zoom);
        let s = self.scale();
        [size[0] * s / zoom, size[1] * s / zoom]
    }

    fn open_docs(&mut self, path: &str, url: &str) {
        let clear = self.clear();
        let [w, h] = self.world_size([clear.w * 0.5, clear.h * 0.7]);
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let pin = Pin::File(path.to_string());
        if let Some(id) = page.web.find_pinned(&pin, url) {
            return self.want_web(self.active, id);
        }
        let anchor = page.ready().and_then(|r| Some(r.layout.nodes[r.layout.node_for_path(&r.repo, path)?].rect));
        let Some(anchor) = anchor else { return };
        let at = web_card::pinned_place(&anchor, [w, h], &page.web.pinned_rects(&pin));
        let Some(id) = page.web.open_pinned(url, at, pin, None) else { return };
        log::info!("docs open as card {id}: {}", web_card::plain(url, web_card::URL_CHARS));
        self.want_web(self.active, id);
    }

    pub(super) fn console_preview(&mut self, tab: u64) {
        let local = self.ui.console.tab(tab).and_then(|tab| tab.term.as_ref()).and_then(|term| term.local);
        let Some(url) = local.map(|local| local.url()) else {
            return self.ext.notice(ext::Level::Info, "web", "No local address was printed in that console yet.");
        };
        let (vp, clear) = (self.viewport(), self.clear());
        let [w, h] = self.world_size(Device::default().size());
        let Some(page) = self.pages.get_mut(self.active) else {
            return self.ext.notice(ext::Level::Info, "web", "Open a folder first: a preview is a card on its canvas.");
        };
        let pin = Pin::Console(tab);
        if let Some(id) = page.web.find_pinned(&pin, &url) {
            return self.want_web(self.active, id);
        }
        let center = page.camera.view(vp).to_world(clear.center());
        let at = Rect::new(center[0] - w * 0.5, center[1] - h * 0.5, w, h);
        let Some(id) = page.web.open_pinned(&url, at, pin, Some(Device::default())) else { return };
        log::info!("a preview opens as card {id}: {url}");
        let (s, vp) = (self.scale(), self.viewport());
        if let Some(page) = self.pages.get_mut(self.active) {
            page.target = Some(Camera::fit(at, clear, vp, 24.0 * s));
        }
        self.want_web(self.active, id);
    }

    fn web_send(&mut self, i: usize, id: u64, tab: u64) {
        let Some(handle) = self.web_handle(i, id) else { return };
        if !self.webviews.is_web(&handle) {
            let why = "The page text is read from the live page: click the card to show it live first.";
            return self.ext.notice(ext::Level::Info, "web", why);
        }
        if !self.assistants().iter().any(|(at, _)| *at == tab) {
            let why = "That console is not running Claude or Codex any more.";
            return self.ext.notice(ext::Level::Info, "web", why);
        }
        self.web.asking.retain(|(asking, _)| *asking != handle);
        self.web.asking.push((handle.clone(), tab));
        self.webviews.web_text(&handle);
    }

    fn web_text_arrived(&mut self, handle: &str, i: usize, id: u64, text: &str) {
        let Some(at) = self.web.asking.iter().position(|(asking, _)| asking == handle) else { return };
        let (_, tab) = self.web.asking.remove(at);
        let url = self.pages[i].web.get(id).map(|card| card.url.clone()).unwrap_or_default();
        if text.trim().is_empty() {
            return self.ext.notice(ext::Level::Info, "web", "The page has no text to send.");
        }
        let ready = self.assistants().iter().any(|(at, _)| *at == tab);
        let message = web_card::for_assistant(&url, text);
        let sent = ready
            && self.ui.console.tab_mut(tab).and_then(|tab| tab.term.as_mut()).is_some_and(|term| term.paste(&message));
        if !sent {
            let why = "The assistant is not ready for pasted text yet. Wait until it shows its prompt and try again.";
            return self.ext.notice(ext::Level::Warn, "web", why);
        }
        log::info!("the text of a web page was pasted into an assistant: {} bytes", message.len());
        self.web.sent.retain(|(sent, _)| sent != handle);
        self.web.sent.push((handle.to_string(), tab));
        self.ext.notice(
            ext::Level::Info,
            "web",
            "The page text was pasted into the assistant. Press Enter there to send it.",
        );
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
                WebEvent::Text(text) => {
                    self.web_text_arrived(&handle, i, id, &text);
                    continue;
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
        let assistants = self.assistants();
        let s = self.scale();
        self.ui.card_menu = Some(ui::CardMenu {
            at: egui::Pos2::new(point[0] / s, point[1] / s),
            folder: None,
            on: ui::MenuOn::Web { page: i, id, follow_here: card.follow_here, live, assistants },
            line: None,
            staged: false,
            unstaged: false,
            untracked: false,
            place: None,
            nothing_open: false,
            docs: None,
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
            self.web.asking.retain(|(asking, _)| *asking != handle);
            self.web.sent.retain(|(sent, _)| *sent != handle);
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
                    if go == WebGo::Reload && !self.webviews.is_web(&handle) {
                        self.want_web(i, id);
                    }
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
            WebOp::Docs(path, url) => self.open_docs(&path, &url),
            WebOp::Send(i, id, tab) => self.web_send(i, id, tab),
            WebOp::Device(i, id, device) => {
                let [w, h] = self.world_size(device.size());
                let Some(card) = self.pages.get_mut(i).and_then(|page| page.web.get_mut(id)) else { return };
                if card.device.is_some() {
                    let r = card.rect();
                    card.device = Some(device);
                    card.set_rect(Rect::new(r.x, r.y, w, h));
                    self.session_dirty = true;
                }
            }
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
                        let pin = match &card.pin {
                            Some(Pin::File(path)) => format!("file {path}"),
                            Some(Pin::Console(tab)) => format!("console {tab}"),
                            None => "none".to_string(),
                        };
                        let device = card.device.map_or("none", Device::name);
                        log::info!("script: web pin of card {} is {pin} device {device}", card.id);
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
            "docs" => {
                let mut words = rest.rsplitn(3, ' ');
                let (col, line, path) = (words.next(), words.next(), words.next());
                let parse = |word: Option<&str>| word.and_then(|word| word.parse::<usize>().ok());
                let found = (|| {
                    let (line, col, path) = (parse(line)?, parse(col)?, path?.trim());
                    let r = self.pages.get(self.active)?.ready()?;
                    let f = &r.repo.files[r.repo.file_index(path)?];
                    let docs = crate::docs::in_manifest(&f.name, f.text(), line)
                        .or_else(|| crate::docs::at(&f.name, f.line(line), col))?;
                    Some((path.to_string(), docs))
                })();
                match found {
                    Some((path, docs)) => {
                        log::info!("script: web docs {} -> {}", docs.label, docs.url);
                        self.open_docs(&path, &docs.url);
                    }
                    None => log::warn!("script: web docs {rest}: nothing to open"),
                }
            }
            "preview" => {
                let tab = rest.parse().ok().or(self.ui.console.current);
                match tab {
                    Some(tab) => self.console_preview(tab),
                    None => log::warn!("script: web preview: no console"),
                }
            }
            "device" => {
                let (Some(device), Some((i, id))) = (Device::parse(rest), self.current_web()) else {
                    return log::warn!("script: web device {rest}: no preview card in focus");
                };
                self.web_op(WebOp::Device(i, id, device));
            }
            "reload" => {
                if let Some((i, id)) = self.current_web() {
                    self.web_op(WebOp::Go(i, id, WebGo::Reload));
                }
            }
            "send" => {
                let (Some((i, id)), Some((tab, _))) = (self.current_web(), self.assistants().first().cloned()) else {
                    return log::warn!("script: web send: no card in focus or no assistant console");
                };
                self.web_send(i, id, tab);
            }
            "fit" => self.web_op(WebOp::Trail(Trail::Fit, None)),
            "tidy" => self.web_op(WebOp::Trail(Trail::Tidy, None)),
            "close-branch" => self.web_op(WebOp::Trail(Trail::CloseBranch, None)),
            "close-children" => self.web_op(WebOp::Trail(Trail::CloseChildren, None)),
            _ => log::warn!("script: web {arg}: unknown"),
        }
    }
}
