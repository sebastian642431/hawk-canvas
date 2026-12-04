use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

use canvas_core::Rect;
use serde::{Deserialize, Serialize};

pub const WIDTH: f32 = 1024.0;
pub const HEIGHT: f32 = 720.0;
pub const GAP: f32 = 140.0;
pub const ROW_GAP: f32 = 60.0;
pub const SMALLEST: [f32; 2] = [320.0, 220.0];
pub const HEADER: f32 = 30.0;
pub const LIVE_CARD: [f32; 2] = [320.0, 200.0];
pub const LIVE_SEEN: [f32; 2] = [160.0, 100.0];
pub const HANDLE: &str = "web-page";
pub const TITLE_CHARS: usize = 120;
pub const URL_CHARS: usize = 300;
const KEPT_PICTURES: usize = 24;
pub const TEXT_CAP: usize = 200_000;
pub const PATH_CHARS: usize = 1024;
pub const RELOAD_AFTER_MS: u64 = 500;
const QUIET_DIRS: [&str; 5] = ["target", "node_modules", ".git", ".hawk", ".next"];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Pin {
    File(String),
    Console(u64),
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Device {
    #[default]
    Phone,
    Tablet,
    Desktop,
}

impl Device {
    pub const ALL: [Device; 3] = [Device::Phone, Device::Tablet, Device::Desktop];

    pub fn size(self) -> [f32; 2] {
        match self {
            Device::Phone => [390.0, 700.0],
            Device::Tablet => [820.0, 760.0],
            Device::Desktop => [1280.0, 760.0],
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Device::Phone => "phone",
            Device::Tablet => "tablet",
            Device::Desktop => "desktop",
        }
    }

    pub fn parse(word: &str) -> Option<Device> {
        Device::ALL.into_iter().find(|device| device.name() == word)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct WebCard {
    pub id: u64,
    pub url: String,
    pub title: String,
    pub at: [f32; 4],
    pub parent: Option<u64>,
    pub follow_here: bool,
    pub pin: Option<Pin>,
    pub device: Option<Device>,
}

impl Default for WebCard {
    fn default() -> Self {
        WebCard {
            id: 0,
            url: "about:blank".into(),
            title: String::new(),
            at: [0.0, 0.0, WIDTH, HEIGHT],
            parent: None,
            follow_here: false,
            pin: None,
            device: None,
        }
    }
}

impl WebCard {
    pub fn rect(&self) -> Rect {
        let [x, y, w, h] = self.at;
        Rect::new(x, y, w, h)
    }

    pub fn set_rect(&mut self, r: Rect) {
        self.at = [r.x, r.y, r.w.max(SMALLEST[0]), r.h.max(SMALLEST[1])];
    }

    pub fn label(&self) -> String {
        match self.title.trim().is_empty() {
            true => plain(&self.url, TITLE_CHARS),
            false => plain(&self.title, TITLE_CHARS),
        }
    }
}

#[derive(Default, Debug)]
pub struct WebCards {
    pub cards: Vec<WebCard>,
    pub wanted: Option<u64>,
    next: u64,
}

impl WebCards {
    pub fn from_saved(saved: Vec<WebCard>) -> Self {
        let mut cards: Vec<WebCard> = saved.into_iter().filter(|card| allowed(&card.url)).collect();
        let mut seen = HashSet::new();
        cards.retain(|card| seen.insert(card.id));
        let ids: HashSet<u64> = cards.iter().map(|card| card.id).collect();
        for card in &mut cards {
            card.parent = card.parent.filter(|p| ids.contains(p) && *p != card.id);
            card.title = plain(&card.title, TITLE_CHARS);
            if matches!(&card.pin, Some(Pin::File(path)) if path.len() > PATH_CHARS) {
                card.pin = None;
            }
            let r = card.rect();
            card.set_rect(r);
        }
        let next = cards.iter().map(|card| card.id + 1).max().unwrap_or(1);
        let mut out = WebCards { cards, wanted: None, next };
        out.break_loops();
        out
    }

    fn break_loops(&mut self) {
        for i in 0..self.cards.len() {
            let mut seen = HashSet::from([self.cards[i].id]);
            let mut at = self.cards[i].parent;
            while let Some(p) = at {
                if !seen.insert(p) {
                    self.cards[i].parent = None;
                    break;
                }
                at = self.get(p).and_then(|card| card.parent);
            }
        }
    }

    pub fn saved(&self) -> Vec<WebCard> {
        self.cards.clone()
    }

    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }

    pub fn get(&self, id: u64) -> Option<&WebCard> {
        self.cards.iter().find(|card| card.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut WebCard> {
        self.cards.iter_mut().find(|card| card.id == id)
    }

    pub fn open(&mut self, url: &str, center: [f32; 2], follow_here: bool) -> Option<u64> {
        if !allowed(url) {
            return None;
        }
        let id = self.take_id();
        let at = [center[0] - WIDTH * 0.5, center[1] - HEIGHT * 0.5, WIDTH, HEIGHT];
        self.cards.push(WebCard { id, url: url.into(), at, follow_here, ..Default::default() });
        Some(id)
    }

    pub fn open_child(&mut self, parent: u64, url: &str) -> Option<u64> {
        if !allowed(url) {
            return None;
        }
        let from = self.get(parent)?.clone();
        let place = child_place(&from.rect(), &self.child_rects(parent));
        let id = self.take_id();
        let at = [place.x, place.y, place.w, place.h];
        let card = WebCard {
            id,
            url: url.into(),
            at,
            parent: Some(parent),
            follow_here: from.follow_here,
            ..Default::default()
        };
        self.cards.push(card);
        Some(id)
    }

    pub fn find_pinned(&self, pin: &Pin, url: &str) -> Option<u64> {
        self.cards.iter().find(|card| card.pin.as_ref() == Some(pin) && card.url == url).map(|card| card.id)
    }

    pub fn open_pinned(&mut self, url: &str, at: Rect, pin: Pin, device: Option<Device>) -> Option<u64> {
        if !allowed(url) {
            return None;
        }
        let id = self.take_id();
        let at = [at.x, at.y, at.w, at.h];
        self.cards.push(WebCard { id, url: url.into(), at, pin: Some(pin), device, ..Default::default() });
        Some(id)
    }

    pub fn pinned_rects(&self, pin: &Pin) -> Vec<Rect> {
        self.cards.iter().filter(|card| card.pin.as_ref() == Some(pin)).map(WebCard::rect).collect()
    }

    pub fn pins(&self) -> Vec<(u64, Pin)> {
        self.cards.iter().filter_map(|card| Some((card.id, card.pin.clone()?))).collect()
    }

    pub fn has_preview(&self) -> bool {
        self.cards.iter().any(|card| card.device.is_some())
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next.max(1);
        self.next = id + 1;
        id
    }

    pub fn children(&self, id: u64) -> Vec<u64> {
        let mut kids: Vec<&WebCard> = self.cards.iter().filter(|card| card.parent == Some(id)).collect();
        kids.sort_by(|a, b| a.at[1].total_cmp(&b.at[1]).then(a.id.cmp(&b.id)));
        kids.into_iter().map(|card| card.id).collect()
    }

    fn child_rects(&self, id: u64) -> Vec<Rect> {
        self.children(id).into_iter().filter_map(|kid| self.get(kid)).map(WebCard::rect).collect()
    }

    pub fn descendants(&self, id: u64) -> Vec<u64> {
        let mut out = Vec::new();
        let mut todo = self.children(id);
        while let Some(next) = todo.pop() {
            if out.contains(&next) || next == id {
                continue;
            }
            out.push(next);
            todo.extend(self.children(next));
        }
        out
    }

    pub fn close(&mut self, id: u64) -> Vec<u64> {
        let parent = self.get(id).and_then(|card| card.parent);
        for card in self.cards.iter_mut().filter(|card| card.parent == Some(id)) {
            card.parent = parent;
        }
        self.remove(&[id])
    }

    pub fn close_branch(&mut self, id: u64) -> Vec<u64> {
        let mut gone = self.descendants(id);
        gone.push(id);
        self.remove(&gone)
    }

    pub fn close_children(&mut self, id: u64) -> Vec<u64> {
        let gone = self.descendants(id);
        self.remove(&gone)
    }

    fn remove(&mut self, ids: &[u64]) -> Vec<u64> {
        let before: Vec<u64> = self.cards.iter().map(|card| card.id).collect();
        self.cards.retain(|card| !ids.contains(&card.id));
        if self.wanted.is_some_and(|w| ids.contains(&w)) {
            self.wanted = None;
        }
        before.into_iter().filter(|id| ids.contains(id)).collect()
    }

    pub fn root_of(&self, id: u64) -> u64 {
        let mut at = id;
        let mut seen = HashSet::new();
        while let Some(parent) = self.get(at).and_then(|card| card.parent) {
            if !seen.insert(parent) {
                break;
            }
            at = parent;
        }
        at
    }

    pub fn trail_bounds(&self, id: u64) -> Option<Rect> {
        let root = self.root_of(id);
        let first = self.get(root)?.rect();
        let rest = self.descendants(root).into_iter().filter_map(|kid| self.get(kid)).map(WebCard::rect);
        Some(rest.fold(first, |all, r| all.union(&r)))
    }

    pub fn tidy(&mut self, id: u64) {
        let Some(parent) = self.get(id).map(WebCard::rect) else { return };
        let kids = self.children(id);
        let sizes: Vec<[f32; 2]> =
            kids.iter().filter_map(|kid| self.get(*kid)).map(|card| [card.at[2], card.at[3]]).collect();
        for (kid, place) in kids.iter().zip(tidy_places(&parent, &sizes)) {
            if let Some(card) = self.get_mut(*kid) {
                card.at = [place.x, place.y, place.w, place.h];
            }
        }
        for kid in kids {
            self.tidy(kid);
        }
    }

    pub fn trails(&self) -> Vec<(u64, u64)> {
        self.cards.iter().filter_map(|card| Some((card.parent?, card.id))).collect()
    }

    pub fn hit(&self, world: [f32; 2]) -> Option<u64> {
        self.cards.iter().rev().find(|card| card.rect().contains(world)).map(|card| card.id)
    }
}

pub fn child_place(parent: &Rect, children: &[Rect]) -> Rect {
    let x = parent.right() + GAP;
    let y = children.iter().map(|r| r.bottom() + ROW_GAP).fold(parent.y, f32::max);
    Rect::new(x, y, parent.w, parent.h)
}

pub fn pinned_place(anchor: &Rect, size: [f32; 2], beside: &[Rect]) -> Rect {
    let x = anchor.right() + GAP;
    let y = beside.iter().map(|r| r.bottom() + ROW_GAP).fold(anchor.y, f32::max);
    Rect::new(x, y, size[0], size[1])
}

pub fn tidy_places(parent: &Rect, sizes: &[[f32; 2]]) -> Vec<Rect> {
    let x = parent.right() + GAP;
    let mut y = parent.y;
    sizes
        .iter()
        .map(|[w, h]| {
            let r = Rect::new(x, y, *w, *h);
            y += h + ROW_GAP;
            r
        })
        .collect()
}

pub fn allowed(url: &str) -> bool {
    if url == "about:blank" {
        return true;
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &url[8..]
    } else if lower.starts_with("http://") {
        &url[7..]
    } else {
        return false;
    };
    rest.split(['/', '?', '#']).next().is_some_and(|host| !host.is_empty() && !host.contains('\\'))
}

pub fn address(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    if allowed(typed) {
        return Some(typed.to_string());
    }
    if typed.contains("://") || typed.contains(char::is_whitespace) {
        return None;
    }
    let host = typed.split(['/', '?', '#']).next().unwrap_or(typed);
    let local = host == "localhost"
        || host.starts_with("localhost:")
        || host.starts_with("127.0.0.1")
        || host.starts_with("[::1]");
    let url = match local {
        true => format!("http://{typed}"),
        false if host.contains('.') => format!("https://{typed}"),
        false => return None,
    };
    allowed(&url).then_some(url)
}

pub fn plain(text: &str, most: usize) -> String {
    let unsafe_mark = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
    };
    let words: Vec<&str> =
        text.split(|c: char| c.is_whitespace() || unsafe_mark(c)).filter(|w| !w.is_empty()).collect();
    let joined = words.join(" ");
    match joined.chars().count() > most {
        true => joined.chars().take(most.saturating_sub(1)).chain(['…']).collect(),
        false => joined,
    }
}

pub fn page_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(TEXT_CAP));
    for c in text.chars() {
        let c = match c {
            '\r' => continue,
            '\n' | '\t' => c,
            c if c.is_control() => ' ',
            c => c,
        };
        if out.len() + c.len_utf8() > TEXT_CAP {
            break;
        }
        out.push(c);
    }
    out
}

pub fn for_assistant(url: &str, text: &str) -> String {
    format!("Page: {}\n\n{}\n", plain(url, URL_CHARS), page_text(text).trim())
}

pub fn reloads_for(path: &Path) -> bool {
    !path.components().any(|part| part.as_os_str().to_str().is_some_and(|part| QUIET_DIRS.contains(&part)))
}

pub fn assistant_of(command: &str) -> Option<&'static str> {
    let first = command.split_whitespace().next()?;
    let name = first.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").or_else(|| name.strip_suffix(".cmd")).unwrap_or(&name);
    match name {
        "claude" => Some("Claude"),
        "codex" => Some("Codex"),
        _ => None,
    }
}

pub fn local_url(host: &str, port: u16) -> String {
    format!("http://{host}:{port}/")
}

pub fn snapshot_key(url: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in url.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

pub fn snapshot_dir() -> PathBuf {
    crate::session::data_dir().join("web-snapshots")
}

pub fn snapshot_path(dir: &Path, url: &str) -> PathBuf {
    dir.join(format!("{}.png", snapshot_key(url)))
}

pub fn handle(page: u32, id: u64) -> String {
    format!("{HANDLE}:{page}:{id}")
}

pub fn of_handle(handle: &str) -> Option<(u32, u64)> {
    let mut parts = handle.strip_prefix(HANDLE)?.strip_prefix(':')?.split(':');
    let page = parts.next()?.parse().ok()?;
    let id = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((page, id))
}

pub fn choose_live<K: Copy + PartialEq>(
    seen: &[(K, Rect)],
    canvas: Rect,
    focus: [f32; 2],
    scale: f32,
    cap: usize,
    wanted: Option<K>,
) -> Vec<K> {
    let big_enough = |r: &Rect| {
        let seen_w = r.right().min(canvas.right()) - r.x.max(canvas.x);
        let seen_h = r.bottom().min(canvas.bottom()) - r.y.max(canvas.y);
        r.w >= LIVE_CARD[0] * scale
            && r.h >= LIVE_CARD[1] * scale
            && seen_w >= LIVE_SEEN[0] * scale
            && seen_h >= LIVE_SEEN[1] * scale
    };
    let away = |r: &Rect| {
        let dx = (r.x - focus[0]).max(focus[0] - r.right()).max(0.0);
        let dy = (r.y - focus[1]).max(focus[1] - r.bottom()).max(0.0);
        dx * dx + dy * dy
    };
    let mut fit: Vec<(K, Rect)> = seen.iter().copied().filter(|(_, r)| big_enough(r)).collect();
    fit.sort_by(|(a, ra), (b, rb)| {
        let first = |k: &K| wanted.is_some_and(|w| w == *k);
        first(b).cmp(&first(a)).then(away(ra).total_cmp(&away(rb))).then((rb.w * rb.h).total_cmp(&(ra.w * ra.h)))
    });
    fit.into_iter().take(cap.clamp(1, 2)).map(|(k, _)| k).collect()
}

pub fn blank(image: &egui::ColorImage) -> bool {
    let Some(first) = image.pixels.first() else { return true };
    image.pixels.iter().all(|p| p == first)
}

type Loaded = (String, Option<egui::ColorImage>);

pub struct Snapshots {
    dir: PathBuf,
    kept: HashMap<String, (egui::TextureHandle, u64)>,
    asked: HashSet<String>,
    tx: Sender<Loaded>,
    rx: Receiver<Loaded>,
    frame: u64,
}

impl Snapshots {
    pub fn new(dir: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        Snapshots { dir, kept: HashMap::new(), asked: HashSet::new(), tx, rx, frame: 0 }
    }

    pub fn get(&mut self, url: &str) -> Option<(egui::TextureId, [usize; 2])> {
        let key = snapshot_key(url);
        if let Some((texture, used)) = self.kept.get_mut(&key) {
            *used = self.frame;
            return Some((texture.id(), texture.size()));
        }
        if self.asked.insert(key.clone()) {
            let (tx, path) = (self.tx.clone(), self.dir.join(format!("{key}.png")));
            std::thread::spawn(move || {
                let image = image::open(&path).ok().map(|picture| {
                    let picture = picture.to_rgba8();
                    let size = [picture.width() as usize, picture.height() as usize];
                    egui::ColorImage::from_rgba_unmultiplied(size, picture.as_raw())
                });
                let _ = tx.send((key, image));
                crate::ext::wake_ui();
            });
        }
        None
    }

    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        self.frame += 1;
        let mut changed = false;
        while let Ok((key, image)) = self.rx.try_recv() {
            if let Some(image) = image.filter(|image| !blank(image)) {
                if !self.kept.contains_key(&key) {
                    let texture = ctx.load_texture(format!("web snapshot {key}"), image, egui::TextureOptions::LINEAR);
                    self.kept.insert(key, (texture, self.frame));
                    changed = true;
                }
            }
        }
        self.trim();
        changed
    }

    fn trim(&mut self) {
        while self.kept.len() > KEPT_PICTURES {
            let oldest =
                self.kept.iter().filter(|(_, (_, used))| *used + 1 < self.frame).min_by_key(|(_, (_, used))| *used);
            let Some(key) = oldest.map(|(key, _)| key.clone()) else { break };
            self.kept.remove(&key);
            self.asked.remove(&key);
        }
    }

    pub fn store(&mut self, ctx: &egui::Context, url: &str, image: egui::ColorImage) {
        if blank(&image) {
            return;
        }
        let key = snapshot_key(url);
        let [w, h] = image.size;
        let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_srgba_unmultiplied()).collect();
        let texture = ctx.load_texture(format!("web snapshot {key}"), image, egui::TextureOptions::LINEAR);
        self.kept.insert(key.clone(), (texture, self.frame));
        self.asked.insert(key.clone());
        let dir = self.dir.clone();
        std::thread::spawn(move || {
            let Some(picture) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) else { return };
            let _ = std::fs::create_dir_all(&dir);
            let (file, part) = (dir.join(format!("{key}.png")), dir.join(format!("{key}.png.part")));
            let written = picture
                .save_with_format(&part, image::ImageFormat::Png)
                .and_then(|_| Ok(std::fs::rename(&part, &file)?));
            if let Err(why) = written {
                log::warn!("a web page snapshot was not saved: {why}");
                let _ = std::fs::remove_file(&part);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_https_and_about_blank_load() {
        assert!(allowed("https://docs.rs/egui"));
        assert!(allowed("http://127.0.0.1:8000/index.html"));
        assert!(allowed("HTTPS://Example.com"));
        assert!(allowed("about:blank"));
        for refused in [
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "data:text/html,hi",
            "ccres://localhost/view/x",
            "about:config",
            "https://",
            "http:///path",
            "https://bad host.com",
            "https://a.com/\nnext",
            "vscode://open",
            "ftp://example.com",
        ] {
            assert!(!allowed(refused), "{refused} should not load");
        }
    }

    #[test]
    fn a_typed_address_becomes_a_url() {
        assert_eq!(address("docs.rs/wry").as_deref(), Some("https://docs.rs/wry"));
        assert_eq!(address("localhost:3000").as_deref(), Some("http://localhost:3000"));
        assert_eq!(address(" https://x.org ").as_deref(), Some("https://x.org"));
        assert_eq!(address("file:///etc/passwd"), None);
        assert_eq!(address("two words"), None);
        assert_eq!(address("nodot"), None);
    }

    #[test]
    fn the_snapshot_key_is_a_stable_hash_of_the_url() {
        assert_eq!(snapshot_key(""), "cbf29ce484222325");
        assert_eq!(snapshot_key("a"), "af63dc4c8601ec8c");
        assert_eq!(snapshot_key("https://docs.rs"), snapshot_key("https://docs.rs"));
        assert_ne!(snapshot_key("https://docs.rs"), snapshot_key("https://docs.rs/"));
        assert_eq!(snapshot_key("https://docs.rs").len(), 16);
        let path = snapshot_path(Path::new("cache"), "a");
        assert_eq!(path, Path::new("cache").join("af63dc4c8601ec8c.png"));
    }

    #[test]
    fn untrusted_text_is_plain_and_short() {
        assert_eq!(plain("  a\n\tb\u{202e}c  ", 50), "a b c");
        assert_eq!(plain("abcdef", 4), "abc…");
        assert_eq!(plain("\u{0}\u{7}", 10), "");
    }

    #[test]
    fn a_handle_names_the_page_and_the_card() {
        assert_eq!(handle(3, 42), "web-page:3:42");
        assert_eq!(of_handle("web-page:3:42"), Some((3, 42)));
        assert_eq!(of_handle("web-page:3"), None);
        assert_eq!(of_handle("canvas-player"), None);
    }

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::new(x, y, w, h)
    }

    #[test]
    fn the_live_page_is_the_big_one_nearest_the_focus() {
        let canvas = r(0.0, 0.0, 2000.0, 1200.0);
        let focus = canvas.center();
        let seen = [
            (1, r(100.0, 100.0, 600.0, 400.0)),
            (2, r(800.0, 400.0, 600.0, 400.0)),
            (3, r(1500.0, 900.0, 600.0, 400.0)),
        ];
        assert_eq!(choose_live(&seen, canvas, focus, 1.0, 1, None), vec![2]);
        assert_eq!(choose_live(&seen, canvas, focus, 1.0, 2, None), vec![2, 1]);
        assert_eq!(choose_live(&seen, canvas, focus, 1.0, 5, None), vec![2, 1], "never more than two");
        assert_eq!(choose_live(&seen, canvas, focus, 1.0, 0, None), vec![2], "never fewer than one");
        assert_eq!(choose_live(&seen, canvas, focus, 1.0, 1, Some(3)), vec![3], "the card clicked comes first");
    }

    #[test]
    fn a_small_or_hidden_card_stays_a_picture() {
        let canvas = r(0.0, 0.0, 2000.0, 1200.0);
        let focus = canvas.center();
        let small = [(1, r(900.0, 500.0, 300.0, 180.0))];
        assert!(choose_live(&small, canvas, focus, 1.0, 1, None).is_empty());
        assert_eq!(choose_live(&small, canvas, focus, 0.5, 1, None), vec![1], "the size counts in points");
        let barely = [(1, r(1900.0, 500.0, 600.0, 400.0))];
        assert!(choose_live(&barely, canvas, focus, 1.0, 1, None).is_empty(), "too little of it on screen");
        let off = [(1, r(3000.0, 500.0, 600.0, 400.0))];
        assert!(choose_live(&off, canvas, focus, 1.0, 1, Some(1)).is_empty());
    }

    #[test]
    fn a_child_opens_right_of_its_parent_below_its_siblings() {
        let parent = r(0.0, 0.0, 1000.0, 700.0);
        assert_eq!(child_place(&parent, &[]), r(1000.0 + GAP, 0.0, 1000.0, 700.0));
        let first = r(1000.0 + GAP, 0.0, 1000.0, 700.0);
        assert_eq!(child_place(&parent, &[first]), r(1000.0 + GAP, 700.0 + ROW_GAP, 1000.0, 700.0));
    }

    #[test]
    fn tidy_puts_children_in_a_column_right_of_the_parent() {
        let mut cards = WebCards::default();
        let root = cards.open("https://a.org", [0.0, 0.0], false).unwrap();
        let one = cards.open_child(root, "https://a.org/1").unwrap();
        let two = cards.open_child(root, "https://a.org/2").unwrap();
        let deep = cards.open_child(two, "https://a.org/2/x").unwrap();
        cards.get_mut(one).unwrap().at = [5000.0, 900.0, 400.0, 300.0];
        cards.get_mut(two).unwrap().at = [-800.0, -50.0, 500.0, 350.0];
        cards.get_mut(deep).unwrap().at = [0.0, 3000.0, 600.0, 400.0];
        cards.tidy(root);
        let p = cards.get(root).unwrap().rect();
        let x = p.right() + GAP;
        assert_eq!(cards.get(two).unwrap().at, [x, p.y, 500.0, 350.0], "the higher one first");
        assert_eq!(cards.get(one).unwrap().at, [x, p.y + 350.0 + ROW_GAP, 400.0, 300.0]);
        assert_eq!(cards.get(deep).unwrap().at, [x + 500.0 + GAP, p.y, 600.0, 400.0], "grandchildren too");
    }

    #[test]
    fn closing_a_branch_or_the_children_of_a_card() {
        let mut cards = WebCards::default();
        let root = cards.open("https://a.org", [0.0, 0.0], true).unwrap();
        let one = cards.open_child(root, "https://a.org/1").unwrap();
        let deep = cards.open_child(one, "https://a.org/1/x").unwrap();
        let other = cards.open("https://b.org", [5000.0, 0.0], false).unwrap();
        assert!(cards.get(one).unwrap().follow_here, "a child follows its parent's way");
        assert_eq!(cards.trails(), vec![(root, one), (one, deep)]);
        let bounds = cards.trail_bounds(deep).unwrap();
        assert!(bounds.contains_rect(&cards.get(root).unwrap().rect()));
        assert!(bounds.contains_rect(&cards.get(deep).unwrap().rect()));
        let mut kept = WebCards::from_saved(cards.saved());
        assert_eq!(kept.close_children(root).len(), 2);
        assert_eq!(kept.cards.len(), 2);
        assert_eq!(cards.close_branch(one), vec![one, deep]);
        assert_eq!(cards.cards.iter().map(|c| c.id).collect::<Vec<_>>(), vec![root, other]);
        let again = cards.open("https://c.org", [0.0, 0.0], false).unwrap();
        assert!(again > deep, "ids are not given twice");
    }

    #[test]
    fn closing_one_card_hands_its_children_to_its_parent() {
        let mut cards = WebCards::default();
        let root = cards.open("https://a.org", [0.0, 0.0], false).unwrap();
        let one = cards.open_child(root, "https://a.org/1").unwrap();
        let deep = cards.open_child(one, "https://a.org/1/x").unwrap();
        assert_eq!(cards.close(one), vec![one]);
        assert_eq!(cards.get(deep).unwrap().parent, Some(root));
    }

    #[test]
    fn saved_cards_come_back_safe() {
        let saved = vec![
            WebCard { id: 1, url: "https://a.org".into(), parent: Some(2), ..Default::default() },
            WebCard { id: 2, url: "https://b.org".into(), parent: Some(1), ..Default::default() },
            WebCard { id: 3, url: "file:///c:/x".into(), ..Default::default() },
            WebCard {
                id: 4,
                url: "https://d.org".into(),
                parent: Some(9),
                at: [0.0, 0.0, 1.0, 1.0],
                ..Default::default()
            },
        ];
        let cards = WebCards::from_saved(saved);
        assert_eq!(cards.cards.len(), 3, "a card of another scheme is dropped");
        assert!(cards.get(4).unwrap().parent.is_none());
        assert!(cards.cards.iter().any(|c| c.parent.is_none() && c.id <= 2), "a loop is broken");
        assert_eq!(cards.get(4).unwrap().at[2], SMALLEST[0]);
        let json = serde_json::to_string(&cards.saved()).unwrap();
        let back: Vec<WebCard> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cards.saved());
    }

    #[test]
    fn a_picture_of_one_colour_is_no_snapshot() {
        let flat = egui::ColorImage::new([4, 4], vec![egui::Color32::WHITE; 16]);
        assert!(blank(&flat));
        let mut pixels = vec![egui::Color32::WHITE; 16];
        pixels[5] = egui::Color32::BLACK;
        assert!(!blank(&egui::ColorImage::new([4, 4], pixels)));
    }

    #[test]
    fn a_docs_card_is_pinned_to_its_file_and_comes_back_with_it() {
        let mut cards = WebCards::default();
        let pin = Pin::File("src/main.rs".into());
        let file = Rect::new(0.0, 100.0, 400.0, 300.0);
        let first = pinned_place(&file, [WIDTH, HEIGHT], &cards.pinned_rects(&pin));
        assert_eq!((first.x, first.y), (file.right() + GAP, 100.0));
        let one = cards.open_pinned("https://docs.rs/tokio", first, pin.clone(), None).unwrap();
        let second = pinned_place(&file, [WIDTH, HEIGHT], &cards.pinned_rects(&pin));
        assert_eq!(second.y, first.bottom() + ROW_GAP);
        assert_eq!(cards.find_pinned(&pin, "https://docs.rs/tokio"), Some(one));
        assert_eq!(cards.find_pinned(&pin, "https://docs.rs/serde"), None);
        assert!(cards.open_pinned("file:///etc/passwd", first, pin.clone(), None).is_none());
        let json = serde_json::to_string(&cards.saved()).unwrap();
        let back = WebCards::from_saved(serde_json::from_str(&json).unwrap());
        assert_eq!(back.get(one).unwrap().pin, Some(pin));
        let old: Vec<WebCard> = serde_json::from_str(r#"[{"id":3,"url":"https://a.org"}]"#).unwrap();
        assert_eq!(old[0].pin, None);
        assert_eq!(old[0].device, None);
    }

    #[test]
    fn a_preview_card_starts_as_a_phone_and_is_found_by_its_terminal() {
        let mut cards = WebCards::default();
        let at = Rect::new(0.0, 0.0, Device::default().size()[0], Device::default().size()[1]);
        let id = cards.open_pinned("http://localhost:3000/", at, Pin::Console(7), Some(Device::Phone)).unwrap();
        assert_eq!(cards.find_pinned(&Pin::Console(7), "http://localhost:3000/"), Some(id));
        assert_eq!(cards.find_pinned(&Pin::Console(8), "http://localhost:3000/"), None);
        assert!(cards.has_preview());
        assert!(Device::Phone.size()[0] < Device::Tablet.size()[0]);
        assert!(Device::Tablet.size()[0] < Device::Desktop.size()[0]);
        assert_eq!(Device::parse("tablet"), Some(Device::Tablet));
        assert_eq!(Device::parse("watch"), None);
        assert_eq!(assistant_of("claude --resume"), Some("Claude"));
        assert_eq!(assistant_of("C:\\bin\\codex.exe -m x"), Some("Codex"));
        assert_eq!(assistant_of("cargo run"), None);
        assert_eq!(local_url("127.0.0.1", 5173), "http://127.0.0.1:5173/");
        assert!(allowed(&local_url("localhost", 3000)));
    }

    #[test]
    fn page_text_for_an_assistant_is_capped_and_plain() {
        let big = "ab\r\ncd\u{7}".repeat(TEXT_CAP);
        let text = page_text(&big);
        assert!(text.len() <= TEXT_CAP);
        assert!(!text.contains('\r') && !text.contains('\u{7}'));
        assert!(text.starts_with("ab\ncd "));
        let wide = "é".repeat(TEXT_CAP);
        let text = page_text(&wide);
        assert!(text.len() <= TEXT_CAP && text.len() > TEXT_CAP - 2, "the cut falls on a character");
        let sent = for_assistant("https://docs.rs/x", "hello");
        assert_eq!(sent, "Page: https://docs.rs/x\n\nhello\n");
    }

    #[test]
    fn a_change_inside_a_build_or_dependency_folder_does_not_reload_a_preview() {
        assert!(reloads_for(Path::new("C:/work/app/src/main.rs")));
        assert!(reloads_for(Path::new("C:/work/app/index.html")));
        assert!(!reloads_for(Path::new("C:/work/app/target/debug/app.exe")));
        assert!(!reloads_for(Path::new("C:/work/app/node_modules/x/index.js")));
        assert!(!reloads_for(Path::new("C:/work/app/.git/index")));
    }
}
