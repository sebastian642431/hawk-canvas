use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use canvas_core::layout::{NodeKind, FILE_LABEL_H};
use canvas_core::{Rect, Site, SymRef, LINE_H};
use canvas_render::{CodeStrip, FrameStats, Label, Lod, Overlay, Pane, Renderer, ScenePass, StripRow};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, ResizeDirection, Window, WindowId};

use crate::bench::Bench;
use crate::camera::Camera;
use crate::ext::{self, Extensions};
use crate::keys::{Chord, Command, Keymap, Scope};
use crate::overlay::{self, CanvasOverlay, SYMBOL_HOVER_MIN_PX};
use crate::page::{Page, PageState, Ready};
use crate::script::{Script, Step};
use crate::session::{self, PageSession, Session};
use crate::ui::{self, Action, FileOp, FrameInfo, Panel, QuickOpen, Side, UiState};

mod tree_files;

mod assistants;
mod churn_watch;
mod consoles;
mod disk_looks;
mod find_bar;
mod folder_links;
mod github_sync;
mod hot_exit;
mod plan_cards;
mod sharing;
mod tabs;
mod term_steps;
mod trust;
mod version_hints;
mod web;

struct Gfx {
    renderer: Renderer,
    egui_renderer: egui_wgpu::Renderer,
    egui_state: egui_winit::State,
    egui: egui::Context,
    queue: wgpu::Queue,
    device: wgpu::Device,
    config: wgpu::SurfaceConfiguration,
    surface: wgpu::Surface<'static>,
    resized: bool,
    instance: wgpu::Instance,
    window: Arc<Window>,
}

impl Gfx {
    fn gpu(&self) -> crate::page::Gpu<'_> {
        crate::page::Gpu { renderer: &self.renderer, device: &self.device, queue: &self.queue }
    }
}

fn recent_of(saved: &Session) -> Vec<PathBuf> {
    let mut recent = saved.recent.clone();
    if recent.is_empty() {
        recent = saved.workspace.iter().map(|known| known.path.clone()).take(session::RECENT_FOLDERS).collect();
    }
    recent
}

fn key_name(key: &Key) -> Option<String> {
    let name = match key {
        Key::Character(c) if !c.is_empty() => return Some(c.to_lowercase()),
        Key::Named(named) => match named {
            NamedKey::F1 => "f1",
            NamedKey::F2 => "f2",
            NamedKey::F3 => "f3",
            NamedKey::F4 => "f4",
            NamedKey::F5 => "f5",
            NamedKey::F6 => "f6",
            NamedKey::F7 => "f7",
            NamedKey::F8 => "f8",
            NamedKey::F9 => "f9",
            NamedKey::F10 => "f10",
            NamedKey::F11 => "f11",
            NamedKey::F12 => "f12",
            NamedKey::Tab => "tab",
            NamedKey::Enter => "enter",
            NamedKey::Escape => "escape",
            NamedKey::Space => "space",
            NamedKey::Backspace => "backspace",
            NamedKey::Delete => "delete",
            NamedKey::Insert => "insert",
            NamedKey::Home => "home",
            NamedKey::End => "end",
            NamedKey::PageUp => "pageup",
            NamedKey::PageDown => "pagedown",
            NamedKey::ArrowLeft => "left",
            NamedKey::ArrowRight => "right",
            NamedKey::ArrowUp => "up",
            NamedKey::ArrowDown => "down",
            _ => return None,
        },
        _ => return None,
    };
    Some(name.to_string())
}

const CHECKERS: [(&[&str], &str, &str, &str); 2] = [
    (&["rs"], "Rust", "rust-lang.rust-analyzer", "rust-analyzer"),
    (
        &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        "TypeScript and JavaScript",
        "vscode.typescript-language-features",
        "VS Code's TypeScript extension",
    ),
];
static FIRST_FRAME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const INSTALL_IT: &str = "Install it";
const NEVER: &str = "Do not ask again";

#[derive(Default)]
struct Still {
    size: [f32; 2],
    resized: Option<Instant>,
    asked: Option<Instant>,
    picture: Option<egui::TextureHandle>,
    settling: Option<Instant>,
    lifted: Option<Instant>,
}

struct Place {
    page: u32,
    anchor: String,
    offset: [f32; 2],
    zoom: f32,
    selected: Option<String>,
}

const PLACES_KEPT: usize = 200;
/// Up to this many files changed on disk at once are taken in one by one; more, and the folder is
/// read again whole.
const ONE_BY_ONE: usize = 24;

enum Offered {
    Paths(Vec<crate::paths::Candidate>),
    Code { serial: u64, line: usize, items: Vec<(usize, ext::Suggestion)> },
}

impl Offered {
    fn len(&self) -> usize {
        match self {
            Offered::Paths(items) => items.len(),
            Offered::Code { items, .. } => items.len(),
        }
    }
}

struct Completion {
    start: usize,
    items: Offered,
    selected: usize,
}

fn outside_theme(ext: &Extensions, key: &str) -> Option<canvas_render::theme::Theme> {
    if key.starts_with(crate::themes::MINE) {
        return crate::themes::read_mine(key);
    }
    let chosen = ext.color_themes().find(|theme| theme.key == key)?;
    let made = crate::themes::from_vscode(&chosen.file, chosen.light);
    if made.is_none() {
        log::warn!("the theme {} could not be read from {}", chosen.label, chosen.file.display());
    }
    made
}

/// A place in a file to go to, and the last of the lines to mark from there.
#[derive(Clone, Copy, Debug)]
struct Spot {
    line: u32,
    col: u32,
    len: u32,
    mark: Option<u32>,
}

impl Spot {
    fn at(line: u32, col: u32, len: u32) -> Spot {
        Spot { line, col, len, mark: None }
    }
}

type Awaited = (PathBuf, Option<Spot>);

const WHEEL_NOTCH: f32 = 110.0;
const MIN_WINDOW: [f64; 2] = [720.0, 420.0];
const LONG_LINE_STILL: Duration = Duration::from_millis(150);

fn can_show(size: winit::dpi::PhysicalSize<u32>) -> bool {
    size.width >= 320 && size.height >= 200
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn typed_in_order(typed: &str, label: &str) -> bool {
    let mut rest = label.chars().flat_map(char::to_lowercase);
    typed.chars().flat_map(char::to_lowercase).all(|c| rest.any(|l| l == c))
}

struct Drag {
    last: [f32; 2],
    start: [f32; 2],
    moved: bool,
    button: MouseButton,
    select: Option<String>,
    anchored: bool,
}

pub struct App {
    gfx: Option<Gfx>,
    grammars: crate::grammars::Grammars,
    analyser: crate::analyser::Analyser,
    pages: Vec<Page>,
    active: usize,
    next_id: u32,
    initial: Vec<(PathBuf, Option<PageSession>)>,
    initial_active: usize,
    window_size: Option<[f32; 2]>,
    window_pos: Option<[i32; 2]>,
    start_maximized: bool,
    cursor: [f32; 2],
    drag: Option<Drag>,
    mods: ModifiersState,
    last_click: Option<(Instant, [f32; 2])>,
    ui: UiState,
    canvas: Rect,
    canvas_full: Rect,
    was_shared: bool,
    chip_hits: Vec<(Rect, SymRef)>,
    toggle_hits: Vec<(Rect, String)>,
    title_hits: Vec<(Rect, String)>,
    preview_hits: Vec<(Rect, String)>,
    lens_hits: Vec<(Rect, ext::views::Lens)>,
    version_hits: Vec<(Rect, String, u32)>,
    preview: Option<String>,
    /// What the webview of an extension's page was last made from (`details::View::stamp`).
    extension_page: String,
    curves_for: Option<u32>,
    last_frame: Instant,
    frame_ms: f32,
    stats: FrameStats,
    bench: Option<Bench>,
    next_repaint: Option<Instant>,
    occluded: bool,
    frames_drawn: u32,
    slowest_frame: f32,
    last_tick: Instant,
    progress_seen: u64,
    churn: crate::churn::Churn,
    /// Files whose changes are skipped for the session (`ext::path_key` of the whole path).
    unfollowed: HashMap<String, (PathBuf, String)>,
    script: Option<Script>,
    exit_requested: bool,
    hot: hot_exit::HotExit,
    recent: Vec<PathBuf>,
    resize_edge: Option<ResizeDirection>,
    session_dirty: bool,
    last_save: Instant,
    ext: Extensions,
    symbols_stale: Option<Instant>,
    unsent_edit: HashMap<PathBuf, Instant>,
    typed: Option<Instant>,
    heads: HashMap<PathBuf, Option<String>>,
    heads_read: Option<Instant>,
    own_build: Option<(PathBuf, Option<std::time::SystemTime>, u64)>,
    build_checked: Instant,
    hover_probe: Option<((u32, u32, u32), Instant, bool)>,
    watcher: crate::watch::Watcher,
    auto_rescan: Option<Instant>,
    rescan_later: HashSet<u32>,
    disk_looks: disk_looks::Worker,
    pending_job: Option<crate::tree_ops::Job>,
    pasting_cut: bool,
    tree_undo: Option<tree_files::Undoable>,
    os_hover: bool,
    script_mods: egui::Modifiers,
    changed_under: HashSet<(u32, String)>,
    zoom_rest: Option<(Instant, [f32; 2])>,
    long_line: Option<(u32, usize, usize, Rect)>,
    in_long_line: bool,
    camera_seen: Option<(u32, [f32; 2], f32, Instant)>,
    long_line_waits: bool,
    merged_in: HashSet<(u32, String)>,
    webviews: crate::webview::WebViews,
    webview_roots: Vec<PathBuf>,
    copies: Vec<crate::files::Copying>,
    ui_events: VecDeque<Vec<egui::Event>>,
    updater: crate::update::Updater,
    restart_as: Option<PathBuf>,
    completion: Option<Completion>,
    versions: crate::versions::Checker,
    manifests: HashMap<PathBuf, Vec<crate::versions::Dependency>>,
    versions_due: Vec<u32>,
    theme_revision: u64,
    theme_dirty: bool,
    last_input: Instant,
    checkers_offered: HashSet<&'static str>,
    following: Option<(usize, String, u32, Instant)>,
    /// The changed file last gone to from Source Control and which of its changes, so a click
    /// on it again goes to the next one.
    change_turn: Option<(u32, String, usize)>,
    /// A row of Source Control clicked to show a side of its diff: the canvas goes to the first
    /// change once the card shows that side (or after a while, if it never does).
    change_when_diffed: Option<(u32, String, crate::page::DiffSide, Instant)>,
    text_checked: Instant,
    offload: crate::offload::Offload,
    show_when_read: Option<Awaited>,
    back: Vec<Place>,
    forward: Vec<Place>,
    moved_by_itself: bool,
    pictures: crate::pictures::Pictures,
    playing: Option<PathBuf>,
    player_shown: bool,
    inking: bool,
    follow_page: Option<u32>,
    github: github_sync::GitHub,
    peeking: bool,
    still: Still,
    web: web::WebState,
    commit_from: Option<Place>,
    sharing: sharing::Sharing,
    workspace: Vec<session::Known>,
    frame_all_when_read: bool,
    agents: crate::agents::Agents,
    plans: plan_cards::Plans,
    agent_followed: Option<(u64, Option<u32>)>,
    claude_checked: Option<Instant>,
    claude_offer_due: Option<Instant>,
    crash_file: Option<PathBuf>,
    defaults_due: bool,
    last_move_by_itself: bool,
    trust: crate::trust::Trust,
    trust_asked: HashSet<PathBuf>,
}

impl App {
    pub fn new(paths: Vec<PathBuf>, waker: ext::Waker) -> Self {
        let saved: Session = session::load();
        let mut initial: Vec<(PathBuf, Option<PageSession>)> =
            saved.pages.iter().filter(|s| s.path.is_dir()).map(|s| (s.path.clone(), Some(s.clone()))).collect();
        let mut initial_active = saved.active;
        for (n, p) in paths.into_iter().enumerate() {
            let p = canvas_core::scan::clean_path(p.canonicalize().unwrap_or(p));
            let at = match initial.iter().position(|(q, _)| *q == p) {
                Some(i) => i,
                None => {
                    initial.push((p, None));
                    initial.len() - 1
                }
            };
            if n == 0 {
                initial_active = at;
            }
        }
        crate::page::forget_old_scans();
        let mut chosen = crate::themes::load();
        let ext = Extensions::new(session::data_dir(), waker);
        chosen.outside = outside_theme(&ext, &chosen.theme);
        canvas_render::theme::set(chosen.resolve());
        let unattended = (std::env::var_os("CODE_CANVAS_SCRIPT").is_some()
            || std::env::var_os("CODE_CANVAS_BENCH").is_some())
            && std::env::var_os("CODE_CANVAS_OFFER_DEFAULTS").is_none();
        let mut ui = UiState::default();
        ui.theme = chosen;
        ui.prefs = crate::prefs::load();
        canvas_core::layout::set_line_numbers(ui.prefs.line_numbers);
        canvas_core::layout::set_wrap(ui.prefs.wrap);
        crate::page::never_read(ui.prefs.skip_dirs.clone(), ui.prefs.skip_files.clone());
        let quiet = std::env::var_os("CODE_CANVAS_SCRIPT").is_some() || std::env::var_os("CODE_CANVAS_BENCH").is_some();
        let updates = (ui.prefs.check_updates && !quiet) || std::env::var_os("CODE_CANVAS_CHECK_UPDATES").is_some();
        let follow_chat = ui.prefs.follow_chat;
        ui.commit_ai = crate::commit_ai::load();
        ui.key_file = crate::keys::load();
        ui.keys = Keymap::new(&ui.key_file);
        ui.rails = saved.rails.clone();
        ui.rails_at_home();
        ui.restore(saved.left_open, saved.dock.as_deref(), saved.beside.as_deref(), &saved.cards);
        ui.console.scripts = session::data_dir().join("console");
        ui.console.restore(&saved.consoles);
        ui.single = saved.single;
        let roots: Vec<PathBuf> = initial.iter().map(|(root, _)| root.clone()).collect();
        let open = |path: &Path| path.is_file() && roots.iter().any(|root| path.starts_with(root));
        ui.tabs = crate::file_tabs::Tabs::restore(saved.tabs.clone(), saved.tab, open);
        let trust = crate::trust::Trust::load(&session::data_dir(), || {
            let open = saved.pages.iter().map(|p| p.path.clone());
            open.chain(saved.workspace.iter().map(|k| k.path.clone())).collect()
        });
        let mut app = Self {
            gfx: None,
            pages: Vec::new(),
            active: 0,
            next_id: 1,
            initial,
            initial_active,
            window_size: saved.window,
            window_pos: saved.window_pos,
            start_maximized: saved.maximized,
            cursor: [-1.0, -1.0],
            drag: None,
            mods: ModifiersState::empty(),
            last_click: None,
            ui,
            canvas: Rect::new(0.0, 0.0, 1.0, 1.0),
            canvas_full: Rect::new(0.0, 0.0, 1.0, 1.0),
            was_shared: false,
            chip_hits: Vec::new(),
            toggle_hits: Vec::new(),
            title_hits: Vec::new(),
            preview_hits: Vec::new(),
            lens_hits: Vec::new(),
            version_hits: Vec::new(),
            preview: None,
            extension_page: String::new(),
            curves_for: None,
            last_frame: Instant::now(),
            frame_ms: 0.0,
            stats: FrameStats::default(),
            bench: Bench::from_env(),
            next_repaint: None,
            occluded: false,
            frames_drawn: 0,
            slowest_frame: 0.0,
            last_tick: Instant::now(),
            progress_seen: 0,
            churn: Default::default(),
            unfollowed: HashMap::new(),
            script: Script::from_env(),
            exit_requested: false,
            hot: Default::default(),
            recent: recent_of(&saved),
            resize_edge: None,
            session_dirty: false,
            last_save: Instant::now(),
            ext,
            symbols_stale: None,
            grammars: Default::default(),
            analyser: Default::default(),
            unsent_edit: HashMap::new(),
            typed: None,
            heads: HashMap::new(),
            heads_read: None,
            own_build: own_build(),
            build_checked: Instant::now(),
            hover_probe: None,
            watcher: crate::watch::Watcher::new(),
            auto_rescan: None,
            rescan_later: HashSet::new(),
            disk_looks: disk_looks::Worker::default(),
            pending_job: None,
            pasting_cut: false,
            tree_undo: None,
            os_hover: false,
            script_mods: egui::Modifiers::NONE,
            changed_under: HashSet::new(),
            zoom_rest: None,
            long_line: None,
            in_long_line: false,
            camera_seen: None,
            long_line_waits: false,
            merged_in: HashSet::new(),
            webviews: {
                let mut webviews = crate::webview::WebViews::new();
                webviews.set_follow(follow_chat);
                webviews
            },
            webview_roots: Vec::new(),
            copies: Vec::new(),
            ui_events: VecDeque::new(),
            updater: crate::update::Updater::new(updates, ext::wake_ui),
            restart_as: None,
            completion: None,
            versions: crate::versions::Checker::new(ext::wake_ui),
            manifests: HashMap::new(),
            versions_due: Vec::new(),
            theme_revision: canvas_render::theme::revision(),
            theme_dirty: false,
            last_input: Instant::now(),
            checkers_offered: HashSet::new(),
            following: None,
            change_turn: None,
            change_when_diffed: None,
            text_checked: Instant::now(),
            offload: Default::default(),
            show_when_read: None,
            back: Vec::new(),
            forward: Vec::new(),
            moved_by_itself: false,
            pictures: crate::pictures::Pictures::new(),
            playing: None,
            player_shown: false,
            inking: false,
            follow_page: None,
            github: Default::default(),
            peeking: false,
            still: Default::default(),
            web: Default::default(),
            commit_from: None,
            sharing: Default::default(),
            workspace: saved.workspace.clone(),
            trust,
            trust_asked: HashSet::new(),
            frame_all_when_read: false,
            agents: crate::agents::Agents::listen(),
            plans: plan_cards::Plans::default(),
            agent_followed: None,
            claude_checked: None,
            claude_offer_due: Some(Instant::now() + Duration::from_secs(6)),
            crash_file: crate::crash::last_unexpected(&session::data_dir()),
            defaults_due: !unattended,
            last_move_by_itself: false,
        };
        app.share_setup();
        app.know_folders();
        app.agents.follow_codex(app.ui.prefs.codex);
        app
    }

    fn system_cursor(&self) -> Option<[f32; 2]> {
        let g = self.gfx.as_ref()?;
        let [x, y] = tree_files::cursor_on_screen()?;
        let origin = g.window.inner_position().ok()?;
        Some([(x - origin.x) as f32, (y - origin.y) as f32])
    }

    fn scale(&self) -> f32 {
        self.gfx.as_ref().map(|g| g.window.scale_factor() as f32).unwrap_or(1.0)
    }

    fn viewport(&self) -> [f32; 2] {
        self.gfx.as_ref().map(|g| [g.config.width as f32, g.config.height as f32]).unwrap_or([1.0, 1.0])
    }

    fn window_shown(&self) -> bool {
        self.gfx
            .as_ref()
            .is_some_and(|g| g.window.is_minimized() != Some(true) && can_show(g.window.inner_size()) && !self.occluded)
    }

    fn request_redraw(&self) {
        if let Some(g) = &self.gfx {
            g.window.request_redraw();
        }
    }

    fn update_title(&self) {
        if let Some(g) = &self.gfx {
            let title = match self.pages.get(self.active) {
                Some(p) => format!("{} — Hawk Canvas", p.title),
                None => "Hawk Canvas".into(),
            };
            g.window.set_title(&title);
        }
    }

    fn shares_canvas(&self) -> bool {
        !self.ui.single && self.pages.len() > 1
    }

    fn shown(&self) -> Vec<usize> {
        if self.shares_canvas() {
            (0..self.pages.len()).collect()
        } else {
            vec![self.active]
        }
    }

    fn origins(&self) -> Vec<[f32; 2]> {
        let extents: Vec<Option<Rect>> = self.pages.iter().map(|page| page.extent).collect();
        crate::camera::origins(&extents)
    }

    fn follow_active_camera(&mut self) {
        if !self.shares_canvas() {
            return;
        }
        let origins = self.origins();
        let Some(leader) = self.pages.get(self.active).map(|page| page.camera) else { return };
        let own = origins[self.active];
        for (i, page) in self.pages.iter_mut().enumerate() {
            if i != self.active {
                page.camera = leader.seen_from(own, origins[i]);
                page.target = None;
            }
        }
    }

    fn focus_folder_at(&mut self, p: [f32; 2]) {
        if !self.shares_canvas() || !self.canvas_full.contains(p) || self.over_ui(p) {
            return;
        }
        self.follow_active_camera();
        let vp = self.viewport();
        let over = self
            .pages
            .iter()
            .position(|page| page.extent.is_some_and(|extent| extent.contains(page.camera.view(vp).to_world(p))));
        if let Some(i) = over.filter(|i| *i != self.active) {
            self.switch_to(i);
            self.session_dirty = true;
        }
    }

    fn show_folder(&mut self, i: usize) {
        self.switch_to(i);
        if !self.shares_canvas() {
            return;
        }
        let vp = self.viewport();
        let out_of_sight = self.pages.get(self.active).is_some_and(|page| {
            page.extent.is_some_and(|extent| !extent.intersects(&page.camera.view(vp).world_rect()))
        });
        if out_of_sight {
            self.frame_all();
        }
    }

    fn over_ui(&self, p: [f32; 2]) -> bool {
        if !self.canvas.contains(p) || self.ui.tabs.front().is_some() {
            return true;
        }
        let s = self.scale();
        let pt = egui::Pos2::new(p[0] / s, p[1] / s);
        let on_button = self.ui.tabs.card_button.as_ref().is_some_and(|(at, _)| at.contains(pt));
        on_button || self.ui.floating.iter().any(|r| r.contains(pt))
    }

    fn theme_changed(&mut self) {
        canvas_render::theme::set(self.ui.theme.resolve());
        self.theme_dirty = true;
        self.request_redraw();
    }

    fn follow_theme(&mut self) {
        self.webviews.retheme();
        let revision = canvas_render::theme::revision();
        if self.theme_revision == revision {
            return;
        }
        self.theme_revision = revision;
        if let Some(g) = &self.gfx {
            ui::apply_theme(&g.egui);
            for page in &mut self.pages {
                page.rebuild_scene(&g.renderer, &g.device);
            }
        }
        self.request_redraw();
    }

    fn save_session(&mut self) {
        if std::mem::take(&mut self.theme_dirty) {
            crate::themes::save(&self.ui.theme);
        }
        self.session_dirty = false;
        self.last_save = Instant::now();
        let s = self.scale();
        if let Some(g) = &self.gfx {
            let (maximized, minimized) = (g.window.is_maximized(), g.window.is_minimized().unwrap_or(false));
            self.start_maximized = maximized;
            if !maximized && !minimized {
                let size = g.window.inner_size().to_logical::<f32>(g.window.scale_factor());
                self.window_size = Some([size.width, size.height]);
                self.window_pos = g.window.outer_position().ok().map(|p| [p.x, p.y]);
            }
        }
        let (window, window_pos, maximized) = (self.window_size, self.window_pos, self.start_maximized);
        let (tabs, tab) = self.ui.tabs.saved();
        session::save(&Session {
            pages: self
                .pages
                .iter()
                .filter(|p| !p.only && p.shared.is_none())
                .map(|p| p.to_session(s, self.viewport()))
                .collect(),
            active: self.pages.iter().take(self.active).filter(|p| !p.only && p.shared.is_none()).count(),
            left_open: self.ui.files,
            dock: Some(self.ui.dock.key()),
            beside: self.ui.beside.as_ref().map(Panel::key),
            cards: self.ui.open_keys(),
            rails: self.ui.rails.clone(),
            workspace: self.workspace.clone(),
            window,
            window_pos,
            maximized,
            single: self.ui.single,
            consoles: self.ui.console.saved(),
            tabs,
            tab,
            recent: self.recent.clone(),
        });
    }

    fn edge_at(&self, p: [f32; 2]) -> Option<ResizeDirection> {
        let g = self.gfx.as_ref()?;
        if g.window.is_maximized() {
            return None;
        }
        let m = 5.0 * self.scale();
        let [w, h] = self.viewport();
        let (l, r, t, b) = (p[0] < m, p[0] > w - m, p[1] < m, p[1] > h - m);
        Some(match (l, r, t, b) {
            (true, _, true, _) => ResizeDirection::NorthWest,
            (_, true, true, _) => ResizeDirection::NorthEast,
            (true, _, _, true) => ResizeDirection::SouthWest,
            (_, true, _, true) => ResizeDirection::SouthEast,
            (true, ..) => ResizeDirection::West,
            (_, true, ..) => ResizeDirection::East,
            (_, _, true, _) => ResizeDirection::North,
            (_, _, _, true) => ResizeDirection::South,
            _ => return None,
        })
    }

    fn drop_file(&mut self, file: PathBuf) {
        let Some(page) = self.pages.get(self.active) else { return };
        let selected = page.selected.and_then(|n| page.ready().and_then(|r| r.layout.nodes.get(n)));
        let rel = match selected {
            Some(n) if n.is_dir() => n.rel_path.clone(),
            Some(n) => n.rel_path.rsplit_once('/').map_or(String::new(), |(dir, _)| dir.to_string()),
            None => String::new(),
        };
        let dir = crate::files::inside(&page.root, &rel).unwrap_or_else(|_| page.root.clone());
        let shown = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let place: PathBuf = dir.components().collect();
        let already_there = dir.join(&shown);
        match crate::files::copy_into(file, &dir) {
            Ok(copying) => {
                let text = format!("Copying \"{shown}\" into {}", place.display());
                self.ext.notice(ext::Level::Info, "files", text);
                self.copies.push(copying);
            }
            Err(why) if why.is_empty() => {}
            Err(why) => {
                let otherwise = format!("\"{shown}\" was not copied: {why}.");
                self.show_dropped(&already_there, "was already in", Some(otherwise));
            }
        }
        self.request_redraw();
    }

    fn show_dropped(&mut self, target: &Path, arrival: &str, otherwise: Option<String>) {
        let inside = self.locate_file(target).map(|(i, rel)| (self.pages[i].id, self.pages[i].root.clone(), rel));
        self.offload.drops.check(target.to_path_buf(), arrival, inside, otherwise);
    }

    fn dropped_checked(&mut self) {
        for dropped in self.offload.drops.take() {
            if !self.dropped_shown(&dropped) {
                if let Some(otherwise) = dropped.otherwise {
                    self.ext.notice(ext::Level::Warn, "files", otherwise);
                }
            }
        }
    }

    fn dropped_shown(&mut self, dropped: &crate::offload::Dropped) -> bool {
        if !dropped.is_file {
            return false;
        }
        if let Some(page) = self.pages.iter_mut().find(|p| Some(p.id) == dropped.page) {
            page.refresh_git();
        }
        let (target, arrival, unlisted) = (dropped.target.as_path(), dropped.arrival.as_str(), dropped.ignored);
        let opened = self.play_media(target);
        if !unlisted && !opened {
            return false;
        }
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let place: PathBuf = target.parent().unwrap_or(target).components().collect();
        let mut text = format!("\"{name}\" {arrival} {}.", place.display());
        if unlisted {
            text.push_str(" Git ignores it there: it is not on the canvas, and the file list shows it dimmed.");
        }
        if opened {
            text.push_str(" It is open in the viewer.");
        }
        self.ext.notice(ext::Level::Info, "files", text);
        true
    }

    fn poll_copies(&mut self) -> bool {
        let mut arrived = Vec::new();
        self.copies.retain(|copying| match copying.finished.try_recv() {
            Ok(result) => {
                arrived.push((copying.target.clone(), result));
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        });
        for (target, result) in arrived {
            match result {
                Ok(()) => {
                    self.show_dropped(&target, "is now in", None);
                }
                Err(why) => {
                    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.ext.notice(ext::Level::Warn, "files", format!("\"{name}\" was not copied: {why}."));
                }
            }
            self.request_redraw();
        }
        !self.copies.is_empty()
    }

    fn file_op(&mut self, op: FileOp) {
        let Some(root) = self.pages.get(self.active).map(|p| p.root.clone()) else { return };
        let changes =
            !matches!(op, FileOp::Reveal(_) | FileOp::Terminal(_) | FileOp::CopyPath { .. } | FileOp::CopyName(_));
        if changes && self.pages[self.active].shared.is_some() && self.pages[self.active].read_only {
            let text = "You are looking, not editing: the one who shares can let you make, rename and delete files.";
            return self.ext.notice(ext::Level::Info, "Sharing", text);
        }
        let at = |rel: &str| crate::files::inside(&root, rel);
        let done: Result<(), String> = match op {
            FileOp::Reveal(path) => at(&path).and_then(|p| crate::files::reveal(&p)),
            FileOp::Terminal(dir) => at(&dir).map(|place| {
                self.new_console(None, None, Some(place));
            }),
            FileOp::CopyPath { path, relative } => at(&path).and_then(|full| {
                let full: PathBuf = full.components().collect();
                let text = if relative { path.clone() } else { full.display().to_string() };
                arboard::Clipboard::new().and_then(|mut c| c.set_text(text)).map_err(|e| e.to_string())
            }),
            FileOp::CopyName(name) => {
                arboard::Clipboard::new().and_then(|mut c| c.set_text(name)).map_err(|e| e.to_string())
            }
            FileOp::NewFile { dir, name } => at(&dir).and_then(|d| crate::files::create_file(&d, &name)).map(|_| ()),
            FileOp::NewFolder { dir, name } => {
                at(&dir).and_then(|d| crate::files::create_folder(&d, &name)).map(|_| ())
            }
            FileOp::Rename { path, name } => at(&path).and_then(|p| crate::files::rename(&p, &name)).map(|_| ()),
            FileOp::Delete(path) if path.is_empty() => Err("the open folder itself is not deleted from here".into()),
            FileOp::Delete(path) => at(&path).map(|p| {
                let name = path.rsplit('/').next().unwrap_or(&path).to_string();
                let what = if p.is_dir() { "the folder and everything in it" } else { "the file" };
                let bin = if cfg!(windows) { "the Recycle Bin" } else { "the trash" };
                let inside = format!("{path}/");
                let page = &self.pages[self.active];
                let unsaved = page.unsaved().any(|e| e.rel_path == path || e.rel_path.starts_with(&inside));
                let lost = if unsaved { " What is not saved in it is lost." } else { "" };
                let text = format!("It moves {what} to {bin}, where it can be brought back from.{lost}");
                let about = ui::Asked::Delete { folder: root.clone(), path: path.clone() };
                let mut ask = ui::Ask::new(about, &format!("Delete {name}?"), text)
                    .choice("Delete", ui::ChoiceLook::Danger, ui::Answer::Yes)
                    .choice("Cancel", ui::ChoiceLook::Plain, ui::Answer::Cancel);
                ask.items = vec![path];
                ask.preview = self.preview_of(&p);
                self.ui.ask = Some(ask);
            }),
        };
        if let Err(why) = done {
            self.ext.notice(ext::Level::Error, "files", why);
        }
        self.request_redraw();
    }

    fn preview_of(&mut self, file: &Path) -> Option<ui::Preview> {
        const LINES: usize = 12;
        const WIDE: usize = 160;
        const READ: u64 = 2 << 20;
        let shown = |mut lines: Vec<String>| {
            let more = lines.len().saturating_sub(LINES);
            lines.truncate(LINES);
            (!lines.is_empty()).then_some(ui::Preview::Text { lines, more })
        };
        if file.is_dir() {
            let inside = std::fs::read_dir(file).ok()?.flatten();
            let mut names: Vec<(bool, String)> = inside
                .map(|entry| (!entry.path().is_dir(), entry.file_name().to_string_lossy().into_owned()))
                .collect();
            names.sort_by_key(|(is_file, name)| (*is_file, name.to_lowercase()));
            return shown(names.into_iter().map(|(is_file, name)| if is_file { name } else { name + "/" }).collect());
        }
        match canvas_core::scan::media_kind(&file.to_string_lossy()) {
            Some("picture") => Some(ui::Preview::Picture(file.to_path_buf())),
            Some(_) => {
                let kind = crate::media::kind(file)?;
                self.webviews.allow_file(file);
                self.webviews.set_html(crate::media::PEEK, crate::media::page(file, kind, false));
                self.peeking = true;
                Some(ui::Preview::Plays(file.to_path_buf()))
            }
            None => {
                use std::io::Read;
                let mut bytes = Vec::new();
                std::fs::File::open(file).ok()?.take(READ).read_to_end(&mut bytes).ok()?;
                if bytes.contains(&0) {
                    return None;
                }
                let text = String::from_utf8_lossy(&bytes);
                let short = |line: &str| line.replace('\t', "    ").chars().take(WIDE).collect::<String>();
                shown(text.lines().map(short).collect())
            }
        }
    }

    fn open_folder(&mut self, path: PathBuf, saved: Option<PageSession>) {
        let path = canvas_core::scan::clean_path(path.canonicalize().unwrap_or(path));
        if let Some(i) = self.pages.iter().position(|p| p.root == path) {
            self.switch_to(i);
            return;
        }
        log::info!("opening {}", path.display());
        let page = Page::open(self.next_id, path, saved.as_ref(), true);
        self.next_id += 1;
        self.pages.push(page);
        self.switch_to(self.pages.len() - 1);
        self.know_folders();
        session::remember_recent(&mut self.recent, &self.pages[self.active].root);
    }

    fn know_folders(&mut self) {
        for page in self.pages.iter().filter(|page| !page.only && page.shared.is_none()) {
            let files = page.ready().map(|r| r.repo.files.len() as u32);
            match self.workspace.iter_mut().find(|known| known.path == page.root) {
                Some(known) => known.files = files.or(known.files),
                None => self.workspace.push(session::Known { path: page.root.clone(), files }),
            }
        }
    }

    fn workspace_rows(&mut self) -> Vec<ui::WorkspaceRow> {
        const AGAIN: Duration = Duration::from_secs(5);
        let stale = self.heads_read.is_none_or(|at| at.elapsed() > AGAIN);
        if stale {
            self.heads_read = Some(Instant::now());
            self.heads =
                self.workspace.iter().map(|known| (known.path.clone(), crate::git::head_of(&known.path))).collect();
        }
        let row = |known: &session::Known| {
            let page = self.pages.iter().position(|page| page.root == known.path);
            let name = known.path.file_name().map(|name| name.to_string_lossy().into_owned());
            let open = page.and_then(|page| self.pages[page].git.as_ref());
            let branch = match open {
                Some(git) => Some(format!("{}{}", git.branch, if git.changes.is_empty() { "" } else { "*" })),
                None => self.heads.get(&known.path).cloned().flatten(),
            };
            ui::WorkspaceRow {
                branch,
                branches: open.map(|git| git.branches.clone()).unwrap_or_default(),
                switching: open.is_some_and(|git| git.switching),
                locals: open.map(|git| git.locals.clone()).unwrap_or_default(),
                remotes: open.map(|git| git.remote_branches.clone()).unwrap_or_default(),
                behind: open.filter(|git| git.upstream).map(|git| git.behind),
                git_busy: page.is_some_and(|page| self.pages[page].git_busy()),
                git_failed: page.and_then(|page| match &self.pages[page].git_note {
                    Some(crate::page::GitNote { ok: false, text, .. }) => Some(text.clone()),
                    _ => None,
                }),
                path: known.path.clone(),
                title: name.unwrap_or_else(|| known.path.display().to_string()),
                files: known.files,
                page,
                active: page == Some(self.active),
                loading: page.is_some_and(|page| self.pages[page].is_loading()),
            }
        };
        self.workspace.iter().map(row).collect()
    }

    fn workspace_op(&mut self, op: ui::WorkspaceOp) {
        use ui::WorkspaceOp;
        let on = |me: &App, path: &Path| me.pages.iter().position(|page| page.root == path);
        match op {
            WorkspaceOp::Put(path) => match on(self, &path) {
                Some(page) => {
                    let apart = std::mem::take(&mut self.ui.single);
                    self.show_folder(page);
                    if apart {
                        self.frame_all_when_read = true;
                    }
                }
                None if path.is_dir() => {
                    self.ui.single = false;
                    self.open_folder(path, None);
                }
                None => {
                    let text = format!("{} is not there any more.", path.display());
                    self.ext.notice(ext::Level::Warn, "Workspace", text);
                }
            },
            WorkspaceOp::TakeOff(path) => {
                if let Some(page) = on(self, &path) {
                    self.know_folders();
                    self.close_folder(page, false);
                }
            }
            WorkspaceOp::Git(path, op) => {
                if let Some(page) = on(self, &path) {
                    self.run_git(page, op);
                }
                return;
            }
            WorkspaceOp::Pull(path) => return self.workspace_op(WorkspaceOp::Git(path, crate::git::GitOp::Pull)),
            WorkspaceOp::Forget(path) => match on(self, &path) {
                Some(page) => self.close_folder(page, true),
                None => self.workspace.retain(|known| known.path != path),
            },
            WorkspaceOp::PutAll => {
                let off: Vec<PathBuf> = self.workspace.iter().map(|known| known.path.clone()).collect();
                self.ui.single = false;
                for path in off.into_iter().filter(|path| path.is_dir()) {
                    if on(self, &path).is_none() {
                        self.open_folder(path, None);
                    }
                }
                self.frame_all_when_read = true;
            }
        }
        self.save_session();
        self.request_redraw();
    }

    fn pick_folder(&mut self) {
        let mut dialog = rfd::FileDialog::new().set_title("Open another folder");
        if let Some(g) = &self.gfx {
            dialog = dialog.set_parent(&g.window);
        }
        if let Some(path) = dialog.pick_folder() {
            self.open_folder(path, None);
            self.save_session();
        }
    }

    fn open_recent(&mut self, path: PathBuf) {
        if !path.is_dir() {
            self.recent.retain(|known| *known != path);
            let text = format!("{} is not there any more.", path.display());
            self.ext.notice(ext::Level::Warn, "Files", text);
            return;
        }
        self.open_folder(path, None);
        self.save_session();
    }

    fn switch_to(&mut self, i: usize) {
        if i < self.pages.len() {
            if i != self.active {
                self.completion = None;
            }
            if i != self.active && self.shares_canvas() {
                self.follow_active_camera();
                let origins = self.origins();
                let flying_to = self.pages.get_mut(self.active).and_then(|page| page.target.take());
                if let Some(target) = flying_to {
                    self.pages[i].target = Some(target.seen_from(origins[self.active], origins[i]));
                }
            }
            self.active = i;
            self.pages[i].ensure_scanned();
            self.drag = None;
            self.update_title();
            self.request_redraw();
        }
    }

    fn close_folder(&mut self, i: usize, forget: bool) {
        let Some(page) = self.pages.get(i) else { return };
        let folder = page.root.clone();
        let unsaved: Vec<String> = match page.shared {
            Some(_) => Vec::new(),
            None => page.editors.values().filter(|e| e.dirty).map(|e| e.rel_path.clone()).collect(),
        };
        if unsaved.is_empty() {
            self.close_page(i);
            if forget {
                self.workspace.retain(|known| known.path != folder);
            }
            return;
        }
        let title = format!("Save the changes in {} before closing it?", page.title);
        let text = match unsaved.len() {
            1 => "One file has changes that are not saved. Without saving they are lost.".to_string(),
            n => format!("{n} files have changes that are not saved. Without saving they are lost."),
        };
        let mut ask = ui::Ask::new(ui::Asked::Close { folder, forget }, &title, text)
            .choice("Save and close", ui::ChoiceLook::Main, ui::Answer::Yes)
            .choice("Close without saving", ui::ChoiceLook::Plain, ui::Answer::Other)
            .choice("Cancel", ui::ChoiceLook::Plain, ui::Answer::Cancel);
        ask.items = unsaved;
        ask.danger = false;
        self.ui.ask = Some(ask);
        self.request_redraw();
    }

    fn close_page(&mut self, i: usize) {
        if i >= self.pages.len() {
            return;
        }
        if self.pages[i].shared.is_some() && self.sharing.session.is_some() {
            return self.share_stop(None);
        }
        let was_active = i == self.active;
        let page = self.pages.remove(i);
        self.ui.tabs.retain(|path| !path.starts_with(&page.root));
        self.grammars.forget_page(page.id);
        if let Some(g) = &mut self.gfx {
            g.renderer.text.drop_page(page.id);
        }
        if self.active >= self.pages.len() {
            self.active = self.pages.len().saturating_sub(1);
        } else if i < self.active {
            self.active -= 1;
        }
        // The folder in view went away: the camera was over it, so what is left is shown
        // instead of an empty part of the canvas (once it is read, as a folder never shown
        // before is read only now).
        if was_active {
            if let Some(next) = self.pages.get_mut(self.active) {
                next.ensure_scanned();
                self.frame_all_when_read = true;
            }
        }
        self.update_title();
        self.save_session();
        self.request_redraw();
    }

    fn cycle(&mut self, delta: isize) {
        let n = self.pages.len() as isize;
        if n > 0 {
            self.show_folder(((self.active as isize + delta).rem_euclid(n)) as usize);
        }
    }

    fn rescan(&mut self) {
        let (s, vp) = (self.scale(), self.viewport());
        if let Some(p) = self.pages.get_mut(self.active) {
            if !p.is_loading() {
                p.restore_camera = p.portable_camera(s, vp);
                p.framed = false;
                p.read_again = true;
                p.start_scan();
                self.request_redraw();
            }
        }
    }

    fn relayout(&mut self) {
        if let (Some(g), Some(page)) = (self.gfx.as_ref(), self.pages.get_mut(self.active)) {
            page.refilter(&g.gpu(), &self.ui.filters);
        }
        self.request_redraw();
    }

    fn locate_file(&self, path: &Path) -> Option<(usize, String)> {
        let key = ext::path_key(&path.to_string_lossy());
        let inside = self.pages.iter().enumerate().filter_map(|(i, p)| {
            let mut root = ext::path_key(&p.root.to_string_lossy());
            root.push('/');
            let whole = path.to_string_lossy().replace('\\', "/");
            let rel = whole.get(root.len()..).filter(|_| key.starts_with(&root) && key.len() == whole.len())?;
            Some((i, rel.to_string()))
        });
        let on_canvas = |(i, rel): &(usize, String)| {
            self.pages[*i].ready().is_some_and(|r| r.layout.node_for_path(&r.repo, rel).is_some())
        };
        inside.clone().find(on_canvas).or_else(|| inside.clone().next())
    }

    fn show_path(&mut self, path: &Path, at: Option<Spot>) {
        let Some(path) = self.resolve_link(path) else { return };
        if self.link_in_tab(&path, at.map(|spot| (spot.line, spot.col, spot.len))) {
            return;
        }
        if path.is_dir() {
            return self.show_dir(path);
        }
        let found = self.locate_file(&path);
        let shown = found.as_ref().is_some_and(|(i, rel)| {
            self.pages[*i].ready().is_some_and(|r| r.layout.node_for_path(&r.repo, rel).is_some())
        });
        if let (true, Some((i, rel))) = (shown, &found) {
            self.switch_to(*i);
            self.show_when_read = None;
            let file = self.pages[*i].ready().and_then(|r| r.repo.file_index(rel));
            match (at, file) {
                (Some(spot), Some(file)) => {
                    let line = self.pages[*i].row_of(rel, spot.line);
                    let (col, len) = (spot.col, spot.len.clamp(1, 400));
                    let site = Site { file: file as u32, line, col, len };
                    self.frame_site(site);
                    if let Some(last) = spot.mark {
                        self.pages.iter_mut().for_each(|page| page.marked = None);
                        self.pages[*i].marked = Some(crate::page::Marked::new(rel.clone(), spot.line, last));
                    }
                    if spot.mark.is_none() || col > 0 || len > 1 {
                        self.pages[*i].search = Some(crate::page::SearchResults::single(site));
                    }
                }
                _ => self.apply(Action::FlyToPath(rel.clone())),
            }
            return;
        }
        if !path.exists() {
            let text = format!("{} is not there any more.", path.display());
            return self.ext.notice(ext::Level::Warn, "Files", text);
        }
        let waiting = found.as_ref().is_some_and(|(i, _)| self.pages[*i].ready().is_none());
        match found {
            Some((i, _)) if waiting => self.pages[i].ensure_scanned(),
            Some((i, rel)) => {
                let (s, vp) = (self.scale(), self.viewport());
                let page = &mut self.pages[i];
                let read = page.ready().is_some_and(|r| r.repo.file_index(&rel).is_some());
                let narrowed = page.only_changed || page.only_connected || page.showing.is_some();
                if read && narrowed && !page.filter.hidden.contains(&rel) {
                    page.only_changed = false;
                    page.only_connected = false;
                    if page.showing.is_some() {
                        page.show_commit(None);
                    }
                    self.switch_to(i);
                    self.relayout();
                    self.show_when_read = Some((path, at));
                    return self.request_redraw();
                }
                let page = &mut self.pages[i];
                if page.extra.contains(&rel) {
                    let text = format!("{rel} is hidden on the canvas: tick it in the explorer to see it.");
                    return self.ext.notice(ext::Level::Info, "Files", text);
                }
                page.extra.push(rel);
                page.restore_camera = page.portable_camera(s, vp);
                page.framed = false;
                page.start_scan();
            }
            None => {
                let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return };
                let name = name.to_string_lossy().into_owned();
                match self.pages.iter().position(|p| p.only && p.root == folder) {
                    Some(i) => {
                        self.pages[i].extra.push(name);
                        self.pages[i].start_scan();
                        self.switch_to(i);
                    }
                    None => {
                        log::info!("showing {} from outside the open folders", path.display());
                        self.pages.push(Page::of_files(self.next_id, folder.to_path_buf(), vec![name]));
                        self.next_id += 1;
                        self.switch_to(self.pages.len() - 1);
                    }
                }
            }
        }
        self.show_when_read = Some((path, at));
        self.request_redraw();
    }

    /// The file is gone from the folder, so a copy of what it held goes to the data folder
    /// and opens there like any file from outside the open folders.
    fn show_deleted(&mut self, path: &str, staged: bool) {
        let Some(page) = self.pages.get(self.active) else { return };
        let prefix = page.git.as_ref().map(|git| git.prefix.clone()).unwrap_or_default();
        let folder = page.root.file_name().map_or("folder".into(), |name| name.to_string_lossy().into_owned());
        let Some(bytes) = crate::git::before_deleted(&page.root, &prefix, path, staged) else {
            let text = format!("What {path} held before it was deleted could not be read from git.");
            return self.ext.notice(ext::Level::Warn, "Source Control", text);
        };
        let copy = session::data_dir().join("deleted").join(folder).join(path);
        let written = copy.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&copy, bytes));
        if let Err(why) = written {
            let text = format!("A copy of {path} could not be written: {why}.");
            return self.ext.notice(ext::Level::Warn, "Source Control", text);
        }
        self.show_path(&copy, None);
        let text = format!("{path} is deleted: this is a copy of it as it was before, outside the folder.");
        self.ext.notice(ext::Level::Info, "Source Control", text);
    }

    fn write_file(&mut self, path: &Path, text: &str) {
        self.write_into(path, text, true);
    }

    /// Writes a file and shows it again on its card; `git` also reads git's state again.
    fn write_into(&mut self, path: &Path, text: &str, git: bool) {
        if let Err(e) = self.watcher.write(path, text) {
            log::error!("cannot write {}: {e}", path.display());
            return;
        }
        log::info!("wrote {} ({} bytes)", path.display(), text.len());
        self.ext.file_changed(path);
        if let Some((i, rel)) = self.locate_file(path) {
            if self.sharing.session.is_some() {
                self.sharing.touched.push((self.pages[i].id, rel.clone()));
            }
            if let Some(page) = self.pages.get_mut(i) {
                if page.editors.get(&rel).is_some_and(|e| !e.dirty) {
                    let caret = page.editors.remove(&rel).map(|e| e.caret).unwrap_or_default();
                    if page.editing.as_deref() == Some(rel.as_str()) && page.begin_edit(&rel) {
                        if let Some(e) = page.editor_mut() {
                            e.move_to(caret, false);
                        }
                    }
                }
            }
            if let (Some(g), Some(page)) = (self.gfx.as_mut(), self.pages.get_mut(i)) {
                g.renderer.text.drop_page(page.id);
                page.reload_file(&rel, "written", &g.gpu(), &self.ui.filters);
                if git {
                    page.refresh_git();
                }
            }
        }
        self.request_redraw();
    }

    fn go_to_definition(&mut self) {
        let Some(page) = self.pages.get(self.active) else { return };
        let Some(r) = page.ready() else { return };
        let at = match page.editor() {
            Some(e) => {
                r.repo.file_index(&e.rel_path).map(|f| (f as u32, e.caret.line as u32, e.display_col(e.caret) as u32))
            }
            None => page.hover_cell,
        };
        let Some((file, line, col)) = at else { return };
        let rel = &r.repo.files[file as usize].rel_path;
        let path = page.root.join(rel);
        let by_index = r.repo.resolve_at(file, line, col).map(|(sym, _)| r.repo.sym_site(sym));
        let asked = page.line_of(rel, line).is_some_and(|line| self.ext.request_definition(&path, line, col));
        if !asked {
            if let Some(site) = by_index.filter(|site| !self.site_in_tab(*site)) {
                self.frame_site(site);
            }
        }
    }

    fn on_disk_changes(&mut self, batch: crate::watch::Batch) {
        let looks = self.disk_looks_of(batch);
        self.take_in_disk_looks(looks.into_iter().map(disk_looks::look).collect());
    }

    fn on_disk_changes_later(&mut self, batch: crate::watch::Batch) {
        let looks = self.disk_looks_of(batch);
        if looks.is_empty() {
            self.request_redraw();
        } else if let Some(looked) = self.disk_looks.ask(looks) {
            self.take_in_disk_looks(looked);
        }
    }

    fn disk_looks_of(&mut self, mut batch: crate::watch::Batch) -> Vec<disk_looks::Look> {
        log::debug!(
            "changed on disk: {} files {:?}, git of {} folders",
            batch.files.len(),
            batch.files.iter().take(4).collect::<Vec<_>>(),
            batch.git.len()
        );
        let options = crate::page::scan_options();
        let (skip, lockfiles) = (options.skip_dirs, options.skip_files);
        let skipped = |rel: &str| {
            rel.split('/').any(|part| skip.iter().any(|s| s == part))
                || lockfiles.iter().any(|name| rel.rsplit('/').next() == Some(name.as_str()))
        };
        // A folder switching branch keeps what changed, to take it in once when git is done.
        batch.git.retain(|root| !self.pages.iter().any(|page| page.switch.is_some() && &page.root == root));
        batch.files.retain(|path| {
            let switching = self.pages.iter_mut().find(|page| page.switch.is_some() && path.starts_with(&page.root));
            let Some(page) = switching else { return true };
            let rel = path.strip_prefix(&page.root).map(|rel| rel.to_string_lossy().replace('\\', "/"));
            if let (Ok(rel), Some(switch)) = (rel, page.switch.as_mut()) {
                if !skipped(&rel) {
                    switch.changed(path.clone(), ONE_BY_ONE);
                }
            }
            false
        });
        self.plan_files_changed(&batch.files);
        if batch.files.is_empty() && batch.git.is_empty() {
            return Vec::new();
        }
        for root in &batch.git {
            if let Some(page) = self.pages.iter_mut().find(|p| &p.root == root) {
                page.refresh_git();
            }
        }
        let page_look =
            |p: &Page| disk_looks::Look { page: p.id, root: p.root.clone(), only: p.only, items: Vec::new() };
        let mut looks: Vec<disk_looks::Look> = self.pages.iter().map(page_look).collect();
        let now = Instant::now();
        for path in batch.files {
            if self.is_unfollowed(&path) {
                continue;
            }
            let Some((i, rel)) = self.locate_file(&path) else { continue };
            self.churn.wrote(now, &self.pages[i].root, &rel);
            if skipped(&rel) {
                continue;
            }
            self.ui.markers.touch(now, self.pages[i].id, &rel);
            if self.sharing.session.is_some() {
                self.sharing.touched.push((self.pages[i].id, rel.clone()));
            }
            let on_canvas = self.pages[i].ready().is_some_and(|r| r.repo.file_index(&rel).is_some());
            let under = match on_canvas {
                true => {
                    self.pictures.forget(&path);
                    Vec::new()
                }
                false => {
                    let under =
                        self.pages[i].ready().map(|r| r.repo.files_under(&rel).map(|f| f.rel_path.clone()).collect());
                    under.unwrap_or_default()
                }
            };
            looks[i].items.push(disk_looks::Item { path, rel, on_canvas, under });
        }
        looks.retain(|look| !look.items.is_empty());
        looks
    }

    fn take_in_disk_looks(&mut self, looked: Vec<disk_looks::Looked>) {
        let mut seen: Option<(usize, String, u32)> = None;
        for looked in looked {
            let Some(i) = self.pages.iter().position(|page| page.id == looked.page) else { continue };
            for rel in &looked.deleted {
                let page = &self.pages[i];
                let unsaved = page.editors.get(rel).is_some_and(|e| e.dirty);
                if unsaved && self.changed_under.insert((page.id, rel.clone())) {
                    let text = format!(
                        "{rel} was deleted by another program while it has changes not saved here. Saving will write it again."
                    );
                    self.ext.notice(ext::Level::Warn, "Files", text);
                }
            }
            let disk_looks::Looked { root, mut known, fresh: made_or_gone, .. } = looked;
            let fresh: Vec<String> = made_or_gone.iter().map(|(rel, _)| rel.clone()).collect();
            if known.is_empty() && fresh.is_empty() {
                continue;
            }
            // A file git ignores (a log a running server keeps writing) changes nothing git says, and
            // reading git again for each of its writes kept a dozen git processes running all the time.
            let page = &self.pages[i];
            let ignored = |rel: &String| page.git.as_ref().is_some_and(|git| git.ignores(rel));
            if fresh.iter().chain(&known).any(|rel| !ignored(rel)) {
                self.pages[i].refresh_git();
            }
            let rescan = self.pages[i].ready().is_none() || fresh.len() + known.len() > ONE_BY_ONE;
            for (rel, made) in made_or_gone.iter().filter(|_| !rescan) {
                let made = *made;
                let page = &mut self.pages[i];
                if !made && page.editors.get(rel).is_some_and(|e| !e.dirty) {
                    page.editors.remove(rel);
                }
                if page.editing.as_ref().is_some_and(|e| e == rel && !page.editors.contains_key(rel)) {
                    page.editing = None;
                }
                let Some(g) = self.gfx.as_mut() else { continue };
                g.renderer.text.drop_page(page.id);
                let done = match made {
                    true => page.file_made(rel, &g.gpu(), &self.ui.filters),
                    false => page.file_gone(rel, &g.gpu(), &self.ui.filters),
                };
                let lines = page.ready().and_then(|r| Some(r.repo.files[r.repo.file_index(rel)?].line_count() as u32));
                if let Some(lines) = lines.filter(|&lines| done && made && lines > 0) {
                    page.touch(rel, vec![(0, lines)]);
                    seen = Some((i, rel.clone(), 0));
                }
            }
            if rescan {
                let reveal = made_or_gone.iter().find(|(_, made)| *made).map(|(rel, _)| rel.clone());
                if self.rescan_quietly(i, reveal) {
                    continue;
                }
                self.rescan_later.insert(self.pages[i].id);
                known.truncate(ONE_BY_ONE * 2);
            }
            for rel in std::mem::take(&mut known) {
                let page = &mut self.pages[i];
                if page.editors.get(&rel).is_some_and(|e| e.dirty) {
                    let theirs = std::fs::read_to_string(root.join(&rel)).ok().map(|text| crate::share::body(&text));
                    let merged = theirs.and_then(|text| page.editors.get_mut(&rel)?.take_in(&text));
                    if let Some((first, count)) = merged {
                        if let Some(g) = self.gfx.as_mut() {
                            g.renderer.text.drop_page(page.id);
                            page.show_edit(&rel, "merged", &g.gpu(), &self.ui.filters);
                        }
                        page.want_head(&rel);
                        page.preview_unsaved();
                        if count > 0 {
                            page.touch(&rel, vec![(first, count)]);
                        }
                        if i == self.active && page.editing.as_deref() == Some(rel.as_str()) {
                            self.completion = None;
                        }
                        self.symbols_stale = Some(Instant::now());
                        self.unsent_edit.insert(root.join(&rel), Instant::now());
                        if count > 0 && self.merged_in.insert((page.id, rel.clone())) {
                            let text = format!(
                                "{rel} was changed by another program while it has changes not saved here: what it wrote is in the text now, with yours, and the file is still not saved."
                            );
                            self.ext.notice(ext::Level::Info, "Files", text);
                        }
                        continue;
                    }
                    if self.changed_under.insert((page.id, rel.clone())) && !self.ask_disk_changed(i, &rel) {
                        let text = format!(
                            "{rel} was changed by another program while it has changes not saved here. Saving will replace what that program wrote."
                        );
                        self.ext.notice(ext::Level::Warn, "Files", text);
                    }
                    continue;
                }
                let caret = page.editors.remove(&rel).map(|e| e.caret);
                let text_of = |page: &Page| {
                    let r = page.ready()?;
                    let shown = &r.repo.files[r.repo.file_index(&rel)?];
                    match page.diffs.get(&rel) {
                        Some(diffed) => Some(diffed.plain.clone()),
                        None => shown.has_text().then(|| shown.text().to_string()),
                    }
                };
                let before = text_of(page);
                if let Some(g) = self.gfx.as_mut() {
                    g.renderer.text.drop_page(page.id);
                    page.reload_file(&rel, "written", &g.gpu(), &self.ui.filters);
                }
                match (before, text_of(page)) {
                    (Some(before), Some(after)) => {
                        let (hunks, _, _) = crate::git::compare(&before, &after);
                        let lines: Vec<(u32, u32)> = hunks.iter().map(|h| (h.line, h.count.max(1))).collect();
                        if let Some(&(first, _)) = lines.first() {
                            page.touch(&rel, lines);
                            seen = Some((i, rel.clone(), first));
                        }
                    }
                    (None, Some(_)) => {
                        page.touch(&rel, Vec::new());
                        seen = Some((i, rel.clone(), 0));
                    }
                    _ => {}
                }
                if crate::versions::is_manifest(rel.rsplit('/').next().unwrap_or(&rel)) {
                    self.versions_due.push(page.id);
                }
                if let (Some(caret), true) = (caret, page.editing.as_deref() == Some(rel.as_str())) {
                    if page.begin_edit(&rel) {
                        if let Some(e) = page.editor_mut() {
                            e.move_to(caret, false);
                        }
                    }
                }
                self.ext.file_changed(&root.join(&rel));
            }
        }
        if let Some((index, rel, line)) = seen {
            self.follow_change(index, &rel, line);
        }
        self.request_redraw();
    }

    fn rescan_quietly(&mut self, i: usize, reveal: Option<String>) -> bool {
        let Some(page) = self.pages.get(i) else { return true };
        let big = page.ready().is_some_and(|r| r.repo.files.len() > 60_000);
        let recent = self.auto_rescan.is_some_and(|t| t.elapsed() < Duration::from_secs(4));
        if big {
            return true;
        }
        if recent || page.is_loading() || page.switch.is_some() {
            return false;
        }
        log::info!("{}: files were added or removed, scanning again", page.root.display());
        self.read_again(i, reveal);
        true
    }

    /// Reads a folder again keeping the camera where it is and the files not saved.
    fn read_again(&mut self, i: usize, reveal: Option<String>) {
        self.auto_rescan = Some(Instant::now());
        let (s, vp) = (self.scale(), self.viewport());
        let p = &mut self.pages[i];
        p.restore_camera = p.portable_camera(s, vp);
        p.framed = false;
        p.editors.retain(|_, editor| editor.dirty);
        if p.editing.as_ref().is_some_and(|rel| !p.editors.contains_key(rel)) {
            p.editing = None;
        }
        p.reveal = reveal;
        p.start_scan();
    }

    fn rescan_what_waited(&mut self) {
        for id in self.rescan_later.clone() {
            match self.pages.iter().position(|page| page.id == id) {
                Some(i) => {
                    if self.rescan_quietly(i, None) {
                        self.rescan_later.remove(&id);
                    }
                }
                None => {
                    self.rescan_later.remove(&id);
                }
            }
        }
    }

    /// Takes in, once git is done switching branch, the files it wrote: one by one when they are
    /// few, else by reading the folder again. Says whether a switch is still going on.
    fn settle_switches(&mut self) -> bool {
        use crate::branch_switch::Stage;
        let watching = self.watcher.busy();
        let mut going = false;
        for i in 0..self.pages.len() {
            let page = &mut self.pages[i];
            let Some((stage, too_many)) = page.switch.as_ref().map(|switch| (switch.stage, switch.too_many())) else {
                continue;
            };
            match stage {
                Stage::Git => {}
                Stage::Settling(at) if !crate::branch_switch::settled(at.elapsed(), watching) => {}
                Stage::Settling(_) if too_many => {
                    if let Some(switch) = page.switch.as_mut() {
                        switch.take_changed();
                        switch.stage = Stage::Reloading;
                    }
                    log::info!("{}: switched branch, scanning again", page.root.display());
                    self.read_again(i, None);
                }
                Stage::Reloading if page.is_loading() => {}
                Stage::Settling(_) | Stage::Reloading | Stage::Over => {
                    let (files, too_many) = page.end_switch();
                    if too_many {
                        self.rescan_later.insert(page.id);
                    } else if !files.is_empty() {
                        self.on_disk_changes(crate::watch::Batch { files, git: Vec::new() });
                    }
                    self.request_redraw();
                    continue;
                }
            }
            going = true;
        }
        going
    }

    fn offer_checker(&mut self, rel: &str) {
        let kind = Path::new(rel).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let Some((_, language, id, name)) = CHECKERS.iter().find(|(kinds, ..)| kinds.contains(&kind.as_str())) else {
            return;
        };
        let known = self.ext.is_installed(id) || self.ui.prefs.unwanted.iter().any(|u| u == id);
        if known || !self.checkers_offered.insert(id) {
            return;
        }
        let text =
            format!("Nothing checks {language} while you type yet. {name} underlines mistakes as they are written.");
        self.ext.ask("Extensions", text, &[INSTALL_IT, "Not now", NEVER], &format!("checker:{id}"));
    }

    fn follow_change(&mut self, index: usize, rel: &str, line: u32) {
        let idle = self.drag.is_none() && self.last_input.elapsed() > Duration::from_millis(1500);
        let editing = self.pages.get(self.active).is_some_and(|p| p.editing.is_some());
        let asking = self.ui.ask.is_some() || self.ui.card_menu.is_some();
        if !self.ui.prefs.follow_changes || !idle || editing || asking {
            return;
        }
        let Some(page) = self.pages.get(index) else { return };
        if !self.agents.lets_canvas_go_to_changes_in(&page.root) {
            log::info!("{rel} changed where an assistant that is not followed works: the canvas stays where it is");
            return;
        }
        if index != self.active {
            if !self.shares_canvas() {
                return;
            }
            self.switch_to(index);
        }
        self.following = Some((index, rel.to_string(), line, Instant::now()));
    }

    /// The box or card whose name is drawn at `point`: names can stick out of their node
    /// (the root's sits above its box, a folder's can run past its header).
    fn title_under(&self, point: [f32; 2]) -> Option<usize> {
        let path = overlay::title_at(&self.title_hits, point)?;
        let r = self.pages.get(self.active)?.ready()?;
        r.layout.node_for_path(&r.repo, path)
    }

    fn code_under(&self, point: [f32; 2]) -> Option<String> {
        let page = self.pages.get(self.active)?;
        let r = page.ready()?;
        if Lod::for_zoom(page.camera.zoom) != Lod::Text || self.long_line.is_some_and(|(.., f)| f.contains(point)) {
            return None;
        }
        if self.title_under(point).is_some() {
            return None;
        }
        let world = page.camera.view(self.viewport()).to_world(point);
        let n = &r.layout.nodes[r.layout.hit(world)?];
        let NodeKind::File(fi) = n.kind else { return None };
        let f = &r.repo.files[fi];
        n.cell_at(world, f.line_count())?;
        (f.note.is_none() && page.rows(&f.rel_path).is_none()).then(|| f.rel_path.clone())
    }

    fn card_menu(&mut self, point: [f32; 2]) {
        self.ui.card_menu = None;
        if self.web_menu(point) {
            return;
        }
        let scale = self.scale();
        let bare = |me: &mut App| {
            me.ui.card_menu = Some(ui::CardMenu {
                at: egui::Pos2::new(point[0] / scale, point[1] / scale),
                folder: None,
                on: ui::MenuOn::Canvas,
                line: None,
                staged: false,
                unstaged: false,
                untracked: false,
                place: None,
                nothing_open: me.pages.is_empty(),
                docs: None,
            });
            me.request_redraw();
        };
        let Some(page) = self.pages.get(self.active) else { return bare(self) };
        let Some(r) = page.ready() else { return bare(self) };
        let world = page.camera.view(self.viewport()).to_world(point);
        let scale = self.scale();
        let folder = (!page.only && page.shared.is_none()).then(|| (page.root.clone(), page.title.clone()));
        let hit = self.title_under(point).or_else(|| r.layout.hit(world)).map(|n| &r.layout.nodes[n]);
        let file = hit.and_then(|n| match n.kind {
            NodeKind::File(fi) => Some((n, fi)),
            NodeKind::Dir => None,
        });
        let Some((n, fi)) = file else {
            let on = match hit {
                Some(n) => ui::MenuOn::Folder { path: n.rel_path.clone(), collapsed: n.collapsed },
                None => ui::MenuOn::Canvas,
            };
            self.ui.card_menu = Some(ui::CardMenu {
                at: egui::Pos2::new(point[0] / scale, point[1] / scale),
                folder,
                on,
                line: None,
                staged: false,
                unstaged: false,
                untracked: false,
                place: None,
                nothing_open: false,
                docs: None,
            });
            return self.request_redraw();
        };
        let f = &r.repo.files[fi];
        let change = page.git.as_ref().and_then(|git| git.change(&f.rel_path));
        let readable = Lod::for_zoom(page.camera.zoom) == Lod::Text;
        let index_shown = page.diff_side(&f.rel_path) == Some(crate::page::DiffSide::Staged);
        let cell = n.cell_at(world, f.line_count()).filter(|_| readable && page.showing.is_none() && !index_shown);
        let row = cell.map(|(row, _)| row);
        let col = cell.map_or(0, |(_, col)| col as usize);
        let line = row.and_then(|row| match page.rows(&f.rel_path) {
            Some(rows) => rows.get(row as usize).filter(|row| row.kind != crate::git::RowKind::Gap).map(|row| row.line),
            None => Some(row),
        });
        let docs = line.and_then(|line| {
            let line = line as usize;
            crate::docs::in_manifest(&f.name, f.text(), line).or_else(|| crate::docs::at(&f.name, f.line(line), col))
        });
        let changed_here = |line: &u32| {
            let Some(change) = change.filter(|change| !change.unsaved) else { return false };
            let mut all = change.hunks.iter().chain(&change.staged_hunks);
            all.any(|hunk| crate::git::holds(hunk.line, hunk.count, *line))
        };
        self.ui.card_menu = Some(ui::CardMenu {
            at: egui::Pos2::new(point[0] / scale, point[1] / scale),
            folder,
            on: ui::MenuOn::File { path: f.rel_path.clone() },
            line: line.filter(changed_here),
            staged: change.is_some_and(|change| change.staged.is_some()),
            unstaged: change
                .is_some_and(|change| change.unstaged.is_some() && change.change != crate::git::Change::Untracked),
            untracked: change.is_some_and(|change| change.change == crate::git::Change::Untracked),
            place: None,
            nothing_open: false,
            docs,
        });
        self.request_redraw();
    }

    fn cell_in(&self, rel: &str, point: [f32; 2]) -> Option<(usize, usize)> {
        let page = self.pages.get(self.active)?;
        let r = page.ready()?;
        let fi = r.repo.file_index(rel)?;
        let n = r.layout.file_node.get(fi).filter(|&&n| n != canvas_core::layout::NONE)?;
        let n = &r.layout.nodes[*n as usize];
        let lines = r.repo.files[fi].line_count();
        let world = page.camera.view(self.viewport()).to_world(point);
        let first = n.cell_rect(0, 0, 1);
        let end = lines.saturating_sub(1) as u32;
        let last = n.line_rects(end..end + 1).pop().unwrap_or_else(|| n.cell_rect(end, 0, 1));
        let inside = [world[0].max(first.x) + first.w * 0.5, world[1].clamp(first.y, last.bottom() - 0.01)];
        n.cell_at(inside, lines).map(|(line, col)| (line as usize, col as usize))
    }

    fn drag_select(&mut self, rel: &str, from: [f32; 2], first: bool) {
        let Some(to) = self.cell_in(rel, self.cursor) else { return };
        let anchor = if first { self.cell_in(rel, from) } else { None };
        let Some(page) = self.pages.get_mut(self.active) else { return };
        if first && !page.begin_edit(rel) {
            return;
        }
        if let Some(editor) = page.editor_mut().filter(|e| e.rel_path == rel) {
            if let Some((line, col)) = anchor {
                let at = editor.pos_at_display(line, col);
                editor.move_to(at, false);
            }
            let at = editor.pos_at_display(to.0, to.1);
            editor.move_to(at, true);
        }
        self.completion = None;
        self.request_redraw();
    }

    /// Shows the Search panel with its query field focused; with a query (or text selected in the
    /// file being edited) it is searched right away.
    fn search_in_files(&mut self, query: Option<String>) {
        let chosen = self.pages.get(self.active).and_then(|page| page.editor()).map(|editor| editor.selected_text());
        let chosen = chosen.filter(|text| !text.trim().is_empty() && !text.contains('\n'));
        if let Some(query) = query.or(chosen) {
            self.ui.search_query = query.clone();
            self.run_search(query);
        }
        self.ui.show(Panel::Search);
        self.ui.search.focus = true;
        self.request_redraw();
    }

    fn run_search(&mut self, query: String) {
        self.ui.search.ran();
        let asked = self.ui.search.request(&query);
        if let Some(page) = self.pages.get_mut(self.active) {
            match query.trim().is_empty() {
                true => page.grep.clear(),
                false => page.start_search(asked, None),
            }
        }
        self.request_redraw();
    }

    fn search_option(&mut self, arg: &str) {
        let (what, value) = arg.split_once(' ').map_or((arg, ""), |(what, value)| (what, value.trim()));
        let view = &mut self.ui.search;
        let on = value == "on";
        match what {
            "case" => view.case = on,
            "word" => view.word = on,
            "regex" => view.regex = on,
            "include" => (view.details, view.include) = (true, value.to_string()),
            "exclude" => (view.details, view.exclude) = (true, value.to_string()),
            "list" => {
                view.list = on;
                return;
            }
            "replace" => {
                (view.replacing, view.replace) = (true, value.to_string());
                return;
            }
            "replace-all" => return self.search_op(ui::SearchOp::Replace { file: None, hit: None }),
            "next" | "previous" => return self.search_op(ui::SearchOp::Step(what == "next")),
            _ => {
                log::warn!("script: no search option '{what}'");
                return;
            }
        }
        let query = self.ui.search_query.clone();
        self.run_search(query);
    }

    fn search_op(&mut self, op: ui::SearchOp) {
        let index = self.active;
        let Some(page) = self.pages.get_mut(index) else { return };
        match op {
            ui::SearchOp::Clear => page.grep.clear(),
            ui::SearchOp::Dismiss { file, hit } => page.grep.dismiss(file, hit),
            ui::SearchOp::Show { file, hit } => {
                page.grep.at = Some((file, hit));
                self.show_search_hit();
            }
            ui::SearchOp::Step(forward) => {
                if page.grep.step(forward).is_some() {
                    self.show_search_hit();
                }
            }
            ui::SearchOp::Replace { file: None, .. } => self.ask_replace_all(),
            ui::SearchOp::Replace { file, hit } => self.replace_in_files(index, file, hit),
        }
        self.request_redraw();
    }

    /// Goes on the canvas to the result of the Search panel chosen last, marked brighter than the others.
    fn show_search_hit(&mut self) {
        let marks = self.ui.find.is_none();
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let Some((file, hit)) = page.grep.at else { return };
        let found = page.grep.results.as_ref().and_then(|results| results.files.get(file));
        let found = found.and_then(|f| Some((f.rel.clone(), page.grep_site(&f.rel, f.hits.get(hit)?))));
        let Some((rel, site)) = found else { return };
        page.grep.marks_due = true;
        if marks {
            page.mark_search();
        }
        let shown = site.filter(|site| page.ready().is_some_and(|r| r.layout.anchor(site).is_some()));
        match shown {
            Some(site) => self.frame_site(site),
            None => self.apply(Action::FlyToPath(rel)),
        }
    }

    fn ask_replace_all(&mut self) {
        let Some(page) = self.pages.get(self.active) else { return };
        let Some(results) = page.grep.results.as_ref().filter(|results| results.count() > 0) else { return };
        let count = |n: usize, word: &str| if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") };
        let title =
            format!("Replace {} across {}?", count(results.count(), "occurrence"), count(results.files.len(), "file"));
        let text = format!(
            "“{}” becomes “{}” in every result listed. Files with changes not saved get it in their text; the others are written to disk.",
            results.asked.query.text, self.ui.search.replace
        );
        let about = ui::Asked::ReplaceInFiles { folder: page.root.clone() };
        let mut ask = ui::Ask::new(about, &title, text)
            .choice("Replace", ui::ChoiceLook::Danger, ui::Answer::Yes)
            .choice("Cancel", ui::ChoiceLook::Plain, ui::Answer::Cancel);
        ask.items = results.files.iter().map(|file| format!("{}  ({})", file.rel, file.hits.len())).collect();
        self.ui.ask = Some(ask);
        self.request_redraw();
    }

    /// Replaces results of the Search panel: all of them, a file's, or one. The files are rewritten
    /// in the background and come back through `apply_replaced`.
    fn replace_in_files(&mut self, index: usize, file: Option<usize>, hit: Option<usize>) {
        let with = self.ui.search.replace.clone();
        let Some(page) = self.pages.get_mut(index) else { return };
        let refused = match (page.read_only, page.showing.is_some()) {
            (true, _) => Some("This folder is shared read-only: nothing in it can be replaced."),
            (_, true) => Some("A commit is shown on the canvas: close it to replace in the files."),
            _ => None,
        };
        if let Some(why) = refused {
            return self.ext.notice(ext::Level::Info, "Search", why);
        }
        if page.grep.replacing() {
            return;
        }
        let taken = page.grep.take(file, hit);
        let files: Vec<(String, Option<String>, Vec<canvas_core::grep::Hit>)> = taken
            .into_iter()
            .map(|(rel, hits)| {
                let unsaved =
                    page.editors.get(&rel).filter(|editor| editor.dirty).map(|editor| editor.display_source());
                (rel, unsaved, hits)
            })
            .collect();
        if !files.is_empty() {
            let root = page.root.clone();
            page.grep.replace(root, files, with);
        }
        self.request_redraw();
    }

    fn apply_replaced(&mut self, index: usize, done: Vec<crate::search::Rewritten>, mut missed: Vec<String>) {
        let Some(root) = self.pages.get(index).map(|page| page.root.clone()) else { return };
        let (mut count, mut files, mut written) = (0, 0, false);
        for file in done {
            let path = root.join(&file.rel);
            if !file.unsaved {
                self.write_into(&path, &file.text, false);
                (count, files, written) = (count + file.count, files + 1, true);
                continue;
            }
            let page = &mut self.pages[index];
            let Some(editor) = page.editors.get_mut(&file.rel) else {
                missed.push(file.rel);
                continue;
            };
            editor.become_text(&file.text);
            (count, files) = (count + file.count, files + 1);
            if let Some(g) = self.gfx.as_mut() {
                g.renderer.text.drop_page(page.id);
                page.show_edit(&file.rel, "replaced", &g.gpu(), &self.ui.filters);
            }
            page.want_head(&file.rel);
            page.preview_unsaved();
            let now = Instant::now();
            (self.symbols_stale, self.typed) = (Some(now), Some(now));
            self.unsent_edit.insert(path, now);
        }
        if written {
            self.pages[index].refresh_git();
        }
        log::info!("replaced {count} matches in {files} files ({} could not be read)", missed.len());
        if !missed.is_empty() {
            let text = format!("Nothing was replaced in {}: it could not be read as text.", missed.join(", "));
            self.ext.notice(ext::Level::Warn, "Search", text);
        } else if files > 1 {
            self.ext.notice(ext::Level::Info, "Search", format!("Replaced {count} occurrences in {files} files."));
        }
        self.request_redraw();
    }

    /// Runs what the Search panel waits for: the query typed a moment ago, files changed since
    /// the last search, results and replacements done in the background. Whether it still waits.
    fn poll_search(&mut self) -> bool {
        if self.ui.search.due() {
            let query = self.ui.search_query.clone();
            self.run_search(query);
        }
        let marks = self.ui.find.is_none();
        let (mut busy, mut redraw) = (self.ui.search.waiting(), false);
        let mut replaced = Vec::new();
        for (index, page) in self.pages.iter_mut().enumerate() {
            redraw |= page.grep.poll();
            match page.grep.due(page.ready().is_some()) {
                Some(crate::search::Due::All(asked)) => page.start_search(asked, None),
                Some(crate::search::Due::Files(asked, files)) => page.start_search(asked, Some(files)),
                None => {}
            }
            if marks && page.grep.marks_due {
                page.mark_search();
                redraw = true;
            }
            if let Some((done, missed)) = page.grep.poll_replace() {
                replaced.push((index, done, missed));
            }
            busy |= page.grep.busy();
        }
        for (index, done, missed) in replaced {
            self.apply_replaced(index, done, missed);
        }
        if redraw {
            self.request_redraw();
        }
        busy
    }

    fn follow_now(&mut self) -> bool {
        let Some((index, rel, line, since)) = self.following.take() else { return false };
        let Some(page) = self.pages.get(index) else { return false };
        if !page.diff_settled(&rel) && since.elapsed() < Duration::from_millis(1500) {
            self.following = Some((index, rel, line, since));
            return true;
        }
        let file = page.ready().and_then(|r| r.repo.file_index(&rel));
        let last = page.ready().zip(file).map(|(r, file)| r.repo.files[file].line_count().saturating_sub(1) as u32);
        let mut row = page.row_of(&rel, line).min(last.unwrap_or(u32::MAX));
        let column = page.ready().zip(file).and_then(|(r, file)| {
            let node = r.layout.file_node.get(file).filter(|&&node| node != canvas_core::layout::NONE)?;
            Some(r.layout.nodes[*node as usize].fold)
        });
        if let (true, Some(rows)) = (page.diff.split && page.rows(&rel).is_some(), column) {
            row -= rows.min(row);
        }
        if let (Some(file), true) = (file, index == self.active) {
            self.moved_by_itself = true;
            self.frame_site(Site { file: file as u32, line: row, col: 0, len: 0 });
            self.moved_by_itself = false;
        }
        false
    }

    fn sync_diffs(&mut self) -> bool {
        let Some(g) = self.gfx.as_mut() else { return false };
        let mut changed = false;
        for page in &mut self.pages {
            if page.diff_due() && page.sync_diff(&g.renderer, &g.device, &self.ui.filters) {
                g.renderer.text.drop_page(page.id);
                changed = true;
            }
        }
        let mut framed = Vec::new();
        for (i, page) in self.pages.iter_mut().enumerate() {
            if std::mem::take(&mut page.frame_wanted) {
                framed.push(i);
            }
        }
        if framed.contains(&self.active) {
            match (self.pages[self.active].showing.is_some(), self.commit_from.take()) {
                (false, Some(place)) => self.go_place(&place),
                (true, from) => {
                    self.commit_from = from;
                    self.frame_all();
                }
                (false, None) => self.frame_all(),
            }
        }
        changed
    }

    fn after_edit(&mut self) {
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let Some(rel) = page.editing.clone() else { return };
        let id = page.id;
        let shown = match self.gfx.as_mut() {
            Some(g) => {
                let shown = page.show_typed(&rel, &g.gpu(), &self.ui.filters);
                if let Some(shown) = &shown {
                    match shown.chunks.clone().filter(|_| page.edited_wrap().is_none()) {
                        Some(chunks) => g.renderer.text.drop_file_chunks(id, shown.index as u32, chunks),
                        None => g.renderer.text.drop_file(id, shown.index as u32),
                    }
                }
                shown
            }
            None => None,
        };
        if let (Some(shown), Some(r)) = (shown, page.ready()) {
            let file = &r.repo.files[shown.index];
            match shown.same {
                Some(same) => self.grammars.ask_after_edit(id, shown.index, file, same),
                None => drop(self.grammars.ask(id, shown.index, file, true)),
            }
            self.analyser.ask(id, shown.index, file);
        }
        page.want_head(&rel);
        if crate::versions::is_manifest(rel.rsplit('/').next().unwrap_or(&rel)) {
            self.versions_due.push(id);
        }
        self.symbols_stale = Some(Instant::now());
        self.unsent_edit.insert(page.root.join(&rel), Instant::now());
        self.typed = Some(Instant::now());
        self.offer_checker(&rel);
        if self.ui.find.as_ref().is_some_and(|find| find.mode == ui::FindIn::File) {
            self.find_refresh(false);
        }
        self.keep_caret_visible();
        self.request_redraw();
    }

    fn caret_rest(&self) -> Option<(overlay::LongLine, usize)> {
        let page = self.pages.get(self.active)?;
        let editor = page.editor()?;
        let file = page.ready()?.repo.file_index(&editor.rel_path)?;
        let col = editor.display_col(editor.caret);
        let view = page.camera.view(self.viewport());
        let long = overlay::long_line(page, view, self.canvas, self.scale(), file, editor.caret.line)?;
        (col >= long.rest.rows.first()?.from).then_some((long, col))
    }

    fn long_line_now(&mut self, vp: [f32; 2], area: Rect, s: f32) -> Option<(overlay::LongLine, Option<usize>)> {
        if let Some((long, col)) = self.caret_rest() {
            return Some((long, Some(col)));
        }
        let page = self.pages.get(self.active)?;
        let seen = (page.id, page.camera.center, page.camera.zoom);
        let since = match self.camera_seen {
            Some((id, center, zoom, at)) if (id, center, zoom) == seen => at,
            _ => Instant::now(),
        };
        self.camera_seen = Some((seen.0, seen.1, seen.2, since));
        if self.over_ui(self.cursor) {
            return None;
        }
        let page = self.pages.get(self.active)?;
        let kept = self.long_line.filter(|(id, .., frame)| *id == page.id && frame.contains(self.cursor));
        let (file, line) = match kept {
            Some((_, file, line, _)) => (file, line),
            None => page.hover_cell.map(|(file, line, _)| (file as usize, line as usize))?,
        };
        let long = overlay::long_line(page, page.camera.view(vp), area, s, file, line)?;
        let still = page.target.is_none()
            && self.zoom_rest.is_none()
            && self.drag.as_ref().is_none_or(|d| !d.moved)
            && since.elapsed() >= LONG_LINE_STILL;
        if !still {
            self.long_line_waits = true;
            return None;
        }
        Some((long, None))
    }

    fn point_at_cell(&self, rel: &str, line: usize, col: usize) -> Option<[f32; 2]> {
        let page = self.pages.get(self.active)?;
        let r = page.ready()?;
        let node = *r.layout.file_node.get(r.repo.file_index(rel)?)?;
        let n = r.layout.nodes.get(node as usize)?;
        let (line, col) = (line.saturating_sub(1) as u32, col.saturating_sub(1) as u32);
        let world = match n.wrap.is_some() {
            true => n.cell_rect(line, col, 1).center(),
            false => {
                let row = n.cell_rect(line, 0, 1);
                [row.x + (col as f32 + 0.5) * row.w, row.y + row.h * 0.5]
            }
        };
        Some(page.camera.view(self.viewport()).to_screen(world))
    }

    fn caret_cell(&self) -> Option<([f32; 2], [f32; 2])> {
        if let Some(at) = self.caret_rest().and_then(|(long, col)| long.rest.place_of(col)) {
            return Some(([at.x, at.y], [at.right(), at.bottom()]));
        }
        let page = self.pages.get(self.active)?;
        let editor = page.editor()?;
        let (line, col) = (editor.caret.line as u32, editor.display_col(editor.caret) as u32);
        let r = page.ready()?;
        let node = r.repo.file_index(&editor.rel_path).and_then(|fi| r.layout.file_node.get(fi).copied());
        let n = node.filter(|&n| n != canvas_core::layout::NONE).map(|n| &r.layout.nodes[n as usize])?;
        let cell = n.cell_rect(line, col, 1);
        let view = page.camera.view(self.viewport());
        Some((view.to_screen([cell.x, cell.y]), view.to_screen([cell.right(), cell.bottom()])))
    }

    fn update_completion(&mut self) {
        let before = self.completion.take();
        let Some(page) = self.pages.get(self.active) else { return };
        let Some(editor) = page.editor().filter(|e| e.selection().is_none() && e.caret_count() == 1) else { return };
        let caret = editor.caret;
        self.completion = self.paths_offered().or_else(|| {
            let Completion { start, items: Offered::Code { serial, line, items }, selected } = before? else {
                return None;
            };
            let typed: String =
                editor.line(caret.line).chars().skip(start).take(caret.col.saturating_sub(start)).collect();
            if line != caret.line || caret.col < start || !typed.chars().all(word_char) {
                return None;
            }
            let chosen = items.get(selected).map(|(index, _)| *index);
            let items: Vec<_> = items.into_iter().filter(|(_, item)| typed_in_order(&typed, &item.label)).collect();
            let selected = items.iter().position(|(index, _)| Some(*index) == chosen).unwrap_or(0);
            (!items.is_empty()).then_some(Completion { start, items: Offered::Code { serial, line, items }, selected })
        });
    }

    fn paths_offered(&self) -> Option<Completion> {
        let page = self.pages.get(self.active).filter(|_| self.ui.prefs.complete_paths)?;
        let editor = page.editor().filter(|e| e.caret_count() == 1)?;
        let caret = editor.caret;
        let typed = crate::paths::partial(editor.line(caret.line), caret.col)?;
        let folder = crate::paths::folder(&page.root, &editor.rel_path, &typed.dir)?;
        let mut items = crate::paths::candidates(&folder, &typed.prefix);
        let own = page.root.join(&editor.rel_path);
        items.retain(|c| folder.join(&c.name) != own);
        (!items.is_empty()).then_some(Completion { start: typed.start, items: Offered::Paths(items), selected: 0 })
    }

    fn ask_completion(&mut self) {
        if !self.ui.prefs.complete_code || matches!(self.completion, Some(Completion { items: Offered::Paths(_), .. }))
        {
            return;
        }
        let Some(page) = self.pages.get(self.active) else { return };
        let Some(editor) = page.editor().filter(|e| e.selection().is_none() && e.caret_count() == 1) else { return };
        let caret = editor.caret;
        let Some(last) = editor.line(caret.line).chars().take(caret.col).last() else { return };
        if !word_char(last) && (last.is_whitespace() || ")]};,".contains(last)) {
            return;
        }
        let trigger = (!word_char(last)).then_some(last);
        let path = page.root.join(&editor.rel_path);
        let (text, col) = (editor.text(), editor.display_col(caret) as u32);
        self.ext.file_edited(&path, &text);
        self.ext.request_completion(&path, caret.line as u32, col, trigger);
    }

    fn offer_code(&mut self, found: ext::Suggestions) {
        if matches!(self.completion, Some(Completion { items: Offered::Paths(_), .. })) {
            return;
        }
        let Some(page) = self.pages.get(self.active) else { return };
        let Some(editor) = page.editor().filter(|e| e.selection().is_none() && e.caret_count() == 1) else { return };
        let caret = editor.caret;
        let here = page.root.join(&editor.rel_path) == found.path
            && caret.line as u32 == found.line
            && editor.display_col(caret) as u32 == found.col;
        if !here {
            return;
        }
        let before: Vec<char> = editor.line(caret.line).chars().take(caret.col).collect();
        let start = caret.col - before.iter().rev().take_while(|c| word_char(**c)).count();
        let chosen = match &self.completion {
            Some(Completion { items: Offered::Code { items, .. }, selected, .. }) => {
                items.get(*selected).map(|(_, item)| item.label.clone())
            }
            _ => None,
        };
        let items: Vec<(usize, ext::Suggestion)> = found.items.into_iter().enumerate().collect();
        let selected = items.iter().position(|(_, item)| Some(&item.label) == chosen.as_ref()).unwrap_or(0);
        let offered = Offered::Code { serial: found.serial, line: caret.line, items };
        self.completion = (offered.len() > 0).then_some(Completion { start, items: offered, selected });
        self.request_redraw();
    }

    fn extra_edits(&mut self, path: &Path, edits: Vec<ext::ExtraEdit>) {
        let Some((i, rel)) = self.locate_file(path) else { return };
        let Some(editor) = self.pages[i].editors.get_mut(&rel) else { return };
        let mut edits = edits;
        edits.sort_by_key(|edit| (edit.line, edit.col));
        let mut changed = false;
        for edit in edits.into_iter().rev() {
            let from = editor.pos_at_display(edit.line as usize, edit.col as usize);
            let to = editor.pos_at_display(edit.end_line as usize, edit.end_col as usize);
            changed |= editor.edit_before(from, to, &edit.text);
        }
        if changed && i == self.active && self.pages[i].editing.as_deref() == Some(rel.as_str()) {
            self.after_edit();
        }
    }

    fn accept_completion(&mut self, index: usize) {
        let Some(offer) = self.completion.take() else { return };
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let root = page.root.clone();
        let Some(editor) = page.editor_mut() else { return };
        match &offer.items {
            Offered::Paths(items) => {
                let Some(candidate) = items.get(index) else { return };
                let text = crate::paths::completion(candidate, &editor.rel_path, editor.line(editor.caret.line));
                let more = candidate.is_dir;
                editor.complete(offer.start, &text);
                self.after_edit();
                if more {
                    self.update_completion();
                }
            }
            Offered::Code { serial, items, .. } => {
                let Some((at, item)) = items.get(index) else { return };
                let line = editor.caret.line;
                let from = editor.pos_at_display(line, item.col as usize);
                let indent: String = editor.line(line).chars().take_while(|c| c.is_whitespace()).collect();
                editor.complete(from.col, &item.text.replace('\n', &format!("\n{indent}")));
                if let Some(caret) = item.caret {
                    let place = |chars: usize| {
                        let before: String = item.text.chars().take(chars).collect();
                        match before.rsplit_once('\n') {
                            Some((above, last)) => crate::editor::Pos::new(
                                line + above.matches('\n').count() + 1,
                                indent.chars().count() + last.chars().count(),
                            ),
                            None => crate::editor::Pos::new(line, from.col + chars),
                        }
                    };
                    editor.move_to(place(caret), false);
                    if item.select > 0 {
                        editor.move_to(place(caret + item.select), true);
                    }
                }
                let path = root.join(&editor.rel_path);
                self.ext.request_completion_extra(&path, *serial, *at);
                self.after_edit();
            }
        }
    }

    fn wheel(&mut self, moved: [f32; 2], at: [f32; 2], zooming: bool, sideways: bool) {
        let (vp, notch) = (self.viewport(), WHEEL_NOTCH * self.scale());
        let [across, along] = moved;
        self.ui.card_menu = None;
        self.ui.version_menu = None;
        self.share_let_go();
        if let Some(page) = self.pages.get_mut(self.active) {
            page.target = None;
            if zooming {
                self.zoom_rest = Some((Instant::now(), at));
            }
            match (zooming, sideways) {
                (true, _) => page.camera.zoom_at(at, vp, 1.2f32.powf(along / notch)),
                (false, true) => page.camera.pan_pixels(if along != 0.0 { along } else { across }, 0.0),
                (false, false) => page.camera.pan_pixels(across, along),
            }
        }
        self.session_dirty = true;
        self.update_hover();
        self.request_redraw();
    }

    fn minimap_shown(&self) -> bool {
        let page = self.pages.get(self.active);
        let node = page.and_then(|page| page.ready()?.layout.nodes.get(page.selected?));
        let in_tab = self.ui.tabs.front().is_some();
        !self.ui.bare && self.ui.prefs.minimap && !in_tab && node.is_some_and(|node| !node.is_dir())
    }

    fn clear(&self) -> Rect {
        let mut taken = if self.ui.bare { 0.0 } else { self.ui.cards_reach * self.scale() };
        if self.minimap_shown() {
            taken += ui::MINIMAP_REACH * self.scale();
        }
        let left = self.canvas.w - taken;
        match left >= self.canvas.w * 0.35 {
            true => Rect::new(self.canvas.x, self.canvas.y, left, self.canvas.h),
            false => self.canvas,
        }
    }

    fn keep_caret_visible(&mut self) {
        if self.caret_in_tab() {
            return;
        }
        let area = self.clear();
        let Some((tl, br)) = self.caret_cell() else { return };
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let margin = 24.0;
        let mut shift = [0.0f32, 0.0f32];
        if tl[0] < area.x + margin {
            shift[0] = tl[0] - (area.x + margin);
        } else if br[0] > area.right() - margin {
            shift[0] = br[0] - (area.right() - margin);
        }
        if tl[1] < area.y + margin {
            shift[1] = tl[1] - (area.y + margin);
        } else if br[1] > area.bottom() - margin {
            shift[1] = br[1] - (area.bottom() - margin);
        }
        if shift != [0.0, 0.0] {
            page.target = None;
            page.camera.center[0] += shift[0] / page.camera.zoom;
            page.camera.center[1] += shift[1] / page.camera.zoom;
        }
    }

    fn save_file(&mut self, index: usize, rel: &str, format: bool) -> bool {
        self.tidy_for_save(index, rel);
        let Some((path, text)) = self.to_write(index, rel) else { return false };
        let written = crate::files::write_atomic(&path, text.as_bytes());
        let saved = self.wrote(index, rel, &path, &text, written, format);
        if let Some(page) = self.pages.get_mut(index).filter(|_| saved) {
            page.refresh_git();
        }
        saved
    }

    fn tidy_for_save(&mut self, index: usize, rel: &str) {
        let (trim, newline) = (self.ui.prefs.trim_trailing_whitespace, self.ui.prefs.insert_final_newline);
        if !trim && !newline {
            return;
        }
        let Some(page) = self.pages.get_mut(index).filter(|page| page.shared.is_none()) else { return };
        if let Some(editor) = page.editors.get_mut(rel).filter(|editor| editor.dirty) {
            editor.tidy(trim, newline);
        }
    }

    fn to_write(&self, index: usize, rel: &str) -> Option<(PathBuf, String)> {
        let page = self.pages.get(index)?;
        let editor = page.editors.get(rel).filter(|editor| editor.dirty)?;
        Some((page.root.join(rel), editor.text()))
    }

    fn wrote(
        &mut self,
        index: usize,
        rel: &str,
        path: &Path,
        text: &str,
        written: std::io::Result<()>,
        format: bool,
    ) -> bool {
        if let Err(e) = written {
            log::error!("cannot save {}: {e}", path.display());
            self.ext.notice(ext::Level::Error, "Files", format!("{} could not be saved: {e}", path.display()));
            return false;
        }
        self.watcher.wrote(path, text.as_bytes());
        let Some(page) = self.pages.get_mut(index) else { return false };
        if let Some(editor) = page.editors.get_mut(rel) {
            editor.mark_saved();
        }
        self.unsent_edit.remove(path);
        self.changed_under.remove(&(page.id, rel.to_string()));
        self.merged_in.remove(&(page.id, rel.to_string()));
        log::info!("saved {}", path.display());
        if let (Some(folder), Some(session)) = (page.shared, self.sharing.session.as_mut()) {
            session.saved(folder, rel, format);
        }
        self.ext.file_changed(path);
        if let Some(g) = self.gfx.as_mut() {
            if let Some(file) = page.ready().and_then(|r| r.repo.file_index(rel)) {
                g.renderer.text.drop_file(page.id, file as u32);
            }
            page.reload_file(rel, "saved", &g.gpu(), &self.ui.filters);
        }
        if format {
            self.ext.format_on_save(path);
        }
        true
    }

    fn save_edit(&mut self) {
        let unsaved = match self.pages.get(self.active).and_then(|p| p.editing.clone()) {
            Some(rel) => vec![(self.active, rel)],
            None => self.unsaved(),
        };
        self.save_these(unsaved, true);
    }

    fn save_these(&mut self, files: Vec<(usize, String)>, format: bool) {
        self.save_some(files, format, false);
    }

    fn save_some(&mut self, files: Vec<(usize, String)>, format: bool, quietly: bool) {
        let mut held: Option<(usize, String)> = None;
        let mut writes = Vec::new();
        for (index, rel) in files {
            let own = self.pages.get(index).filter(|page| page.shared.is_none()).map(|page| page.id);
            if own.is_some_and(|id| self.changed_under.contains(&(id, rel.clone()))) {
                if !quietly {
                    held = held.or(Some((index, rel)));
                }
                continue;
            }
            self.tidy_for_save(index, &rel);
            if let Some((path, text)) = self.to_write(index, &rel) {
                writes.push((index, rel, path, text));
            }
        }
        let written = write_all(&writes);
        let mut saved_in: Vec<usize> = Vec::new();
        for ((index, rel, path, text), written) in writes.iter().zip(written) {
            if self.wrote(*index, rel, path, text, written, format) && !saved_in.contains(index) {
                saved_in.push(*index);
            }
        }
        for &index in &saved_in {
            if let Some(page) = self.pages.get_mut(index) {
                page.refresh_git();
            }
        }
        let saved = !saved_in.is_empty();
        if let Some((index, rel)) = held {
            self.ask_overwrite(index, &rel);
        }
        if saved {
            self.symbols_stale = None;
        }
        self.request_redraw();
    }

    fn ask_overwrite(&mut self, index: usize, rel: &str) {
        let Some(page) = self.pages.get(index) else { return };
        let there = page.root.join(rel).is_file();
        let name = rel.rsplit('/').next().unwrap_or(rel);
        let (title, text, theirs) = match there {
            true => (
                format!("{name} was changed by another program"),
                "It has changes you have not saved, and the file on disk is not the one you opened any more. Saving yours replaces what the other program wrote.",
                "Take theirs",
            ),
            false => (
                format!("{name} was deleted by another program"),
                "It has changes you have not saved. Saving yours writes the file again.",
                "Leave it deleted",
            ),
        };
        let about = ui::Asked::Overwrite { folder: page.root.clone(), path: rel.to_string() };
        let mut ask = ui::Ask::new(about, &title, text.to_string())
            .choice("Save mine", ui::ChoiceLook::Danger, ui::Answer::Yes)
            .choice(theirs, ui::ChoiceLook::Plain, ui::Answer::Other)
            .choice("Cancel", ui::ChoiceLook::Plain, ui::Answer::Cancel);
        ask.items = vec![rel.to_string()];
        self.ui.ask = Some(ask);
        self.request_redraw();
    }

    fn settle_changed_under(&mut self) {
        let mut again = Vec::new();
        self.changed_under.retain(|(id, rel)| {
            let Some(page) = self.pages.iter().find(|page| page.id == *id) else { return false };
            match page.editors.get(rel) {
                Some(editor) if editor.dirty => true,
                Some(_) => {
                    again.push(page.root.join(rel));
                    false
                }
                None => false,
            }
        });
        if !again.is_empty() {
            self.on_disk_changes(crate::watch::Batch { files: again, git: Vec::new() });
        }
    }

    fn drop_edits(&mut self, index: usize, only: Option<&str>) {
        let Some(page) = self.pages.get_mut(index) else { return };
        let reverted = |rel: &String| {
            let change = page.git.as_ref().and_then(|git| git.change(rel));
            only.is_none_or(|one| one == rel) && change.is_none_or(|c| c.change != crate::git::Change::Untracked)
        };
        let dropped: Vec<String> = page.unsaved().map(|e| e.rel_path.clone()).filter(reverted).collect();
        for rel in &dropped {
            page.editors.remove(rel);
            if page.editing.as_deref() == Some(rel.as_str()) {
                page.editing = None;
            }
            if let Some(g) = self.gfx.as_mut() {
                if let Some(file) = page.ready().and_then(|r| r.repo.file_index(rel)) {
                    g.renderer.text.drop_file(page.id, file as u32);
                }
                page.reload_file(rel, "read again", &g.gpu(), &self.ui.filters);
            }
        }
        if !dropped.is_empty() {
            page.preview_unsaved();
            for rel in &dropped {
                self.unsent_edit.remove(&page.root.join(rel));
            }
        }
    }

    fn unsaved(&self) -> Vec<(usize, String)> {
        let dirty = |i: usize, p: &Page| {
            let own = p.editors.values().filter(|e| e.dirty && p.shared.is_none());
            own.map(|e| (i, e.rel_path.clone())).collect::<Vec<_>>()
        };
        self.pages.iter().enumerate().flat_map(|(i, p)| dirty(i, p)).collect()
    }

    fn confirm_exit(&mut self) -> bool {
        if self.ui.prefs.autosave && self.typed.take().is_some() {
            let mut unsaved = self.unsaved();
            unsaved.extend(self.share_unsaved());
            self.save_some(unsaved, false, true);
        }
        self.write_backups();
        true
    }

    fn answered(&mut self, about: ui::Asked, answer: ui::Answer) {
        match (about, answer) {
            (ui::Asked::Delete { folder: root, path }, ui::Answer::Yes) => {
                let done = crate::files::inside(&root, &path).and_then(|p| crate::files::recycle(&p));
                match done {
                    Ok(()) => {
                        if let Some(page) = self.pages.iter_mut().find(|page| page.root == root) {
                            let inside = format!("{path}/");
                            let gone = |rel: &str| rel == path || rel.starts_with(&inside);
                            page.editors.retain(|rel, _| !gone(rel));
                            if page.editing.as_deref().is_some_and(gone) {
                                page.editing = None;
                            }
                            page.preview_unsaved();
                        }
                    }
                    Err(why) => self.ext.notice(ext::Level::Error, "files", why),
                }
            }
            (ui::Asked::DeleteMany { folder, paths }, ui::Answer::Yes) => self.delete_many(folder, paths),
            (ui::Asked::ReplaceInFiles { folder }, ui::Answer::Yes) => {
                if let Some(index) = self.pages.iter().position(|page| page.root == folder) {
                    self.replace_in_files(index, None, None);
                }
            }
            (ui::Asked::Across, ui::Answer::Yes) => {
                if let Some(job) = self.pending_job.take() {
                    self.transfer_checked(job);
                }
            }
            (ui::Asked::Clash, ui::Answer::Yes) => {
                if let Some(job) = self.pending_job.take() {
                    self.run_transfer(job, crate::tree_ops::Clash::Replace);
                }
            }
            (ui::Asked::Clash, ui::Answer::Other) => {
                if let Some(job) = self.pending_job.take() {
                    self.run_transfer(job, crate::tree_ops::Clash::KeepBoth);
                }
            }
            (ui::Asked::Across | ui::Asked::Clash, _) => {
                self.pending_job = None;
                self.pasting_cut = false;
            }
            (ui::Asked::Overwrite { folder, path }, ui::Answer::Yes | ui::Answer::Other) => {
                let Some(index) = self.pages.iter().position(|page| page.root == folder) else { return };
                self.changed_under.remove(&(self.pages[index].id, path.clone()));
                if answer == ui::Answer::Yes {
                    self.save_these(vec![(index, path)], true);
                } else if let Some(editor) = self.pages[index].editors.get_mut(&path) {
                    editor.mark_saved();
                    let file = self.pages[index].root.join(&path);
                    self.on_disk_changes(crate::watch::Batch { files: vec![file], git: Vec::new() });
                }
            }
            (ui::Asked::Git { folder, op }, ui::Answer::Yes) => {
                match self.pages.iter().position(|page| page.root == folder) {
                    Some(index) => self.run_git(index, op),
                    None => self.ext.notice(ext::Level::Warn, "Source Control", "That folder is not open any more."),
                }
            }
            (ui::Asked::WebAddress { card, name }, ui::Answer::Yes) => self.web_address(card, &name),
            (ui::Asked::GitNamed { folder, what, name }, ui::Answer::Yes) => {
                let Some(op) = what.op(&name) else { return };
                match self.pages.iter().position(|page| page.root == folder) {
                    Some(index) => self.run_git(index, op),
                    None => self.ext.notice(ext::Level::Warn, "Source Control", "That folder is not open any more."),
                }
            }
            (ui::Asked::Close { folder, forget }, ui::Answer::Yes | ui::Answer::Other) => {
                let Some(i) = self.pages.iter().position(|page| page.root == folder) else { return };
                if answer == ui::Answer::Yes {
                    let files: Vec<(usize, String)> =
                        self.pages[i].editors.values().filter(|e| e.dirty).map(|e| (i, e.rel_path.clone())).collect();
                    self.save_these(files, false);
                    if self.pages[i].editors.values().any(|e| e.dirty) {
                        return;
                    }
                }
                self.close_page(i);
                if forget {
                    self.workspace.retain(|known| known.path != folder);
                }
                self.save_session();
            }
            (ui::Asked::Share { join }, ui::Answer::Yes) => {
                self.share_op(if join { ui::ShareOp::Join } else { ui::ShareOp::Start });
                self.ui.share.open = true;
            }
            (ui::Asked::Restore, answer) => self.restore_answered(answer),
            (ui::Asked::DiskChanged { folder, path }, answer) => self.disk_changed_answered(folder, path, answer),
            (ui::Asked::Sync, ui::Answer::Yes) => self.sync_answered(true),
            (ui::Asked::Sync, ui::Answer::Other) => self.sync_answered(false),
            (ui::Asked::SyncInstall, answer) => self.sync_install_answered(answer),
            (ui::Asked::Crashed { file }, ui::Answer::Yes) => self.reveal_file(&file),
            (ui::Asked::Defaults, ui::Answer::Yes) => self.ext.install_defaults(),
            (ui::Asked::Defaults, ui::Answer::Other) => self.ext.decline_defaults(),
            (ui::Asked::SyncCommand, answer) => self.sync_command_answered(answer),
            (ui::Asked::Trust { folder, shared }, answer) => self.trust_answered(&folder, shared, answer),
            (ui::Asked::ResetColours, ui::Answer::Yes) => self.apply(Action::ResetColors),
            (ui::Asked::DeleteTheme { key }, ui::Answer::Yes) => self.apply(Action::DeleteTheme(key)),
            (ui::Asked::EndConsole { tab }, ui::Answer::Yes) => self.console(ui::ConsoleOp::End(tab)),
            _ => {}
        }
        self.request_redraw();
    }

    fn run_git(&mut self, active: usize, op: crate::git::GitOp) {
        use crate::git::GitOp;
        if matches!(op, GitOp::Switch(_) | GitOp::Track { .. }) {
            return self.switch_branch(active, op);
        }
        if self.pages.get(active).is_none_or(|page| page.git_busy()) {
            let text = "Git is still at something else in this folder: try again when it is done.";
            return self.ext.notice(ext::Level::Warn, "Source Control", text);
        }
        let unsaved: Vec<(usize, String)> = self.unsaved().into_iter().filter(|(i, _)| *i == active).collect();
        match &op {
            GitOp::Stage(path) => self.save_these(unsaved.into_iter().filter(|(_, rel)| rel == path).collect(), false),
            GitOp::StageAll
            | GitOp::Stash
            | GitOp::Commit { all: true, .. }
            | GitOp::InteractiveRebase { stash: true, .. } => self.save_these(unsaved, false),
            GitOp::Discard(path) => self.drop_edits(active, Some(path)),
            GitOp::DiscardAll => self.drop_edits(active, None),
            _ => {}
        }
        if let Some(page) = self.pages.get_mut(active) {
            page.run_git(op);
        }
        self.request_redraw();
    }

    /// Switches branch at once on screen; git runs behind. Files not saved are saved first, so that
    /// git carries them to the other branch or refuses because they would be overwritten.
    fn switch_branch(&mut self, active: usize, op: crate::git::GitOp) {
        if self.pages.get(active).is_none_or(|page| !page.can_switch()) {
            let text = "Git is still at something else in this folder: try again when it is done.";
            return self.ext.notice(ext::Level::Warn, "Source Control", text);
        }
        let unsaved: Vec<(usize, String)> = self.unsaved().into_iter().filter(|(i, _)| *i == active).collect();
        if !unsaved.is_empty() {
            self.save_these(unsaved, false);
            if self.unsaved().iter().any(|(i, _)| *i == active) {
                let text = "Some files have changes that are not saved: save or discard them, then switch branch.";
                return self.ext.notice(ext::Level::Warn, "Source Control", text);
            }
        }
        self.pages[active].switch_branch(op);
        self.request_redraw();
    }

    fn caret_command(&mut self, command: Command) {
        let Some(editor) = self.pages.get_mut(self.active).and_then(|page| page.editor_mut()) else { return };
        let changed = match command {
            Command::NextOccurrence => editor.add_next_occurrence(),
            Command::AllOccurrences => editor.select_all_occurrences(),
            Command::CaretAbove => editor.add_caret_vertical(-1),
            Command::CaretBelow => editor.add_caret_vertical(1),
            _ => false,
        };
        if changed {
            log::info!("editing with {} carets", editor.caret_count());
            self.completion = None;
            self.keep_caret_visible();
        }
        self.request_redraw();
    }

    fn editor_options(&self) -> crate::editor::Options {
        let prefs = &self.ui.prefs;
        crate::editor::Options {
            tab_size: prefs.tab_size.clamp(1, 16) as usize,
            insert_spaces: prefs.insert_spaces,
            auto_close: prefs.auto_close,
        }
    }

    fn line_command(&mut self, command: Command) {
        let options = self.editor_options();
        let Some(editor) = self.pages.get_mut(self.active).and_then(|page| page.editor_mut()) else { return };
        editor.options = options;
        let changed = match command {
            Command::ToggleComment => editor.toggle_comment(),
            Command::MoveLinesUp => editor.move_lines(false),
            Command::MoveLinesDown => editor.move_lines(true),
            Command::DuplicateLinesUp => editor.duplicate_lines(false),
            Command::DuplicateLinesDown => editor.duplicate_lines(true),
            Command::DeleteLines => editor.delete_lines(),
            _ => false,
        };
        self.completion = None;
        if changed {
            self.after_edit();
            self.keep_caret_visible();
        }
        self.request_redraw();
    }

    fn edit_key(&mut self, event: &KeyEvent) -> bool {
        let cmd = (self.mods.control_key() && !self.mods.alt_key()) || self.mods.super_key();
        let shift = self.mods.shift_key();
        if self.pages.get(self.active).and_then(|page| page.editor()).is_none() {
            self.completion = None;
        }
        if let Some(offer) = self.completion.as_mut() {
            let count = offer.items.len();
            let code = matches!(offer.items, Offered::Code { .. });
            let taken = match &event.logical_key {
                Key::Named(NamedKey::ArrowDown) => {
                    offer.selected = (offer.selected + 1) % count;
                    true
                }
                Key::Named(NamedKey::ArrowUp) => {
                    offer.selected = (offer.selected + count - 1) % count;
                    true
                }
                Key::Named(NamedKey::Enter | NamedKey::Tab) if !cmd => {
                    let index = offer.selected;
                    self.accept_completion(index);
                    return true;
                }
                Key::Named(NamedKey::Escape) => {
                    self.completion = None;
                    true
                }
                Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::Home | NamedKey::End) if code => {
                    self.completion = None;
                    false
                }
                _ => false,
            };
            if taken {
                self.request_redraw();
                return true;
            }
        }
        let in_tab = self.ui.tabs.front().is_some();
        let options = self.editor_options();
        let Some(page) = self.pages.get_mut(self.active) else { return false };
        let rows = if in_tab { None } else { page.edited_wrap() };
        let rows = rows.as_deref();
        let Some(editor) = page.editor_mut() else { return false };
        editor.options = options;
        let mut changed = false;
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                if !editor.single() {
                    page.editing = None;
                }
                self.completion = None;
                self.request_redraw();
                return true;
            }
            Key::Named(NamedKey::Enter) => {
                editor.newline();
                changed = true;
            }
            Key::Named(NamedKey::Backspace) => {
                editor.backspace();
                changed = true;
            }
            Key::Named(NamedKey::Delete) => {
                editor.delete();
                changed = true;
            }
            Key::Named(NamedKey::Tab) if !cmd => {
                if shift {
                    editor.outdent();
                } else {
                    editor.tab();
                }
                changed = true;
            }
            Key::Named(NamedKey::ArrowLeft) if cmd => editor.word(false, shift),
            Key::Named(NamedKey::ArrowRight) if cmd => editor.word(true, shift),
            Key::Named(NamedKey::ArrowLeft) => editor.left(shift),
            Key::Named(NamedKey::ArrowRight) => editor.right(shift),
            Key::Named(NamedKey::ArrowUp) => editor.vertical_in(-1, shift, rows),
            Key::Named(NamedKey::ArrowDown) => editor.vertical_in(1, shift, rows),
            Key::Named(NamedKey::PageUp) => editor.vertical_in(-20, shift, rows),
            Key::Named(NamedKey::PageDown) => editor.vertical_in(20, shift, rows),
            Key::Named(NamedKey::Home) if cmd => editor.move_to(crate::editor::Pos::default(), shift),
            Key::Named(NamedKey::End) if cmd => editor.move_to(crate::editor::Pos::new(usize::MAX, usize::MAX), shift),
            Key::Named(NamedKey::Home) => editor.home(shift),
            Key::Named(NamedKey::End) => editor.end(shift),
            Key::Character(c) if cmd => match c.to_lowercase().as_str() {
                "s" => {
                    self.save_edit();
                    return true;
                }
                "z" if shift => changed = editor.redo(),
                "z" => changed = editor.undo(),
                "y" => changed = editor.redo(),
                "a" => editor.select_all(),
                "c" | "x" => {
                    let text = editor.selected_text();
                    if !text.is_empty() {
                        if let Ok(mut clipboard) = arboard::Clipboard::new() {
                            let _ = clipboard.set_text(text);
                        }
                        if c.eq_ignore_ascii_case("x") {
                            editor.delete_selected();
                            changed = true;
                        }
                    }
                }
                "v" => {
                    if let Ok(text) = arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
                        editor.paste(&text);
                        changed = true;
                    }
                }
                _ => return false,
            },
            _ => match event.text.as_deref() {
                Some(text) if !cmd && !text.chars().any(char::is_control) => {
                    editor.type_text(text);
                    changed = true;
                }
                _ => return false,
            },
        }
        if changed {
            self.after_edit();
        } else {
            self.keep_caret_visible();
            self.request_redraw();
        }
        self.update_completion();
        if changed {
            self.ask_completion();
        }
        true
    }

    fn open_media(&mut self, path: &Path) -> bool {
        path.is_file() && self.play_media(path)
    }

    fn play_media(&mut self, path: &Path) -> bool {
        let Some(kind) = crate::media::kind(path) else { return false };
        let played = canvas_core::scan::media_kind(&path.to_string_lossy()).is_some_and(|what| what != "picture");
        if played && self.playing.as_deref() != Some(path) {
            self.webviews.allow_file(path);
            self.webviews.set_html(crate::media::PLAYER, crate::media::page(path, kind, true));
            self.playing = Some(path.to_path_buf());
            self.still = Default::default();
        }
        self.request_redraw();
        true
    }

    fn stop_playing(&mut self) {
        if self.playing.take().is_some() {
            self.webviews.close(crate::media::PLAYER);
            self.player_shown = false;
            self.still = Default::default();
            self.request_redraw();
        }
    }

    fn card_on_screen(&self, page: &Page, rel: &str) -> Option<Rect> {
        let r = page.ready()?;
        let node = r.layout.file_node.get(r.repo.file_index(rel)?).filter(|&&n| n != canvas_core::layout::NONE)?;
        let inside = r.layout.nodes[*node as usize].rect.expand(-canvas_core::layout::CARD_PAD);
        let view = page.camera.view(self.viewport());
        let (tl, br) = (view.to_screen([inside.x, inside.y]), view.to_screen([inside.right(), inside.bottom()]));
        Some(Rect::new(tl[0], tl[1], br[0] - tl[0], br[1] - tl[1]))
    }

    fn player_card(&self) -> Option<Rect> {
        let (i, rel) = self.locate_file(self.playing.as_deref()?)?;
        let card = self.card_on_screen(self.pages.get(i).filter(|_| self.shown().contains(&i))?, &rel)?;
        Some(Rect::new(card.x.round(), card.y.round(), card.w.round(), card.h.round()))
    }

    fn player_place(&self) -> Option<Rect> {
        if self.ui.tabs.front().is_some() {
            return None;
        }
        let (card, area) = (self.player_card()?, self.canvas);
        let seen_w = card.right().min(area.right()) - card.x.max(area.x);
        let seen_h = card.bottom().min(area.bottom()) - card.y.max(area.y);
        (card.w >= 200.0 && card.h >= 120.0 && seen_w >= 120.0 && seen_h >= 80.0).then_some(card)
    }

    fn stand_still(&mut self) -> bool {
        const RESTS: Duration = Duration::from_millis(250);
        const AGAIN: Duration = Duration::from_millis(150);
        const GIVEN: Duration = Duration::from_millis(400);
        const UNDER: Duration = Duration::from_millis(120);
        let player = crate::media::PLAYER;
        let notes = self.webviews.take_notes();
        let Some(card) = self.player_card() else {
            self.still = Default::default();
            self.webviews.veil(player, false);
            return false;
        };
        let (placed, now, s) = (self.player_place().is_some(), Instant::now(), self.scale());
        let still = &mut self.still;
        if (card.w - still.size[0]).abs() >= 1.0 || (card.h - still.size[1]).abs() >= 1.0 {
            if still.size != [0.0, 0.0] {
                still.resized = Some(now);
            }
            still.size = [card.w, card.h];
        }
        let moving = still.resized.is_some_and(|at| now.duration_since(at) < RESTS);
        let mut settled = false;
        for (_, note) in notes.into_iter().filter(|(page, _)| page == player) {
            match note {
                crate::webview::PageNote::Still(sent) if moving || still.picture.is_some() => {
                    let Some((picture, _)) = crate::media::still(&sent) else { continue };
                    let Some(g) = self.gfx.as_ref() else { continue };
                    let smooth = egui::TextureOptions::LINEAR;
                    match still.picture.as_mut() {
                        Some(texture) => texture.set(picture, smooth),
                        None => {
                            log::debug!("a still stands in the card of what plays");
                            still.picture = Some(g.egui.load_texture("what plays", picture, smooth));
                        }
                    }
                    still.lifted = None;
                }
                crate::webview::PageNote::Still(_) => {}
                crate::webview::PageNote::Settled => settled = true,
            }
        }
        if moving {
            (still.settling, still.lifted) = (None, None);
            if still.asked.is_none_or(|at| now.duration_since(at) >= AGAIN) {
                still.asked = Some(now);
                self.webviews.run_in(player, crate::media::ASK_STILL);
            }
        } else if still.lifted.is_some_and(|at| now.duration_since(at) >= UNDER) {
            *still = Still { size: still.size, ..Default::default() };
        } else if still.picture.is_some() && still.lifted.is_none() && placed {
            match still.settling {
                None => {
                    still.settling = Some(now);
                    self.webviews.run_in(player, crate::media::ASK_SETTLED);
                }
                Some(since) if settled || now.duration_since(since) >= GIVEN => {
                    let waited = now.duration_since(since).as_millis();
                    log::debug!("what plays is seen again, {waited} ms after its card came to rest");
                    (still.settling, still.lifted) = (None, Some(now));
                }
                Some(_) => {}
            }
        } else if still.picture.is_none() {
            still.asked = None;
        }
        self.webviews.veil(player, still.picture.is_some() && still.lifted.is_none());
        if let Some(texture) = still.picture.as_ref().filter(|_| card.h >= 24.0) {
            let at = egui::Rect::from_min_size(egui::pos2(card.x / s, card.y / s), egui::vec2(card.w / s, card.h / s));
            self.ui.pictures.push((texture.id(), at));
        }
        moving || still.settling.is_some() || still.lifted.is_some()
    }

    fn place_pictures(&mut self) {
        const MIN_SIDE: f32 = 24.0;
        let (vp, s) = (self.viewport(), self.scale());
        let area = self.canvas;
        let mut wanted: Vec<(PathBuf, Rect)> = Vec::new();
        for i in self.shown() {
            let Some(page) = self.pages.get(i) else { continue };
            let Some(r) = page.ready() else { continue };
            let view = page.camera.view(vp);
            let z = view.zoom;
            let mut world = view.world_rect();
            (world.x, world.y, world.w, world.h) = (world.x + area.x / z, world.y + area.y / z, area.w / z, area.h / z);
            r.layout.visit_visible(&world, |_, n| {
                let NodeKind::File(fi) = n.kind else { return true };
                let f = &r.repo.files[fi];
                if f.note.as_deref() == Some("picture") && n.rect.h * z >= MIN_SIDE {
                    wanted.extend(self.card_on_screen(page, &f.rel_path).map(|at| (page.root.join(&f.rel_path), at)));
                }
                wanted.len() < 240
            });
        }
        self.ui.pictures.clear();
        for (path, card) in wanted {
            let Some((picture, size)) = self.pictures.get(&path) else { continue };
            let scale = (card.w / size[0] as f32).min(card.h / size[1] as f32);
            let (w, h) = (size[0] as f32 * scale, size[1] as f32 * scale);
            let (x, y) = (card.x + (card.w - w) * 0.5, card.y + (card.h - h) * 0.5);
            let at = egui::Rect::from_min_size(egui::pos2(x / s, y / s), egui::vec2(w / s, h / s));
            self.ui.pictures.push((picture, at));
        }
    }

    fn markdown_text(&self, path: &Path) -> Option<String> {
        let edited = self.locate_file(path).and_then(|(i, rel)| self.pages[i].editors.get(&rel).map(|e| e.text()));
        edited.or_else(|| std::fs::read_to_string(path).ok())
    }

    fn open_preview(&mut self, path: &Path) -> bool {
        if !crate::markdown::is_markdown(path) || !path.is_file() {
            return false;
        }
        let Some(text) = self.markdown_text(path) else { return false };
        self.webviews.allow_file(path);
        self.webviews.set_html(crate::media::HANDLE, crate::markdown::page(&text, path));
        self.preview = Some(text);
        self.ui.media = Some(path.to_path_buf());
        self.ui.show(Panel::Media);
        self.request_redraw();
        true
    }

    fn toggle_preview(&mut self, path: &Path) {
        if self.ui.media.as_deref() == Some(path) && self.ui.is_open(&Panel::Media) {
            self.ui.close_panel(&Panel::Media);
            self.request_redraw();
        } else {
            self.open_preview(path);
        }
    }

    /// Makes the webview of the extension's page shown on its card again when what it shows
    /// changed: another extension or tab, or its README, manifest or registry page arrived.
    fn place_extension_page(&mut self) {
        if !self.ui.page_places.iter().any(|(panel, _)| *panel == Panel::Extension) {
            return;
        }
        let tab = self.ui.extension_tab;
        let Some(view) = self.ext.details_view() else { return };
        let stamp = view.stamp(tab);
        if self.extension_page != stamp || !self.webviews.has_html(ext::details::PAGE) {
            self.webviews.set_html(ext::details::PAGE, ext::details::page_html(&view, tab));
            let verdict = match &view.manifest {
                ext::gallery::Got::Ready(m) if m.gaps.is_empty() => "works in Hawk Canvas".to_string(),
                ext::gallery::Got::Ready(m) => {
                    format!("not available yet: {}", ext::compat::lines(&m.gaps).join(" · "))
                }
                other => format!("manifest {}", other.stage()),
            };
            log::info!(
                "the page of {} shows its {} ({verdict}; registry {})",
                view.id,
                tab.title(),
                view.market.stage()
            );
            self.extension_page = stamp;
        }
    }

    fn refresh_preview(&mut self) {
        let Some(path) = self.ui.media.clone().filter(|_| self.preview.is_some()) else { return };
        let Some(text) = self.markdown_text(&path) else { return };
        if self.preview.as_deref() != Some(text.as_str()) {
            self.webviews.set_html(crate::media::HANDLE, crate::markdown::page(&text, &path));
            self.preview = Some(text);
            self.request_redraw();
        }
    }

    fn follow_link(&mut self, link: crate::webview::Link) {
        let url = link.url.as_str();
        if !link.outside && crate::web_card::allowed(url) && url != "about:blank" && self.open_web_card(url) {
            return;
        }
        match crate::media::file_of(url) {
            Some(file) => {
                if !self.open_preview(&file) {
                    self.reveal_file(&file);
                }
            }
            None => {
                if let Err(why) = crate::files::open_web_link(url) {
                    self.ext.notice(ext::Level::Warn, "markdown", format!("The link was not opened: {why}."));
                }
            }
        }
    }

    fn reveal_file(&mut self, path: &Path) {
        self.open_media(path);
        self.show_path(path, None);
    }

    fn current_file(&self) -> Option<PathBuf> {
        if let Some(path) = self.ui.tabs.front_path() {
            return Some(path.to_path_buf());
        }
        let page = self.pages.get(self.active)?;
        let r = page.ready()?;
        [page.hover, page.selected].into_iter().flatten().find_map(|i| match r.layout.nodes.get(i)?.kind {
            NodeKind::File(fi) => Some(page.root.join(&r.repo.files[fi].rel_path)),
            NodeKind::Dir => None,
        })
    }

    fn format_file(&mut self, rel_path: Option<String>) {
        let path = match (rel_path, self.pages.get(self.active)) {
            (Some(rel), Some(page)) => Some(page.root.join(rel)),
            _ => self.current_file(),
        };
        match path {
            Some(path) => self.ext.format(&path),
            None => self.ext.notice(
                ext::Level::Info,
                "Format",
                "Select a file first: click its card, or its name in the explorer.".to_string(),
            ),
        }
        self.request_redraw();
    }

    fn sync_documents(&mut self) {
        self.ext.set_show_lenses(self.ui.prefs.code_lenses);
        if self.drag.is_some() {
            return;
        }
        let vp = self.viewport();
        let Some(page) = self.pages.get(self.active) else { return };
        let Some(r) = page.ready() else { return };
        if page.target.is_some() || Lod::for_zoom(page.camera.zoom) != Lod::Text {
            return;
        }
        const MAX_VISIBLE: usize = 16;
        let (z, area) = (page.camera.zoom, self.canvas);
        let mut world = page.camera.view(vp).world_rect();
        world.x += area.x / z;
        world.y += area.y / z;
        world.w = area.w / z;
        world.h = area.h / z;
        let mut visible = Vec::new();
        r.layout.visit_visible(&world, |_, n| {
            if let NodeKind::File(fi) = n.kind {
                if r.repo.files[fi].note.is_none() {
                    visible.push(page.root.join(&r.repo.files[fi].rel_path));
                }
            }
            visible.len() < MAX_VISIBLE
        });
        let focus = page.hover_cell.map(|(fi, _, _)| page.root.join(&r.repo.files[fi as usize].rel_path));
        self.ext.show_documents(&visible, focus.as_deref());
    }

    fn place_now(&self) -> Option<Place> {
        let page = self.pages.get(self.active)?;
        let r = page.ready()?;
        let camera = page.target.unwrap_or(page.camera);
        let middle = camera.view(self.viewport()).to_world(self.canvas.center());
        let node = &r.layout.nodes[r.layout.hit(middle).unwrap_or(0)];
        let selected = page.selected.and_then(|n| r.layout.nodes.get(n)).map(|n| n.rel_path.clone());
        Some(Place {
            page: page.id,
            anchor: node.rel_path.clone(),
            offset: [camera.center[0] - node.rect.x, camera.center[1] - node.rect.y],
            zoom: camera.zoom,
            selected,
        })
    }

    fn remember_place(&mut self) {
        let Some(now) = self.place_now() else { return };
        let by_itself = self.moved_by_itself;
        let same = self.back.last().is_some_and(|last| {
            let near = (last.offset[0] - now.offset[0]).abs() + (last.offset[1] - now.offset[1]).abs() < 4.0 / now.zoom;
            last.page == now.page && last.anchor == now.anchor && near && (last.zoom / now.zoom - 1.0).abs() < 0.02
        });
        if same || (by_itself && self.last_move_by_itself) {
            return;
        }
        self.last_move_by_itself = by_itself;
        self.back.push(now);
        self.forward.clear();
        if self.back.len() > PLACES_KEPT {
            self.back.remove(0);
        }
    }

    fn travel(&mut self, back: bool) {
        let gone = if back { self.back.pop() } else { self.forward.pop() };
        let (Some(place), Some(here)) = (gone, self.place_now()) else { return };
        if back {
            self.forward.push(here);
        } else {
            self.back.push(here);
        }
        self.last_move_by_itself = false;
        if !self.pages.iter().any(|p| p.id == place.page) {
            return self.travel(back);
        }
        self.go_place(&place);
    }

    fn go_place(&mut self, place: &Place) {
        let Some(index) = self.pages.iter().position(|p| p.id == place.page) else { return };
        self.switch_to(index);
        let page = &mut self.pages[index];
        let Some(r) = page.ready() else { return };
        let at = |path: &str| r.layout.node_for_path(&r.repo, path);
        let node = &r.layout.nodes[at(&place.anchor).unwrap_or(0)];
        let center = [node.rect.x + place.offset[0], node.rect.y + place.offset[1]];
        let selected = place.selected.as_deref().and_then(at);
        page.target = Some(Camera { center, zoom: place.zoom });
        page.selected = selected;
        self.request_redraw();
    }

    fn frame_node(&mut self, node: usize) {
        self.remember_place();
        let (area, vp, s) = (self.clear(), self.viewport(), self.scale());
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let PageState::Ready(r) = &page.state else { return };
        let Some(n) = r.layout.nodes.get(node) else { return };
        let target = if n.is_dir() {
            Camera::fit(n.rect, area, vp, 24.0 * s)
        } else {
            let z = (area.w * 0.7 / n.rect.w).min(2.0 * s).max(Camera::fit(n.rect, area, vp, 24.0 * s).zoom);
            let ac = area.center();
            Camera {
                center: [
                    n.rect.center()[0] - (ac[0] - vp[0] * 0.5) / z,
                    n.rect.y - FILE_LABEL_H - (area.y + 24.0 * s - vp[1] * 0.5) / z,
                ],
                zoom: z,
            }
        };
        page.target = Some(target);
        self.request_redraw();
    }

    fn fly_to_change(&mut self, path: &str) {
        const ABOVE: u32 = 4;
        let Some(page) = self.pages.get(self.active) else { return };
        let change = page.git.as_ref().and_then(|git| git.changes.iter().find(|change| change.path == path));
        let hunks = change.map(crate::git::FileChange::every_hunk).unwrap_or_default();
        let node = page.ready().and_then(|r| r.layout.node_for_path(&r.repo, path));
        let card = node.filter(|&n| page.ready().is_some_and(|r| !r.layout.nodes[n].is_dir()));
        let turn = match &self.change_turn {
            Some((id, last, turn)) if *id == page.id && last == path => turn + 1,
            _ => 0,
        };
        // A card showing a diff has its changes at its own rows; a plain one at the lines of its hunks.
        let row = match page.change_rows(path) {
            Some(rows) => turn.checked_rem(rows.len()).map(|at| rows[at]),
            None => crate::git::nth_change(&hunks, turn).map(|line| page.row_of(path, line)),
        };
        let (Some(n), Some(row), None) = (card, row, canvas_core::scan::media_kind(path)) else {
            self.change_turn = None;
            return self.apply(Action::FlyToPath(path.to_string()));
        };
        let row = row.saturating_sub(ABOVE);
        self.change_turn = Some((page.id, path.to_string(), turn));
        if let Some(page) = self.pages.get_mut(self.active) {
            page.selected = Some(n);
        }
        self.frame_row(n, row);
    }

    /// A row of Source Control: the first click shows its file as the diff of that side and goes
    /// to its first change, the same row again goes to the next one, and after the last one the
    /// card goes back to how it was.
    fn focus_change(&mut self, path: String, side: crate::page::DiffSide) {
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let focused = page.diff_focus.as_ref().is_some_and(|(was, on)| *was == path && *on == side);
        let walked = match &self.change_turn {
            Some((id, last, turn)) if *id == page.id && *last == path => Some(*turn),
            _ => None,
        };
        let count = page.change_rows(&path).map_or(0, |rows| rows.len());
        let back = match walked {
            Some(turn) if focused && turn + 1 < count => return self.fly_to_change(&path),
            Some(_) => focused,
            None => focused && count == 0,
        };
        if back {
            page.focus_diff(&path, side);
            self.change_turn = None;
            return self.request_redraw();
        }
        if !focused {
            page.focus_diff(&path, side);
        }
        self.change_turn = None;
        self.change_when_diffed = Some((page.id, path, side, Instant::now()));
        self.request_redraw();
    }

    fn change_when_diffed(&mut self) {
        const WAIT: Duration = Duration::from_secs(2);
        let Some((id, path, side, since)) = self.change_when_diffed.clone() else { return };
        if self.ui.tabs.front().is_some() {
            self.change_when_diffed = None;
            return;
        }
        let Some(page) = self.pages.get(self.active).filter(|page| page.id == id) else {
            self.change_when_diffed = None;
            return;
        };
        if page.diff_side(&path) == Some(side) || since.elapsed() > WAIT {
            self.change_when_diffed = None;
            self.fly_to_change(&path);
        }
    }

    /// Goes to a row of a card at a size to read it, the row near the top of what is free of
    /// the canvas, and the card's code from its left edge when it is wider than that.
    fn frame_row(&mut self, node: usize, row: u32) {
        self.remember_place();
        let (area, vp, s) = (self.clear(), self.viewport(), self.scale());
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let PageState::Ready(r) = &page.state else { return };
        let Some(n) = r.layout.nodes.get(node) else { return };
        let fit = (area.w * 0.7 / n.rect.w).clamp(1.25 * s, 2.0 * s);
        let z = if (1.0 * s..=3.0 * s).contains(&page.camera.zoom) { page.camera.zoom } else { fit };
        let cell = n.cell_rect(row, 0, 1);
        let (x, at) = match n.rect.w * z <= area.w - 48.0 * s {
            true => (n.rect.center()[0], area.x + area.w * 0.5),
            false => (cell.x - n.gutter - canvas_core::layout::CARD_PAD, area.x + 24.0 * s),
        };
        let y = (cell.y, area.y + 48.0 * s);
        page.target = Some(Camera { center: [x - (at - vp[0] * 0.5) / z, y.0 - (y.1 - vp[1] * 0.5) / z], zoom: z });
        self.request_redraw();
    }

    fn frame_site(&mut self, site: Site) {
        self.remember_place();
        let (area, vp, s) = (self.clear(), self.viewport(), self.scale());
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let PageState::Ready(r) = &page.state else { return };
        let Some((p, exact)) = r.layout.anchor(&site) else { return };
        log::info!("flying to {}:{}", r.repo.files[site.file as usize].rel_path, site.line + 1);
        let z = if exact { page.camera.zoom.max(1.25 * s) } else { page.camera.zoom };
        let (sx, sy) = (area.x + area.w * 0.3, area.y + area.h * 0.35);
        page.target = Some(Camera { center: [p[0] - (sx - vp[0] * 0.5) / z, p[1] - (sy - vp[1] * 0.5) / z], zoom: z });
        self.request_redraw();
    }

    fn frame_all(&mut self) {
        self.frame_node(0);
    }

    fn frame_every_folder(&mut self) {
        if !self.shares_canvas() {
            return self.frame_all();
        }
        self.remember_place();
        let origins = self.origins();
        let own = origins[self.active.min(origins.len() - 1)];
        let everything = self
            .pages
            .iter()
            .zip(&origins)
            .filter_map(|(page, origin)| {
                let extent = page.extent?;
                Some(Rect::new(extent.x + origin[0] - own[0], extent.y + origin[1] - own[1], extent.w, extent.h))
            })
            .reduce(|all, extent| all.union(&extent));
        let (area, vp, s) = (self.clear(), self.viewport(), self.scale());
        if let (Some(everything), Some(page)) = (everything, self.pages.get_mut(self.active)) {
            page.target = Some(Camera::fit(everything, area, vp, 24.0 * s));
            self.request_redraw();
        }
    }

    fn frame_selection(&mut self) {
        self.remember_place();
        let (area, vp, s) = (self.clear(), self.viewport(), self.scale());
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let PageState::Ready(r) = &page.state else { return };
        let mut bounds: Option<Rect> = None;
        let filters = &self.ui.filters;
        for sel in &page.selections {
            for rel in sel.rel.items.iter().filter(|x| filters.enabled[x.kind.index()]) {
                for site in [rel.from, rel.to] {
                    if let Some((p, _)) = r.layout.anchor(&site) {
                        let pt = Rect::new(p[0], p[1], 240.0, LINE_H);
                        bounds = Some(bounds.map(|b| b.union(&pt)).unwrap_or(pt));
                    }
                }
            }
        }
        match bounds {
            Some(b) => {
                let mut cam = Camera::fit(b.expand(60.0), area, vp, 90.0 * s);
                cam.zoom = cam.zoom.min(1.6 * s);
                let (c, ac) = (b.center(), area.center());
                cam.center = [c[0] - (ac[0] - vp[0] * 0.5) / cam.zoom, c[1] - (ac[1] - vp[1] * 0.5) / cam.zoom];
                page.target = Some(cam);
                self.request_redraw();
            }
            None => {
                if let Some(n) = page.selected {
                    self.frame_node(n);
                }
            }
        }
    }

    fn zoom_center(&mut self, factor: f32) {
        let (area, vp) = (self.canvas, self.viewport());
        if let Some(p) = self.pages.get_mut(self.active) {
            let mut cam = p.target.unwrap_or(p.camera);
            cam.zoom_at(area.center(), vp, factor);
            p.target = Some(cam.rested(area.center(), vp, LINE_H).unwrap_or(cam));
        }
        self.request_redraw();
    }

    fn ink(&mut self, at: [f32; 2], begins: bool) {
        let (vp, s, pen) = (self.viewport(), self.scale(), self.ui.pen);
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let view = page.camera.view(vp);
        let (on_canvas, zoom) = (view.to_world(at), view.zoom / s);
        if pen.rubbing {
            crate::doodle::rub(&mut page.doodles, on_canvas, crate::doodle::RUBBER / zoom);
        } else if begins {
            page.doodles.push(crate::doodle::Stroke::begin(on_canvas, pen, zoom));
        } else if let Some(stroke) = page.doodles.last_mut() {
            stroke.reach(on_canvas, zoom);
        }
        self.request_redraw();
    }

    fn place_doodles(&mut self) {
        let (vp, s, area) = (self.viewport(), self.scale(), self.canvas);
        self.ui.doodles.clear();
        for i in self.shown() {
            let Some(page) = self.pages.get(i).filter(|page| !page.doodles.is_empty()) else { continue };
            let view = page.camera.view(vp);
            for stroke in &page.doodles {
                let wide = (stroke.width * view.zoom).max(s);
                let on_screen: Vec<[f32; 2]> = stroke.points.iter().map(|point| view.to_screen(*point)).collect();
                let within = |axis: usize, from: f32, to: f32| {
                    let all = on_screen.iter().map(|point| point[axis]);
                    let (least, most) =
                        all.fold((f32::MAX, f32::MIN), |(least, most), at| (least.min(at), most.max(at)));
                    most + wide >= from && least - wide <= to
                };
                if within(0, area.x, area.right()) && within(1, area.y, area.bottom()) {
                    let points = on_screen.iter().map(|point| egui::pos2(point[0] / s, point[1] / s)).collect();
                    let [r, g, b] = stroke.colour;
                    self.ui.doodles.push((points, wide / s, egui::Color32::from_rgb(r, g, b)));
                }
            }
        }
        let rubbing = self.ui.pen.on && self.ui.pen.rubbing && !self.over_ui(self.cursor);
        let at = egui::pos2(self.cursor[0] / s, self.cursor[1] / s);
        self.ui.rubber = rubbing.then_some((at, crate::doodle::RUBBER));
    }

    fn pan(&mut self, dx: f32, dy: f32) {
        if let Some(p) = self.pages.get_mut(self.active) {
            p.target = None;
            p.camera.pan_pixels(dx, dy);
        }
        self.update_hover();
        self.request_redraw();
    }

    fn update_hover(&mut self) {
        let vp = self.viewport();
        let cursor = self.cursor;
        let on_canvas = !self.over_ui(cursor) && self.drag.as_ref().is_none_or(|d| !d.moved);
        let lens = on_canvas.then(|| self.lens_hits.iter().find(|(r, _)| r.contains(cursor))).flatten();
        let lens = lens.map(|(_, l)| l.id.clone());
        if lens != self.ext.views.lens_hover {
            self.ext.views.lens_hover = lens;
            self.request_redraw();
        }
        let version = self.version_hit(cursor).filter(|_| on_canvas);
        if let Some(page) = self.pages.get_mut(self.active).filter(|page| page.version_hover != version) {
            page.version_hover = version;
            self.request_redraw();
        }
        let titled = on_canvas.then(|| self.title_under(cursor)).flatten();
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let (mut hover, mut cell) = (None, None);
        if on_canvas {
            if let PageState::Ready(r) = &page.state {
                let world = page.camera.view(vp).to_world(cursor);
                hover = titled.or_else(|| r.layout.hit(world));
                if let Some(n) = hover.map(|h| &r.layout.nodes[h]) {
                    if let NodeKind::File(fi) = n.kind {
                        if page.camera.zoom * LINE_H >= SYMBOL_HOVER_MIN_PX {
                            cell = n
                                .cell_at(world, r.repo.files[fi].line_count())
                                .map(|(line, col)| (fi as u32, line, col));
                        }
                    }
                }
            }
        }
        let in_long_line = self.long_line.is_some_and(|(.., frame)| frame.contains(cursor));
        if hover != page.hover || cell != page.hover_cell || in_long_line != self.in_long_line {
            page.hover = hover;
            page.hover_cell = cell;
            self.in_long_line = in_long_line;
            self.request_redraw();
        }
    }

    /// `lens <path> <line> [n]`: what a click on the n-th lens (1-based) of that line does;
    /// `lens report <path>`: logs the lenses of a file, line by line.
    fn script_lens(&mut self, arg: &str) {
        let words: Vec<&str> = arg.split_whitespace().collect();
        let path_of = |rel: &str| self.pages.get(self.active).map(|p| p.root.join(rel));
        match words.as_slice() {
            ["report", rel] => {
                let Some(path) = path_of(rel) else { return };
                let lines = self.ext.lens_lines(&path);
                if lines.is_empty() {
                    log::info!("script: no code lenses in {rel}");
                }
                for line in lines {
                    let titles: Vec<String> =
                        self.ext.lenses_at(&path, line).iter().map(|l| ext::views::plain_title(&l.title)).collect();
                    log::info!("script: lenses of {rel} line {}: {}", line + 1, titles.join(" | "));
                }
            }
            [rel, line, rest @ ..] => {
                let (Some(path), Ok(line)) = (path_of(rel), line.parse::<u32>()) else {
                    return log::warn!("script: lens <path> <line> [n]");
                };
                let n = rest.first().and_then(|n| n.parse::<usize>().ok()).unwrap_or(1).max(1);
                match self.ext.lenses_at(&path, line.saturating_sub(1)).get(n - 1) {
                    Some(lens) if lens.runs => self.ext.run_lens(&lens.clone()),
                    Some(lens) => log::warn!("script: the lens '{}' runs nothing", lens.title),
                    None => log::warn!("script: no lens {n} on line {line} of {rel}"),
                }
            }
            _ => log::warn!("script: lens <path> <line> [n], or lens report <path>"),
        }
    }

    /// `tree <label>`: a click on that row of an open list; `tree expand|collapse <label>`;
    /// `tree button <command> <label>`: a row's button; `tree title <command>`: a button of
    /// a view's title; `tree report`: logs the rows of every list that is open.
    fn script_tree(&mut self, arg: &str) {
        let containers: Vec<String> = self
            .ui
            .cards
            .iter()
            .chain(Some(&self.ui.dock).filter(|_| self.ui.files))
            .chain(self.ui.beside.as_ref())
            .chain(self.ui.console_tab.as_ref())
            .filter_map(|c| if let Panel::Tree(id) = c { Some(id.clone()) } else { None })
            .collect();
        let mut views: Vec<(String, String)> = Vec::new();
        for id in &containers {
            if let Some((e, container)) = self.ext.tree_container(id) {
                let extension = e.id.clone();
                let container = container.clone();
                views.extend(self.ext.tree_views(&container).into_iter().map(|v| (extension.clone(), v.id)));
            }
        }
        let find = |ext: &mut Extensions, label: &str| {
            views.iter().find_map(|(extension, view)| {
                let row = ext.tree_rows(view).into_iter().find(|s| s.row.label == label)?;
                Some((extension.clone(), view.clone(), row))
            })
        };
        let (verb, rest) = arg.split_once(' ').unwrap_or((arg, ""));
        match verb {
            "report" => {
                for (_, view) in &views {
                    log::info!("script: tree {view}: {}", self.ext.tree_report(view).join(" / "));
                }
            }
            "expand" | "collapse" => match find(&mut self.ext, rest) {
                Some((_, view, shown)) if shown.open != (verb == "expand") => {
                    self.ext.toggle_tree_row(&view, &shown.row.handle)
                }
                Some(_) => {}
                None => log::warn!("script: no row '{rest}' in the lists open"),
            },
            "button" => {
                let (command, label) = rest.split_once(' ').unwrap_or((rest, ""));
                match find(&mut self.ext, label) {
                    Some((extension, view, shown)) => {
                        let buttons = self.ext.view_buttons(&extension, &view, Some(&shown.row.context));
                        match buttons.iter().find(|b| b.command == command) {
                            Some(item) => self.ext.tree_command(&view, Some(&shown.row.handle), item),
                            None => log::warn!("script: the row '{label}' has no button {command}"),
                        }
                    }
                    None => log::warn!("script: no row '{label}' in the lists open"),
                }
            }
            "title" => {
                let button = views.iter().find_map(|(extension, view)| {
                    let item = self.ext.view_buttons(extension, view, None).into_iter().find(|b| b.command == rest)?;
                    Some((view.clone(), item))
                });
                match button {
                    Some((view, item)) => self.ext.tree_command(&view, None, &item),
                    None => log::warn!("script: no list open has the button {rest}"),
                }
            }
            _ => match find(&mut self.ext, arg) {
                Some((_, view, shown)) if shown.row.collapsible > 0 => {
                    self.ext.toggle_tree_row(&view, &shown.row.handle);
                    if shown.row.command {
                        self.ext.click_tree_row(&view, &shown.row);
                    }
                }
                Some((_, view, shown)) => self.ext.click_tree_row(&view, &shown.row),
                None => log::warn!("script: no row '{arg}' in the lists open"),
            },
        }
    }

    /// What "3 references" of a code lens does: the canvas goes to the name and selects it,
    /// which draws its uses.
    fn show_uses(&mut self, path: &Path, line: u32, col: u32) {
        self.show_path(path, Some(Spot::at(line, col, 1)));
        let Some((i, rel)) = self.locate_file(path) else { return };
        if i != self.active {
            return;
        }
        let page = &self.pages[i];
        let Some(r) = page.ready() else { return };
        let Some(file) = r.repo.file_index(&rel) else { return };
        let row = page.row_of(&rel, line);
        let sym =
            r.repo.resolve_at(file as u32, row, col).map(|(sym, _)| sym).or_else(|| r.repo.sym_at(file as u32, row));
        match sym {
            Some(sym) => {
                log::info!("showing the uses of '{}'", r.repo.sym_name(sym));
                self.select_symbol(sym, None, false);
            }
            None => log::info!("no name to show the uses of at line {} of {rel}", line + 1),
        }
    }

    fn select_symbol(&mut self, sym: SymRef, clicked: Option<Site>, toggle: bool) {
        let Some(page) = self.pages.get_mut(self.active) else { return };
        if !toggle && page.selections.iter().any(|s| s.sym == sym) {
            return;
        }
        page.toggle_symbol(sym, clicked);
        if page.only_connected {
            self.relayout();
        }
        if self.ui.prefs.symbols_panel {
            self.ui.show(Panel::Symbols);
        }
        self.request_redraw();
    }

    fn exact_relations(&mut self, page: u32, of: (u32, u32), found: ext::Found) {
        let Some(index) = self.pages.iter().position(|p| p.id == page) else { return };
        let mut root = ext::path_key(&self.pages[index].root.to_string_lossy());
        root.push('/');
        let inside = |path: &PathBuf| {
            let text = path.to_string_lossy().replace('\\', "/");
            let key = ext::path_key(&text);
            let rel = text.get(root.len()..).filter(|_| key.starts_with(&root) && key.len() == text.len())?;
            Some(rel.to_string())
        };
        if self.pages[index].exact_relations(of, &found.with_paths(inside)) {
            if index == self.active && self.pages[index].only_connected {
                self.relayout();
            }
            self.request_redraw();
        }
    }

    fn clear_symbols(&mut self) {
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let had = !page.selections.is_empty();
        page.selections.clear();
        page.curves_dirty = true;
        if page.only_connected {
            page.only_connected = false;
            self.relayout();
        } else if had {
            self.request_redraw();
        }
    }

    fn on_canvas_click(&mut self, pos: [f32; 2]) {
        self.completion = None;
        if self.web_click(pos) {
            return;
        }
        let vp = self.viewport();
        let mut unmarked = false;
        for page in &mut self.pages {
            unmarked |= page.unmark_unless_on(page.camera.view(vp).to_world(pos));
        }
        if unmarked {
            self.request_redraw();
        }
        let now = Instant::now();
        let double = self.last_click.is_some_and(|(t, p)| {
            now.duration_since(t) < Duration::from_millis(400)
                && (p[0] - pos[0]).abs() < 6.0
                && (p[1] - pos[1]).abs() < 6.0
        });
        self.last_click = if double { None } else { Some((now, pos)) };

        if let Some(&(_, sym)) = self.chip_hits.iter().find(|(r, _)| r.contains(pos)) {
            self.select_symbol(sym, None, false);
            return;
        }
        if let Some(path) = self.preview_hits.iter().find(|(r, _)| r.contains(pos)).map(|(_, p)| p.clone()) {
            self.apply(Action::Preview(path));
            return;
        }
        if let Some(lens) = self.lens_hits.iter().find(|(r, _)| r.contains(pos)).map(|(_, l)| l.clone()) {
            self.ext.run_lens(&lens);
            return;
        }
        if let Some((rel, line)) = self.version_hit(pos) {
            self.version_click(&rel, line, pos);
            return;
        }
        if let Some(path) = self.toggle_hits.iter().find(|(r, _)| r.contains(pos)).map(|(_, p)| p.clone()) {
            self.apply(Action::ToggleCollapsed(path));
            return;
        }

        let (ctrl, shift) = (self.mods.control_key() || self.mods.super_key(), self.mods.shift_key());
        let alt = self.mods.alt_key();
        let can_edit = self.ui.prefs.edit;
        let in_strip = self.long_line.filter(|(.., frame)| frame.contains(pos)).and_then(|(id, file, line, _)| {
            let page = self.pages.get(self.active).filter(|page| page.id == id)?;
            let long = overlay::long_line(page, page.camera.view(vp), self.canvas, self.scale(), file, line)?;
            Some((file, line, long.rest.col_at(pos)?))
        });
        let titled = self.title_under(pos);
        let Some(page) = self.pages.get_mut(self.active) else { return };
        let PageState::Ready(r) = &page.state else { return };
        let world = page.camera.view(vp).to_world(pos);
        let card = in_strip.and_then(|(file, ..)| r.layout.file_node.get(file).copied());
        let card = card.filter(|&n| n != canvas_core::layout::NONE).map(|n| n as usize);
        let hit = card.or(titled).or_else(|| r.layout.hit(world));
        let zoom = page.camera.zoom;
        let readable = Lod::for_zoom(zoom) == Lod::Text;

        let mut caret_at = None;
        let mut picked = None;
        if let Some((file, line, col)) = in_strip {
            let f = &r.repo.files[file];
            if !ctrl && can_edit && f.note.is_none() && page.showing.is_none() {
                caret_at = Some((f.rel_path.clone(), line, col));
            }
        } else if let Some(n) = hit.map(|h| &r.layout.nodes[h]) {
            if let NodeKind::File(fi) = n.kind {
                let f = &r.repo.files[fi];
                if let Some((line, col)) = n.cell_at(world, f.line_count()) {
                    if readable && !ctrl && can_edit && f.note.is_none() && page.showing.is_none() {
                        let half = n.cell_rect(0, 0, 1).w * 0.5;
                        let near = n.cell_at([world[0] + half, world[1]], f.line_count());
                        let col = near.filter(|_| !double).map_or(col, |(_, col)| col);
                        caret_at = Some((f.rel_path.clone(), line as usize, col as usize));
                    } else if zoom * LINE_H >= SYMBOL_HOVER_MIN_PX {
                        let fi = fi as u32;
                        let named = readable.then(|| r.repo.resolve_at(fi, line, col)).flatten();
                        picked = match named {
                            Some((sym, site)) => Some((sym, (site != r.repo.sym_site(sym)).then_some(site))),
                            None => r.repo.sym_at(fi, line).map(|sym| (sym, None)),
                        };
                    }
                }
            }
        }

        let media = hit.and_then(|h| match r.layout.nodes[h].kind {
            NodeKind::File(fi) => Some(page.root.join(&r.repo.files[fi].rel_path)),
            NodeKind::Dir => None,
        });
        let media = media.filter(|p| !double && crate::media::kind(p).is_some() && caret_at.is_none());

        page.selected = hit;
        if let Some((rel, line, col)) = caret_at {
            let line = page.rows(&rel).and_then(|rows| rows.get(line)).map_or(line, |row| row.line as usize);
            let adding = alt && !shift && page.editing.as_deref() == Some(rel.as_str());
            if page.begin_edit(&rel) {
                if let Some(editor) = page.editor_mut() {
                    let at = editor.pos_at_display(line, col);
                    if adding {
                        editor.toggle_caret(at);
                    } else if double {
                        editor.select_word(at);
                    } else {
                        editor.move_to(at, shift);
                    }
                }
                self.request_redraw();
                return;
            }
        }
        if !ctrl {
            page.editing = None;
        }
        match media {
            Some(file) => {
                self.open_media(&file);
            }
            None => self.stop_playing(),
        }
        let Some(node) = hit else {
            self.request_redraw();
            return;
        };
        if double {
            self.frame_node(node);
            return;
        }
        match picked {
            Some((sym, clicked)) => self.select_symbol(sym, clicked, true),
            None => self.request_redraw(),
        }
    }

    fn on_key(&mut self, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        if self.ui.ask.is_some() {
            return self.request_redraw();
        }
        let cmd = self.mods.control_key() || self.mods.super_key();
        let (shift, alt) = (self.mods.shift_key(), self.mods.alt_key());
        let typing = self.gfx.as_ref().is_some_and(|g| g.egui.egui_wants_keyboard_input());
        let chord = key_name(&event.logical_key).map(|key| Chord::new(&key, cmd, shift, alt));

        if !self.ui.settings.open {
            self.ui.rebinding = None;
        }
        if let Some(command) = self.ui.rebinding {
            match chord {
                Some(chord) if chord.key == "escape" && !cmd && !alt => self.ui.rebinding = None,
                Some(chord) => {
                    if self.ui.key_file.bind(command, chord) {
                        self.ui.rebinding = None;
                        self.keys_changed();
                    }
                }
                None => {}
            }
            self.request_redraw();
            return;
        }

        let bound = chord.as_ref().and_then(|c| self.ui.keys.command(c)).map(Command::info);
        if let Some(info) = bound.filter(|i| i.scope == Scope::Anywhere) {
            self.run_command(info.command);
            return;
        }
        if self.ui.settings.open && self.ui.quick.is_none() {
            let leaves = chord.as_ref().is_some_and(|c| c.key == "escape" && !cmd && !alt);
            if leaves || bound.is_some_and(|i| i.command == Command::Settings) {
                self.ui.settings.open = false;
                self.request_redraw();
            }
            return;
        }
        if typing || self.ui.quick.is_some() {
            return;
        }
        if let Some(chord) = chord.as_ref().filter(|_| self.ui.tree.focus) {
            if self.tree_key(chord) {
                return;
            }
        }
        let in_tab = self.ui.tabs.front().is_some();
        if in_tab && self.tab_key(event) {
            return;
        }
        let before_editor =
            bound.is_some_and(|i| i.command.is_caret() || i.command.is_line_edit()) || (bound.is_some() && alt && !cmd);
        if !before_editor && self.edit_key(event) {
            return;
        }
        if let Some(info) = bound {
            if !in_tab || info.scope != Scope::Canvas || info.command == Command::GoToDefinition {
                self.run_command(info.command);
            }
            return;
        }
        let Some(chord) = chord else { return };
        if chord.key == "escape" {
            if self.sharing.following.is_some() || self.agents.following.is_some() {
                self.share_let_go();
                self.request_redraw();
            } else if self.playing.is_some() {
                self.stop_playing();
            } else if self.pages.get(self.active).is_some_and(|p| !p.selections.is_empty()) {
                self.clear_symbols();
            } else if let Some(p) = self.pages.get_mut(self.active) {
                p.selected = None;
                self.request_redraw();
            }
        }
    }

    fn open_quick(&mut self, prefix: &str) {
        self.ui.settings.open = false;
        self.ui.quick = Some(QuickOpen { query: prefix.into(), focus: true, ..Default::default() });
    }

    fn run_command(&mut self, command: Command) {
        self.ui.card_menu = None;
        match command {
            Command::Palette => {
                self.ui.settings.open = false;
                self.ui.quick = Some(QuickOpen { query: ">".into(), focus: true, ..Default::default() })
            }
            Command::GoToFile => {
                self.ui.settings.open = false;
                self.ui.quick = Some(QuickOpen { focus: true, ..Default::default() })
            }
            Command::GoToLine => self.open_quick(":"),
            Command::GoToSymbol => self.open_quick("@"),
            Command::GoToWorkspaceSymbol => self.open_quick("#"),
            Command::SearchInFiles => self.search_in_files(None),
            Command::Find => self.find(ui::FindOp::Open),
            Command::Replace => self.find(ui::FindOp::OpenReplace),
            Command::Back => self.travel(true),
            Command::Forward => self.travel(false),
            Command::Settings => self.ui.settings.show(None),
            Command::ToggleLeftPanel => self.ui.files = !self.ui.files,
            Command::ToggleConsole => {
                self.ui.toggle(Panel::Console);
                if self.ui.is_open(&Panel::Console) {
                    if let Some(id) = self.ui.console.front(crate::consoles::MAIN) {
                        self.ui.console.bring(id);
                    }
                }
            }
            Command::NewConsole => self.console(ui::ConsoleOp::New { card: None, profile: None, dir: None }),
            Command::SplitConsole => self.console(ui::ConsoleOp::Split { tab: None, profile: None }),
            Command::NextConsole => self.console(ui::ConsoleOp::Cycle(1)),
            Command::PreviousConsole => self.console(ui::ConsoleOp::Cycle(-1)),
            Command::ToggleSideBySide => self.apply(Action::ToggleSideBySide),
            Command::ToggleUi => self.apply(Action::ToggleUi),
            Command::FullScreen => self.apply(Action::ToggleFullScreen),
            Command::FormatFile => self.format_file(None),
            Command::Save => self.save_edit(),
            Command::MoveTool | Command::EditTool => {
                let edit = command == Command::EditTool;
                self.ui.pen.on = false;
                self.apply(Action::SetPrefs(crate::prefs::Prefs { edit, ..self.ui.prefs.clone() }));
            }
            Command::DrawTool => {
                self.ui.pen.on = true;
                self.request_redraw();
            }
            Command::NextOccurrence | Command::AllOccurrences | Command::CaretAbove | Command::CaretBelow => {
                self.caret_command(command)
            }
            Command::ToggleComment
            | Command::MoveLinesUp
            | Command::MoveLinesDown
            | Command::DuplicateLinesUp
            | Command::DuplicateLinesDown
            | Command::DeleteLines => self.line_command(command),
            Command::GoToDefinition => self.go_to_definition(),
            Command::OpenFolder => self.pick_folder(),
            Command::CloseFolder if self.ui.tabs.front().is_some() => {
                self.tab_op(crate::file_tabs::TabOp::Close(self.ui.tabs.front().unwrap_or_default()))
            }
            Command::NextFolder | Command::PreviousFolder if !self.ui.tabs.list.is_empty() => {
                self.tab_op(crate::file_tabs::TabOp::Cycle(if command == Command::NextFolder { 1 } else { -1 }))
            }
            Command::CloseFolder => self.close_folder(self.active, false),
            Command::NextFolder => self.cycle(1),
            Command::PreviousFolder => self.cycle(-1),
            Command::Rescan => self.rescan(),
            Command::ShowAll => self.frame_every_folder(),
            Command::GoToSelection => self.frame_selection(),
            Command::ZoomToParent => self.zoom_to_parent(),
            Command::ZoomIn => self.zoom_center(1.25),
            Command::ZoomOut => self.zoom_center(0.8),
            Command::PanLeft => self.pan(160.0, 0.0),
            Command::PanRight => self.pan(-160.0, 0.0),
            Command::PanUp => self.pan(0.0, 160.0),
            Command::PanDown => self.pan(0.0, -160.0),
        }
        self.request_redraw();
    }

    fn page_chord(&mut self, k: &crate::webview::PageKey) {
        let chord = Chord::new(&k.key, k.ctrl, k.shift, k.alt);
        match self.ui.keys.command(&chord).map(Command::info) {
            Some(info) if info.scope != Scope::Canvas && info.command.reachable_from_a_page() => {
                if matches!(
                    info.command,
                    Command::Palette
                        | Command::GoToFile
                        | Command::GoToLine
                        | Command::GoToSymbol
                        | Command::GoToWorkspaceSymbol
                        | Command::SearchInFiles
                ) {
                    self.webviews.focus_app();
                }
                self.run_command(info.command);
            }
            Some(_) => {}
            None => {}
        }
    }

    fn keys_changed(&mut self) {
        self.ui.keys = Keymap::new(&self.ui.key_file);
        crate::keys::save(&self.ui.key_file);
        self.request_redraw();
    }

    fn zoom_to_parent(&mut self) {
        let Some(page) = self.pages.get(self.active) else { return };
        let PageState::Ready(r) = &page.state else { return };
        let node = page.selected.or(page.hover).unwrap_or(0);
        let parent = r.layout.nodes.get(node).and_then(|n| n.parent).map(|p| p as usize).unwrap_or(0);
        if let Some(p) = self.pages.get_mut(self.active) {
            p.selected = Some(parent);
        }
        self.frame_node(parent);
    }

    fn apply(&mut self, action: Action) {
        if !matches!(action, Action::HoverPath(_) | Action::DragWindow | Action::Minimize | Action::CloseWindow) {
            self.session_dirty = true;
        }
        match action {
            Action::Tree(op) => self.tree_op(op),
            Action::SwitchTab(i) => {
                self.ui.tabs.set_front(None);
                self.show_folder(i);
            }
            Action::Tabs(op) => self.tab_op(op),
            Action::Web(op) => self.web_op(op),
            Action::CloseTab(i) => self.close_folder(i, false),
            Action::OpenFolder => self.pick_folder(),
            Action::OpenRecent(path) => self.open_recent(path),
            Action::Rescan => self.rescan(),
            Action::Fit => self.frame_every_folder(),
            Action::ZoomBy(f) => self.zoom_center(f),
            Action::ClearDoodles => {
                for i in self.shown() {
                    if let Some(page) = self.pages.get_mut(i) {
                        page.doodles.clear();
                    }
                }
                self.request_redraw();
            }
            Action::FrameSelection => self.frame_selection(),
            Action::FlyToSite(site) => {
                if !self.site_in_tab(site) {
                    self.frame_site(site);
                }
            }
            Action::FlyToChange(path) if self.path_in_tab(&path) => {}
            Action::FlyToChange(path) => self.fly_to_change(&path),
            Action::MinimapTo { y, left } => {
                let (area, vp, s) = (self.clear(), self.viewport(), self.scale());
                if let Some(page) = self.pages.get_mut(self.active) {
                    let z = page.camera.zoom;
                    page.target = None;
                    page.camera.center[1] = y - (area.y + area.h * 0.5 - vp[1] * 0.5) / z;
                    if let Some(left) = left {
                        page.camera.center[0] = left - (area.x + 24.0 * s - vp[0] * 0.5) / z;
                    }
                    self.request_redraw();
                }
            }
            Action::OpenMedia(path) => {
                if crate::media::kind(&path).is_some() {
                    self.reveal_file(&path);
                } else {
                    self.open_preview(&path);
                }
            }
            Action::Preview(rel) => {
                if let Some(file) = self.pages.get(self.active).map(|p| p.root.join(&rel)) {
                    self.toggle_preview(&file);
                }
            }
            Action::PreviewSelected => match self.current_file() {
                Some(file) if crate::markdown::is_markdown(&file) => {
                    self.open_preview(&file);
                }
                _ => self.ext.notice(ext::Level::Info, "markdown", "Select a Markdown file first.".to_string()),
            },
            Action::ShowSource(path) => self.reveal_file(&path),
            Action::OpenIgnored(rel) => {
                if let Some(file) = self.pages.get(self.active).map(|p| p.root.join(&rel)) {
                    if !file.is_dir() {
                        self.reveal_file(&file);
                    } else if let Err(why) = crate::files::reveal(&file) {
                        self.ext.notice(ext::Level::Warn, "files", format!("It could not be shown: {why}."));
                    }
                }
            }
            Action::OpenExternally(path) => crate::update::open_page(&path.to_string_lossy()),
            Action::FlyToPath(path) if self.path_in_tab(&path) => {}
            Action::FocusDiff(path, _) if self.path_in_tab(&path) => {}
            Action::FocusDiff(path, side) => self.focus_change(path, side),
            Action::FlyToPath(path) => {
                if let Some(file) = self.pages.get(self.active).map(|p| p.root.join(&path)) {
                    self.open_media(&file);
                }
                let node = self
                    .pages
                    .get(self.active)
                    .and_then(|p| p.ready())
                    .and_then(|r| r.layout.node_for_path(&r.repo, &path));
                if let Some(n) = node {
                    if let Some(p) = self.pages.get_mut(self.active) {
                        p.selected = Some(n);
                    }
                    self.frame_node(n);
                }
            }
            Action::HoverPath(path) => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    let node = page.ready().and_then(|r| r.layout.node_for_path(&r.repo, &path));
                    if node != page.hover {
                        page.hover = node;
                        page.hover_cell = None;
                        self.request_redraw();
                    }
                }
            }
            Action::ToggleTreeOpen(path) => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    if !page.tree_open.remove(&path) {
                        page.tree_open.insert(path);
                    }
                    if let Some(r) = page.ready_mut() {
                        r.tree_dirty = true;
                    }
                    self.request_redraw();
                }
            }
            Action::ToggleTreeOpenDeep(path) => self.toggle_tree_deep(&path),
            Action::ToggleHidden(path) => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    if !page.filter.hidden.remove(&path) {
                        page.filter.hidden.insert(path);
                    }
                    self.relayout();
                }
            }
            Action::ToggleCollapsed(path) => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    let chain: Vec<String> = page
                        .ready()
                        .map(|r| {
                            let node = r.layout.dir_node.get(&path).copied();
                            r.layout
                                .dir_node
                                .iter()
                                .filter(|(_, n)| Some(**n) == node)
                                .map(|(p, _)| p.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    let was = chain.iter().any(|p| page.filter.collapsed.contains(p));
                    if was {
                        for p in &chain {
                            page.filter.collapsed.remove(p);
                        }
                    } else {
                        page.filter.collapsed.insert(path);
                    }
                    self.relayout();
                }
            }
            Action::CollapseAll => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    let top: Vec<String> = page
                        .ready()
                        .map(|r| r.repo.tree.dirs.iter().map(|d| d.rel_path.clone()).collect())
                        .unwrap_or_default();
                    page.filter.collapsed = top.into_iter().collect();
                    self.relayout();
                    self.frame_all();
                }
            }
            Action::ExpandAll => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.filter.collapsed.clear();
                    self.relayout();
                    self.frame_all();
                }
            }
            Action::ShowAll => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.filter.hidden.clear();
                    self.relayout();
                }
            }
            Action::RemoveSymbol(i) => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    if i < page.selections.len() {
                        page.selections.remove(i);
                        page.curves_dirty = true;
                        if page.selections.is_empty() {
                            page.only_connected = false;
                        }
                        self.relayout();
                    }
                }
            }
            Action::ClearSymbols => self.clear_symbols(),
            Action::SetOnlyConnected(on) => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.only_connected = on;
                    self.relayout();
                    if self.pages.get(self.active).is_some_and(|p| p.selections.is_empty()) {
                        self.frame_all();
                    } else {
                        self.frame_selection();
                    }
                }
            }
            Action::Search(query) => self.run_search(query),
            Action::SearchPanel(op) => self.search_op(op),
            Action::DragWindow => {
                if let Some(g) = &self.gfx {
                    let _ = g.window.drag_window();
                }
            }
            Action::RestartIntoNewBuild => self.restart_into_new_build(),
            Action::ReloadWindow => self.reload_window(),
            Action::ToggleFullScreen => {
                if let Some(g) = &self.gfx {
                    let full = g.window.fullscreen().is_none();
                    g.window.set_fullscreen(full.then_some(winit::window::Fullscreen::Borderless(None)));
                    self.ui.full_screen = full;
                }
            }
            Action::ToggleMaximize => {
                if let Some(g) = &self.gfx {
                    match (quiet_window(), g.window.current_monitor()) {
                        (true, Some(screen)) => {
                            g.window.set_outer_position(screen.position());
                            let _ = g.window.request_inner_size(screen.size());
                        }
                        _ => g.window.set_maximized(!g.window.is_maximized()),
                    }
                }
            }
            Action::Minimize => {
                if let Some(g) = &self.gfx {
                    g.window.set_minimized(true);
                }
            }
            Action::CloseWindow => self.exit_requested = true,
            Action::FormatFile(rel) => self.format_file(rel),
            Action::RailsChanged => {
                self.session_dirty = true;
                self.request_redraw();
            }
            Action::Console(op) => self.console(op),
            Action::Show(panel) => {
                self.ui.show(panel);
                self.request_redraw();
            }
            Action::HistoryOnly(name) => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.history.toggle_only(&name);
                }
                self.ui.show(Panel::History);
                self.session_dirty = true;
                self.request_redraw();
            }
            Action::HistorySelect(hash) => {
                if !self.ui.cards.contains(&Panel::History) {
                    return;
                }
                let found = self.pages.get_mut(self.active).and_then(|page| {
                    let at = page.history.index_of(&hash)?;
                    page.history.scroll_to = Some(at);
                    page.history.selected = Some(hash.clone());
                    Some(page.history.commits[at].commit())
                });
                if found.is_some() {
                    self.apply(Action::ShowCommit(found));
                }
                self.request_redraw();
            }
            Action::RebaseFrom(hash) => {
                let Some(page) = self.pages.get_mut(self.active) else { return };
                match crate::git::rebase_range(&page.root, &hash) {
                    Some(crate::git::RebaseRange { base, commits })
                        if !commits.is_empty() && commits.len() <= crate::rebase::MOST =>
                    {
                        page.rebase = Some(crate::rebase::Plan::new(base, commits));
                        self.ui.show(Panel::Rebase);
                    }
                    Some(range) if range.commits.is_empty() => {
                        let text = "There is no commit to rebase from there.";
                        self.ext.notice(ext::Level::Info, "Source Control", text);
                    }
                    Some(_) => {
                        let text = format!("That is more than {} commits: choose a later commit.", crate::rebase::MOST);
                        self.ext.notice(ext::Level::Info, "Source Control", text);
                    }
                    None => {
                        let text =
                            "Only a commit that your branch grew from, and that is not a merge, can start a rebase.";
                        self.ext.notice(ext::Level::Info, "Source Control", text);
                    }
                }
                self.request_redraw();
            }
            Action::RebaseCancel => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.rebase = None;
                }
                self.ui.close_panel(&Panel::Rebase);
                self.request_redraw();
            }
            Action::RebaseStart => {
                use crate::git::{Change, GitOp};
                let Some(page) = self.pages.get(self.active) else { return };
                let Some(plan) = page.rebase.as_ref() else { return };
                let dirty = page.git.as_ref().is_some_and(|g| g.changes.iter().any(|c| c.change != Change::Untracked))
                    || self.unsaved().iter().any(|(i, _)| *i == self.active);
                let op = GitOp::InteractiveRebase { base: plan.base.clone(), todo: plan.todo(), stash: dirty };
                if dirty {
                    let text = "You have changes that are not committed. They are put aside in a stash first (see Stashes in Source Control): pop it when the rebase is done.";
                    let title = "Stash your changes and rebase?".to_string();
                    return self.apply(Action::GitConfirm {
                        op,
                        title,
                        text: text.to_string(),
                        button: "Stash and rebase",
                        danger: false,
                    });
                }
                self.run_git(self.active, op);
            }
            Action::HistoryHide(name) => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.history.toggle_hidden(&name);
                }
                self.request_redraw();
            }
            Action::Settings(tab) => {
                self.ui.settings.show(Some(tab));
                self.request_redraw();
            }
            Action::SaveFile => self.save_edit(),
            Action::RunCommand(id, title) => {
                self.ext.run_command(&id, &title);
                self.request_redraw();
            }
            Action::Versions(op) => self.versions_op(op),
            Action::Answered(about, answer) => self.answered(about, answer),
            Action::TrustFolders => self.trust_from_status(),
            Action::ShowChurn => self.show_churn(),
            Action::FollowAgain => self.follow_again(),
            Action::Share(op) => self.share_op(op),
            Action::Workspace(op) => self.workspace_op(op),
            Action::Agent(op) => self.agent_op(op),
            Action::Plan(op) => self.plan_op(op),
            Action::Account(op) => self.account_op(op),
            Action::ToggleUi => {
                self.ui.bare = !self.ui.bare;
                if self.ui.bare {
                    let key = self.ui.keys.label(Command::ToggleUi);
                    let text =
                        format!("The interface is hidden. {key}, or a right click on the canvas, brings it back.");
                    self.ext.notice(ext::Level::Info, "Canvas", text);
                }
                self.request_redraw();
            }
            Action::Commands => self.run_command(Command::Palette),
            Action::RevealInFiles(path) => {
                self.ui.bare = false;
                self.ui.show(Panel::Files);
                if let Some(page) = self.pages.get_mut(self.active) {
                    let node = page.ready().and_then(|r| r.layout.node_for_path(&r.repo, &path));
                    page.selected = node.or(page.selected);
                }
                self.ui.explorer_reveal = Some(path);
                self.request_redraw();
            }
            Action::Git(op) => {
                use crate::git::{Back, GitOp, Part};
                let page = self.pages.get(self.active);
                let back = |only: Option<&str>| page.map(|page| page.discarded(only)).unwrap_or_default();
                let lost = match &op {
                    GitOp::Discard(path) => Some(("Discard the changes of this file?", back(Some(path)))),
                    GitOp::Part { path, what: Part::Discard, .. } => {
                        Some(("Discard this change?", vec![(path.clone(), Back::Lines)]))
                    }
                    GitOp::DiscardAll => Some(("Discard every change?", back(None))),
                    _ => None,
                };
                let Some((title, files)) = lost else { return self.run_git(self.active, op) };
                let Some(text) = crate::git::what_is_lost(&files) else {
                    let text = match page.is_some_and(|page| page.git.is_none()) {
                        true => "This folder is not in a git repository, so there is nothing to discard.",
                        false => "There is nothing to discard here: what is new and all of it staged stays as it is.",
                    };
                    return self.ext.notice(ext::Level::Info, "Source Control", text);
                };
                let files = files.into_iter().map(|(path, _)| path).collect();
                let Some(folder) = self.pages.get(self.active).map(|page| page.root.clone()) else { return };
                let mut ask = ui::Ask::new(ui::Asked::Git { folder, op }, title, text)
                    .choice("Discard", ui::ChoiceLook::Danger, ui::Answer::Yes)
                    .choice("Cancel", ui::ChoiceLook::Plain, ui::Answer::Cancel);
                ask.items = files;
                self.ui.ask = Some(ask);
                self.request_redraw();
            }
            Action::GitConfirm { op, title, text, button, danger } => {
                let Some(folder) = self.pages.get(self.active).map(|page| page.root.clone()) else { return };
                let look = if danger { ui::ChoiceLook::Danger } else { ui::ChoiceLook::Main };
                let mut ask = ui::Ask::new(ui::Asked::Git { folder, op }, &title, text)
                    .choice(button, look, ui::Answer::Yes)
                    .choice("Cancel", ui::ChoiceLook::Plain, ui::Answer::Cancel);
                ask.danger = danger;
                self.ui.ask = Some(ask);
                self.request_redraw();
            }
            Action::GitName(what) => {
                let Some(folder) = self.pages.get(self.active).map(|page| page.root.clone()) else { return };
                let (title, button) = (what.title(), what.button());
                let mut ask = ui::Ask::new(
                    ui::Asked::GitNamed { folder, what: what.clone(), name: String::new() },
                    &title,
                    String::new(),
                )
                .choice(button, ui::ChoiceLook::Main, ui::Answer::Yes)
                .choice("Cancel", ui::ChoiceLook::Plain, ui::Answer::Cancel);
                ask.danger = false;
                ask.field = Some(what.hint());
                if let ui::NameFor::RenameBranch { from } = &what {
                    ask.typed = from.clone();
                }
                self.ui.ask = Some(ask);
                self.request_redraw();
            }
            Action::WriteCommitMessage => {
                let settings = self.ui.commit_ai.clone();
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.write_message(settings);
                }
                self.request_redraw();
            }
            Action::AcceptCompletion(index) => self.accept_completion(index),
            Action::CheckUpdates => {
                self.updater.check_now();
                self.request_redraw();
            }
            Action::InstallUpdate => {
                if self.updater.install() {
                    self.ext.notice(ext::Level::Info, "Hawk Canvas", "downloading the new version…");
                } else if let Some(release) = &self.updater.offer {
                    crate::update::open_page(&release.page);
                }
                self.request_redraw();
            }
            Action::SetPrefs(prefs) => {
                crate::prefs::save(&prefs);
                let versions = prefs.check_versions != self.ui.prefs.check_versions;
                let prereleases = prefs.version_prereleases != self.ui.prefs.version_prereleases;
                self.webviews.set_follow(prefs.follow_chat);
                self.updater.set_enabled(prefs.check_updates);
                if !prefs.edit {
                    for page in &mut self.pages {
                        page.editing = None;
                    }
                    self.completion = None;
                }
                let numbered = prefs.line_numbers != self.ui.prefs.line_numbers || prefs.wrap != self.ui.prefs.wrap;
                if prefs.codex != self.ui.prefs.codex {
                    self.agents.follow_codex(prefs.codex);
                    let (level, text) = match (prefs.codex, crate::codex::home()) {
                        (true, Some(home)) => (ext::Level::Info, format!("Codex now shows on the canvas: every session, where it reads and edits. Its sessions are read from {}.", home.join("sessions").display())),
                        (true, None) => (ext::Level::Warn, "Codex cannot be followed: the folder of its sessions is not known (set CODEX_HOME).".to_string()),
                        (false, _) => (ext::Level::Info, "Codex no longer tells the canvas what it does.".to_string()),
                    };
                    self.ext.notice(level, "Assistants", text);
                }
                let skipped =
                    (&prefs.skip_dirs, &prefs.skip_files) != (&self.ui.prefs.skip_dirs, &self.ui.prefs.skip_files);
                if (prefs.share_relay, &prefs.relay) != (self.ui.prefs.share_relay, &self.ui.prefs.relay) {
                    self.ui.share.through_relay = prefs.share_relay;
                    self.ui.share.relay = prefs.relay.clone();
                }
                self.ui.prefs = prefs;
                if skipped {
                    crate::page::never_read(self.ui.prefs.skip_dirs.clone(), self.ui.prefs.skip_files.clone());
                    let (s, vp) = (self.scale(), self.viewport());
                    for page in self.pages.iter_mut().filter(|page| page.ready().is_some() && !page.only) {
                        page.restore_camera = page.portable_camera(s, vp);
                        page.framed = false;
                        page.start_scan();
                    }
                }
                if let (true, Some(g)) = (numbered, self.gfx.as_mut()) {
                    canvas_core::layout::set_line_numbers(self.ui.prefs.line_numbers);
                    canvas_core::layout::set_wrap(self.ui.prefs.wrap);
                    for page in &mut self.pages {
                        g.renderer.text.drop_page(page.id);
                        page.relayout(&g.renderer, &g.device, &self.ui.filters);
                    }
                }
                if versions {
                    self.versions_due = self.pages.iter().map(|p| p.id).collect();
                    for path in std::mem::take(&mut self.manifests).into_keys() {
                        self.ext.set_own_decorations(&path.to_string_lossy(), "versions", Vec::new());
                    }
                }
                if prereleases && !versions {
                    self.show_versions();
                }
                self.request_redraw();
            }
            Action::SetCommitAi(settings) => {
                crate::commit_ai::save(&settings);
                self.ui.commit_ai = settings;
            }
            Action::RefreshGit => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.refresh_git();
                }
            }
            Action::Find(op) => self.find(op),
            Action::Back => self.travel(true),
            Action::Forward => self.travel(false),
            Action::SetDiff(view) => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.set_diff(view);
                }
                self.request_redraw();
            }
            Action::ShowCommit(commit) => {
                let Some(shown) = self.pages.get(self.active).map(|page| page.showing.is_some()) else { return };
                if !shown {
                    self.commit_from = self.place_now();
                }
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.show_commit(commit);
                }
                self.request_redraw();
            }
            Action::ShowDeleted { path, staged } => self.show_deleted(&path, staged),
            Action::ClassesLens(on) => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.set_classes(on);
                }
                self.request_redraw();
            }
            Action::SetOnlyChanged(on) => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.only_changed = on;
                }
                self.relayout();
                self.frame_all();
            }
            Action::SetChangedAround { folders, neighbours } => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.changed_folders = folders;
                    page.changed_neighbours = neighbours;
                    if page.only_changed {
                        self.relayout();
                        self.frame_all();
                    }
                }
            }
            Action::SetTheme(key) => {
                self.ui.theme.outside = outside_theme(&self.ext, &key);
                self.ui.theme.set_base(&key);
                self.theme_changed();
            }
            Action::SetColor(key, color) => {
                self.ui.theme.set_color(key, color);
                self.theme_changed();
            }
            Action::ResetColors => {
                self.ui.theme.colors.clear();
                self.theme_changed();
            }
            Action::SaveTheme(name) => match crate::themes::save_mine(&name, &self.ui.theme.resolve()) {
                Ok(key) => {
                    self.ui.settings.forget_mine();
                    self.ui.theme.colors.clear();
                    self.apply(Action::SetTheme(key));
                    self.ext.notice(ext::Level::Info, "Themes", format!("Saved as {}.", name.trim()));
                }
                Err(why) => self.ext.notice(ext::Level::Error, "Themes", why),
            },
            Action::DeleteTheme(key) => {
                if let Err(why) = crate::themes::delete_mine(&key) {
                    self.ext.notice(ext::Level::Error, "Themes", why);
                }
                self.ui.settings.forget_mine();
                if self.ui.theme.theme == key {
                    let colors = self.ui.theme.resolve();
                    let (dark, light) = (canvas_render::theme::PRESETS[0].key, "daylight");
                    self.apply(Action::SetTheme(if colors.is_light() { light } else { dark }.to_string()));
                }
            }
            Action::ToggleSideBySide => {
                self.ui.single = !self.ui.single;
                self.request_redraw();
            }
            Action::SetIconTheme(id) => {
                self.ui.theme.icons = id;
                self.theme_dirty = true;
                self.request_redraw();
            }
            Action::File(op) => self.file_op(op),
            Action::ResetKey(command) => {
                self.ui.key_file.reset(command);
                self.keys_changed();
            }
            Action::UnbindKey(command) => {
                self.ui.key_file.unbind(command);
                self.keys_changed();
            }
            Action::InstallVsix => {
                let mut dialog = rfd::FileDialog::new()
                    .set_title("Install an extension from a .vsix file")
                    .add_filter("VS Code extension", &["vsix"]);
                if let Some(g) = &self.gfx {
                    dialog = dialog.set_parent(&g.window);
                }
                if let Some(file) = dialog.pick_file() {
                    self.ext.install_vsix(file);
                }
                self.request_redraw();
            }
            Action::DepsChanged => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.curves_dirty = true;
                }
                self.request_redraw();
            }
            Action::Arrange(on) => {
                if let (Some(g), Some(page)) = (self.gfx.as_ref(), self.pages.get_mut(self.active)) {
                    page.set_arranged(on, &g.renderer, &g.device, &self.ui.filters);
                }
                self.request_redraw();
            }
            Action::FiltersChanged => {
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.curves_dirty = true;
                    if page.only_connected {
                        self.relayout();
                    }
                }
                self.request_redraw();
            }
        }
    }

    fn script_click(&mut self, at: [f32; 2]) {
        self.cursor = at;
        self.focus_folder_at(self.cursor);
        if !self.over_ui(self.cursor) {
            self.on_canvas_click(self.cursor);
        }
        self.update_hover();
    }

    fn run_script(&mut self) -> bool {
        let shown = self.window_shown();
        let Some(script) = self.script.as_mut() else { return false };
        let busy = self.pages.get(self.active).is_some_and(|p| p.is_loading() || p.target.is_some() || !p.framed);
        if shown && (busy || !self.ui_events.is_empty()) {
            self.request_redraw();
            return true;
        }
        let Some(step) = script.next(Instant::now()) else {
            let more = !script.is_done();
            if !more {
                self.script = None;
            }
            return more;
        };
        log::info!("script: {step:?}");
        match step {
            Step::Wait(_) => {}
            Step::Fit => self.apply(Action::Fit),
            Step::Frames => {
                let (frames, slowest) =
                    (std::mem::take(&mut self.frames_drawn), std::mem::take(&mut self.slowest_frame));
                static REPORTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let report = REPORTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                log::info!(
                    "frames: {frames} since the last frames step, the slowest {slowest:.1} ms (report {report})"
                );
            }
            Step::Locate => self.apply(Action::FrameSelection),
            Step::Goto(path) => self.apply(Action::FlyToPath(path)),
            Step::Search(text) => {
                self.search_in_files(Some(text));
                self.ui.search.focus = false;
            }
            Step::SearchOption(arg) => self.search_option(&arg),
            Step::Select(name) => {
                let sym = self
                    .pages
                    .get(self.active)
                    .and_then(|p| p.ready())
                    .and_then(|r| r.repo.symbols.defs(&name).first().copied());
                match sym {
                    Some(sym) => self.select_symbol(sym, None, false),
                    None => log::warn!("script: no symbol named '{name}'"),
                }
            }
            Step::Left(which) => match which.as_str() {
                "files" => self.ui.show(Panel::Files),
                "search" => self.ui.show(Panel::Search),
                "help" => self.ui.show(Panel::Help),
                "extensions" => self.ui.show(Panel::Extensions),
                "problems" => self.ui.show(Panel::Problems),
                "changes" => self.ui.show(Panel::Changes),
                "settings" => self.ui.settings.show(None),
                "settings:close" => self.ui.settings.open = false,
                id if id.starts_with("settings:") => match ui::SettingsTab::from_key(&id[9..]) {
                    Some(tab) => self.ui.settings.show(Some(tab)),
                    None => self.ui.settings.search(&id[9..]),
                },
                id if id.contains('.') => {
                    self.ui.extension = id.to_string();
                    self.ui.show(Panel::Extension);
                }
                _ => self.ui.close(Side::Left),
            },
            Step::Install(id) => match id.split_once('.') {
                Some((namespace, name)) => self.ext.install(namespace, name),
                None => log::warn!("script: install needs publisher.name, got '{id}'"),
            },
            Step::ExtSearch(text) => {
                self.ui.show(Panel::Extensions);
                self.ext.query = text;
                self.ext.search();
            }
            Step::Ext(arg) => {
                let mut words = arg.split_whitespace();
                let first = words.next().unwrap_or_default();
                let tab = match first.split_once('.') {
                    Some((namespace, name)) => {
                        self.ext.open_details(namespace, name);
                        self.ui.extension = first.to_lowercase();
                        self.ui.show(Panel::Extension);
                        words.next()
                    }
                    None => Some(first),
                };
                match tab.map(|word| (word, ext::details::Tab::from_word(word))) {
                    Some((_, Some(tab))) => self.ui.extension_tab = tab,
                    Some((word, None)) => log::warn!("script: ext knows no tab '{word}'"),
                    None => self.ui.extension_tab = ext::details::Tab::Details,
                }
            }
            Step::Format(path) => self.format_file(Some(path)),
            Step::Command(id) => self.ext.run_command(&id, &id),
            Step::Lens(arg) => self.script_lens(&arg),
            Step::Versions(arg) => self.script_versions(&arg),
            Step::Tree(arg) => self.script_tree(&arg),
            Step::Web(arg) => self.script_web(&arg),
            Step::Answer(choice) => {
                let asked = self.ui.ask.as_ref().and_then(|ask| {
                    let said = ask.choices.iter().find(|(label, ..)| label.eq_ignore_ascii_case(&choice))?;
                    let mut about = ask.about.clone();
                    if let ui::Asked::GitNamed { name, .. } | ui::Asked::WebAddress { name, .. } = &mut about {
                        *name = ask.typed.clone();
                    }
                    Some((about, said.2))
                });
                match asked {
                    Some((about, answer)) => {
                        self.ui.ask = None;
                        self.answered(about, answer);
                    }
                    None if self.ext.answer_with(&choice) => {}
                    None => log::warn!("script: nothing offers '{choice}'"),
                }
            }
            Step::OnlyChanged(on) => self.apply(Action::SetOnlyChanged(on)),
            Step::ChangedAround(what) => {
                let (mut folders, mut neighbours) =
                    self.pages.get(self.active).map_or((false, false), |p| (p.changed_folders, p.changed_neighbours));
                match what.split_once(' ') {
                    Some(("folders", on)) => folders = on.trim() == "on",
                    Some(("neighbours", on)) => neighbours = on.trim() == "on",
                    _ => log::warn!("script: changed needs on|off|folders on|off|neighbours on|off"),
                }
                self.apply(Action::SetChangedAround { folders, neighbours });
            }
            Step::History(what) => {
                let (verb, arg) = what.split_once(' ').unwrap_or((what.as_str(), ""));
                let mode = match arg.trim() {
                    "message" => Some(crate::history::Mode::Message),
                    "author" => Some(crate::history::Mode::Author),
                    "hash" => Some(crate::history::Mode::Hash),
                    "file" => Some(crate::history::Mode::File),
                    _ => None,
                };
                match (verb, self.pages.get_mut(self.active)) {
                    ("search", Some(page)) => {
                        page.history.draft = arg.to_string();
                        page.history.typed();
                    }
                    ("mode", Some(page)) if mode.is_some() => page.history.set_mode(mode.unwrap_or_default()),
                    _ => log::warn!("script: history needs search <text> or mode message|author|hash|file"),
                }
                self.request_redraw();
            }
            Step::Rebase(what) => {
                let (verb, rest) = what.split_once(' ').unwrap_or((what.as_str(), ""));
                let (row, rest) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
                let row = row.parse::<usize>().unwrap_or(0).saturating_sub(1);
                let plan = self.pages.get_mut(self.active).and_then(|page| page.rebase.as_mut());
                match (verb, plan) {
                    ("action", Some(plan)) => match crate::rebase::Verb::from_word(rest.trim()) {
                        Some(pick) => plan.set(row, pick),
                        None => log::warn!("script: rebase action needs pick, reword, squash, fixup or drop"),
                    },
                    ("reword", Some(plan)) if row < plan.entries.len() => {
                        plan.entries[row].pick = crate::rebase::Verb::Reword;
                        plan.entries[row].message = rest.to_string();
                    }
                    _ => log::warn!("script: rebase needs action <row> <word> or reword <row> <message>, and a plan"),
                }
                self.request_redraw();
            }
            Step::Edit(what) => {
                let mut parts = what.split_whitespace();
                let rel = parts.next().unwrap_or_default().to_string();
                let line = parts.next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(1).saturating_sub(1);
                let col = parts.next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(1).saturating_sub(1);
                let started = self.pages.get_mut(self.active).is_some_and(|page| {
                    let ok = page.begin_edit(&rel);
                    if let (true, Some(e)) = (ok, page.editor_mut()) {
                        e.move_to(crate::editor::Pos::new(line, col), false);
                    }
                    ok
                });
                if started {
                    self.keep_caret_visible();
                } else {
                    log::warn!("script: cannot edit '{rel}'");
                }
            }
            Step::Type(text) if self.ui.ask.as_ref().is_some_and(|ask| ask.field.is_some()) => {
                if let Some(ask) = self.ui.ask.as_mut() {
                    ask.typed.push_str(&text);
                }
                self.request_redraw();
            }
            Step::Type(text) => {
                if let Some(e) = self.pages.get_mut(self.active).and_then(|p| p.editor_mut()) {
                    e.insert(&text);
                }
                self.after_edit();
                self.update_completion();
                self.ask_completion();
            }
            Step::Typed(text) => {
                let options = self.editor_options();
                if let Some(e) = self.pages.get_mut(self.active).and_then(|p| p.editor_mut()) {
                    e.options = options;
                    for c in text.chars() {
                        e.type_text(&c.to_string());
                    }
                }
                self.after_edit();
            }
            Step::Key(name)
                if self.completion.is_some() && matches!(name.as_str(), "up" | "down" | "enter" | "tab" | "escape") =>
            {
                let (count, selected) = self.completion.as_ref().map_or((1, 0), |c| (c.items.len(), c.selected));
                match name.as_str() {
                    "down" => self.completion.as_mut().unwrap().selected = (selected + 1) % count,
                    "up" => self.completion.as_mut().unwrap().selected = (selected + count - 1) % count,
                    "escape" => self.completion = None,
                    _ => self.accept_completion(selected),
                }
                self.request_redraw();
            }
            Step::Key(name) => {
                let mut save = false;
                if let Some(page) = self.pages.get_mut(self.active) {
                    if name == "escape" {
                        if !page.editor_mut().is_some_and(|e| e.single()) {
                            page.editing = None;
                        }
                    } else if name == "save" {
                        save = true;
                    } else if let (rows, Some(e)) = (page.edited_wrap(), page.editor_mut()) {
                        let rows = rows.as_deref();
                        match name.as_str() {
                            "enter" => e.newline(),
                            "backspace" => e.backspace(),
                            "delete" => e.delete(),
                            "tab" => e.tab(),
                            "outdent" => e.outdent(),
                            "select-all" => e.select_all(),
                            "left" => e.left(false),
                            "right" => e.right(false),
                            "up" => e.vertical_in(-1, false, rows),
                            "down" => e.vertical_in(1, false, rows),
                            "home" => e.home(false),
                            "end" => e.end(false),
                            "undo" => {
                                e.undo();
                            }
                            "redo" => {
                                e.redo();
                            }
                            other => log::warn!("script: unknown key '{other}'"),
                        }
                    }
                }
                if save {
                    self.save_edit();
                } else {
                    self.after_edit();
                }
            }
            Step::Caret(line, col) => {
                let Some(editor) = self.pages.get_mut(self.active).and_then(|page| page.editor_mut()) else {
                    log::warn!("script: no file is being edited");
                    return true;
                };
                editor.toggle_caret(crate::editor::Pos::new(line.saturating_sub(1), col.saturating_sub(1)));
                log::info!("editing with {} carets", editor.caret_count());
                self.completion = None;
                self.request_redraw();
            }
            Step::Press(keys) => {
                let chord = Chord::parse(&keys);
                let plain = chord.as_ref().and_then(|chord| egui::Key::from_name(&chord.label()));
                match (chord.as_ref().and_then(|chord| self.ui.keys.command(chord)), plain) {
                    (Some(command), _) => self.run_command(command),
                    (None, Some(key)) => {
                        let press = |pressed| egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        };
                        self.ui_events.extend([vec![press(true)], vec![press(false)]]);
                    }
                    (None, None) => log::warn!("script: no command is on the keys '{keys}'"),
                }
            }
            Step::Git(what) => {
                use crate::git::GitOp;
                let (verb, arg) = what.split_once(' ').unwrap_or((what.as_str(), ""));
                let op = match verb {
                    "stage" if arg.is_empty() => Some(GitOp::StageAll),
                    "stage" => Some(GitOp::Stage(arg.to_string())),
                    "unstage" if arg.is_empty() => Some(GitOp::UnstageAll),
                    "unstage" => Some(GitOp::Unstage(arg.to_string())),
                    "commit" if !arg.is_empty() => Some(GitOp::commit(arg)),
                    "discard" if arg.is_empty() => Some(GitOp::DiscardAll),
                    "discard" => Some(GitOp::Discard(arg.to_string())),
                    "pull" => Some(GitOp::Pull),
                    _ => None,
                };
                match op {
                    Some(op) => self.apply(Action::Git(op)),
                    None => log::warn!("script: git needs stage|unstage|discard [path], commit <message> or pull"),
                }
            }
            Step::Right(which) => match which.as_str() {
                "symbols" => self.ui.show(Panel::Symbols),
                "deps" => self.ui.show(Panel::Deps),
                key if !key.is_empty() && key != "none" => {
                    let items = self.ext.rail_items();
                    let found = items.iter().find(|w| w.view == key || w.extension == key).map(|w| w.view.clone());
                    let open = self.ext.webviews.iter().find(|w| w.key == key || w.extension == key);
                    match found.or(open.map(|w| w.key.clone())) {
                        Some(k) => {
                            self.ui.show(Panel::of_rail(k));
                        }
                        None => log::warn!("script: no webview '{key}'"),
                    }
                }
                _ => self.ui.close(Side::Right),
            },
            Step::CollapseAll => self.apply(Action::CollapseAll),
            Step::ExpandAll => self.apply(Action::ExpandAll),
            Step::Connected(on) => self.apply(Action::SetOnlyConnected(on)),
            Step::Deps(arg) => {
                let (what, on) = arg.split_once(' ').unwrap_or((arg.as_str(), "on"));
                match what {
                    "all" => self.ui.deps.all = on == "on",
                    "cycles" => self.ui.deps.cycles = on == "on",
                    "selected" => self.ui.deps.selected = on == "on",
                    "arrange" => self.apply(Action::Arrange(on == "on")),
                    "order" => {
                        let folder = if on == "on" { "" } else { on };
                        let page = self.pages.get(self.active);
                        if let Some((r, order)) = page.and_then(|p| Some((p.ready()?, p.filter.order.as_deref()?))) {
                            let said: Vec<String> = order
                                .arranged(&r.repo, folder)
                                .into_iter()
                                .map(|(name, layer)| format!("{name} {layer}"))
                                .collect();
                            log::info!("script: deps order of '{folder}': {}", said.join(", "));
                            let against = r.deps.edges.iter().filter(|e| order.against(e)).count();
                            log::info!("script: deps {against} edges go against the order");
                        } else {
                            log::warn!("script: deps order needs the folder arranged");
                        }
                    }
                    "report" => {
                        if let Some(page) = self.pages.get(self.active) {
                            let ((drawn, total), marks) = (page.dep_edges, page.dep_marks.len());
                            let bundled = if page.dep_zoom.is_some() { "bundled" } else { "one by one" };
                            log::info!("script: deps {drawn} of {total} edges drawn, {bundled}, {marks} counts");
                        }
                    }
                    _ => log::warn!("script: deps all|selected on|off, not '{arg}'"),
                }
                self.apply(Action::DepsChanged);
            }
            Step::Tab(n) => self.show_folder(n.saturating_sub(1)),
            Step::FileTab(what) => self.tab_step(&what),
            Step::Folders => {
                self.ui.show(Panel::Files);
                self.ui.open_folder_menu = true;
            }
            Step::Zoom(f) => self.apply(Action::ZoomBy(f)),
            Step::Quick(text) => self.ui.quick = Some(QuickOpen { query: text, focus: true, ..Default::default() }),
            Step::Updates => self.apply(Action::CheckUpdates),
            Step::Focus(what) => match what.as_str() {
                "page" => self.webviews.focus_page(),
                _ => self.webviews.focus_app(),
            },
            Step::Open(path) => {
                let given = PathBuf::from(&path);
                let file = match self.pages.get(self.active) {
                    Some(page) if given.is_relative() => page.root.join(given),
                    _ => given,
                };
                self.apply(Action::OpenMedia(file));
            }
            Step::Resize(w, h) => {
                if let Some(g) = &self.gfx {
                    let least =
                        LogicalSize::new(MIN_WINDOW[0], MIN_WINDOW[1]).to_physical::<u32>(g.window.scale_factor());
                    let size = winit::dpi::PhysicalSize::new(w.max(least.width), h.max(least.height));
                    let _ = g.window.request_inner_size(size);
                }
            }
            Step::Palette(text) => {
                self.ui.quick = Some(QuickOpen { query: format!(">{text}"), focus: true, ..Default::default() })
            }
            Step::Maximize => self.apply(Action::ToggleMaximize),
            Step::Ui(what) => {
                let mut parts = what.split_whitespace();
                let gesture = parts.next().unwrap_or_default().to_string();
                let numbers: Vec<f32> = parts.filter_map(|n| n.parse().ok()).collect();
                let at = |i: usize| egui::pos2(numbers[i], numbers[i + 1]);
                let press = |pos, button, pressed| egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                let (left, right) = (egui::PointerButton::Primary, egui::PointerButton::Secondary);
                let frames: Vec<Vec<egui::Event>> = match (gesture.as_str(), numbers.len()) {
                    ("move", 2) => vec![vec![egui::Event::PointerMoved(at(0))]],
                    ("down", 2) => vec![vec![egui::Event::PointerMoved(at(0))], vec![press(at(0), left, true)]],
                    ("up", 2) => vec![vec![egui::Event::PointerMoved(at(0))], vec![press(at(0), left, false)]],
                    ("click", 2) | ("right", 2) => {
                        let button = if gesture == "click" { left } else { right };
                        vec![
                            vec![egui::Event::PointerMoved(at(0))],
                            vec![press(at(0), button, true)],
                            vec![press(at(0), button, false)],
                        ]
                    }
                    ("drag", 4) => {
                        let (from, to) = (at(0), at(2));
                        let mut frames = vec![vec![egui::Event::PointerMoved(from)], vec![press(from, left, true)]];
                        frames.extend((1..=8).map(|i| vec![egui::Event::PointerMoved(from.lerp(to, i as f32 / 8.0))]));
                        frames.push(vec![press(to, left, false)]);
                        frames
                    }
                    _ => {
                        log::warn!("script: ui needs move|down|up|click|right <x> <y> or drag <x> <y> <x> <y>");
                        Vec::new()
                    }
                };
                self.ui_events.extend(frames);
            }
            Step::Files(what) => self.files_step(&what),
            Step::Preview(path) => self.apply(Action::Preview(path)),
            Step::Page(script) => self.webviews.run(&script),
            Step::Back => self.travel(true),
            Step::Forward => self.travel(false),
            Step::Menu(x, y) => self.card_menu([x, y]),
            Step::Minimize(on) => {
                if let Some(g) = &self.gfx {
                    g.window.set_minimized(on);
                }
            }
            Step::Interface => {
                self.ui.card_menu = None;
                self.apply(Action::ToggleUi);
            }
            Step::Delete(path) => self.apply(Action::File(FileOp::Delete(path))),
            Step::Account(what) => match what.as_str() {
                "signin" => self.account_op(ui::AccountOp::SignIn),
                "cancel" => self.account_op(ui::AccountOp::Cancel),
                "sync" => self.account_op(ui::AccountOp::SyncNow),
                "signout" => self.account_op(ui::AccountOp::SignOut),
                "menu" => self.ui.account.menu = !self.ui.account.menu,
                other => log::warn!("script: account needs signin|cancel|sync|signout|menu, not '{other}'"),
            },
            Step::Console(said) => {
                let id = self.console_at_hand();
                match self.ui.console.tab_mut(id).and_then(|tab| tab.term.as_mut()) {
                    Some(term) => term.send(format!("{said}\r").as_bytes()),
                    None => log::warn!("script: the console has no shell to type '{said}' into"),
                }
            }
            Step::Term(what) => self.term_step(&what),
            Step::Rename(path) => {
                let name = path.rsplit('/').next().unwrap_or(&path).to_string();
                self.ui.naming = Some(ui::Naming { kind: ui::NamingKind::Rename, path, text: name, focus: true });
                self.request_redraw();
            }
            Step::Ignored(path) => self.apply(Action::OpenIgnored(path)),
            Step::Part(asked) => {
                let mut words = asked.split_whitespace();
                let what = match words.next() {
                    Some("stage") => Some(crate::git::Part::Stage),
                    Some("unstage") => Some(crate::git::Part::Unstage),
                    _ => None,
                };
                let (path, line) = (words.next(), words.next().and_then(|line| line.parse::<u32>().ok()));
                match (what, path, line) {
                    (Some(what), Some(path), Some(line)) => {
                        let line = line.saturating_sub(1);
                        self.apply(Action::Git(crate::git::GitOp::Part { path: path.to_string(), line, what }))
                    }
                    _ => log::warn!("script: part needs stage|unstage, a path and a line"),
                }
            }
            Step::Share(asked) => {
                let (verb, rest) = asked.split_once(' ').unwrap_or((asked.as_str(), ""));
                let named = |me: &App, name: &str| {
                    let session = me.sharing.session.as_ref()?;
                    session.people.iter().find(|person| person.name.eq_ignore_ascii_case(name.trim())).map(|p| p.id)
                };
                let op = match verb {
                    "start" => {
                        self.ui.share.guests_write = rest.trim() == "writers";
                        Some(ui::ShareOp::Start)
                    }
                    "offer" => Some(ui::ShareOp::Offer),
                    "stop" => Some(ui::ShareOp::Stop),
                    "relay" => {
                        self.ui.share.relay = rest.trim().to_string();
                        self.ui.share.through_relay = !rest.trim().is_empty();
                        Some(ui::ShareOp::Changed)
                    }
                    "enter" => {
                        self.ui.share.typed = rest.trim().to_string();
                        Some(ui::ShareOp::Enter)
                    }
                    "join" => {
                        let mut words = rest.split_whitespace();
                        self.ui.share.typed = words.next().unwrap_or_default().to_string();
                        if let Some(name) = words.next() {
                            self.ui.share.name = name.to_string();
                        }
                        Some(ui::ShareOp::Join)
                    }
                    "panel" => {
                        self.ui.share.open = rest.trim() != "close";
                        None
                    }
                    "follow" => named(self, rest).map(|id| ui::ShareOp::Follow(Some(id))),
                    "unfollow" => Some(ui::ShareOp::Follow(None)),
                    "writer" => named(self, rest).map(|id| ui::ShareOp::SetWriter(id, true)),
                    "reader" => named(self, rest).map(|id| ui::ShareOp::SetWriter(id, false)),
                    _ => None,
                };
                match op {
                    Some(op) => self.share_op(op),
                    None if verb == "panel" => {}
                    None => log::warn!("script: share needs start [writers], offer, stop, relay [<address>], join <invitation> [name], enter <invitation>, follow|writer|reader <name>, unfollow or panel"),
                }
            }
            Step::Agent(said) => match serde_json::from_str::<serde_json::Value>(&said) {
                Ok(mut event) => {
                    let root = self.pages.get(self.active).map(|page| page.root.clone());
                    if let (Some(path), Some(root)) = (event.get_mut("path"), root) {
                        if let Some(rel) = path.as_str().filter(|rel| Path::new(rel).is_relative()) {
                            *path = serde_json::Value::String(root.join(rel).to_string_lossy().into_owned());
                        }
                    }
                    self.agents.hear(&event);
                    self.request_redraw();
                }
                Err(_) => match self.agents.list.iter().find(|agent| {
                    agent.name().eq_ignore_ascii_case(said.trim()) || agent.role.eq_ignore_ascii_case(said.trim())
                }) {
                    Some(agent) => {
                        let key = agent.key.clone();
                        self.agent_op(ui::AgentOp::Follow(Some(key)));
                    }
                    None => log::warn!("script: agent needs the JSON of an event, or the name of one to follow"),
                },
            },
            Step::Workspace(asked) => {
                let (verb, rest) = asked.split_once(' ').unwrap_or((asked.as_str(), ""));
                let path = PathBuf::from(rest.trim());
                let op = match verb {
                    "put" => Some(ui::WorkspaceOp::Put(path)),
                    "off" => Some(ui::WorkspaceOp::TakeOff(path)),
                    "forget" => Some(ui::WorkspaceOp::Forget(path)),
                    "all" => Some(ui::WorkspaceOp::PutAll),
                    _ => None,
                };
                match op {
                    Some(op) => self.workspace_op(op),
                    None => log::warn!("script: workspace needs put|off|forget <folder>, or all"),
                }
            }
            Step::Theme(named) if named.starts_with("save ") => self.apply(Action::SaveTheme(named[5..].to_string())),
            Step::Theme(named) => {
                let own = canvas_render::theme::PRESETS.iter().map(|p| (p.key.to_string(), p.name.to_string()));
                let theirs = self.ext.color_themes().map(|theme| (theme.key.clone(), theme.label.clone()));
                let mine = crate::themes::mine().into_iter().map(|m| (m.key, m.name));
                let found = own
                    .chain(theirs)
                    .chain(mine)
                    .find(|(key, name)| *key == named || name.eq_ignore_ascii_case(&named));
                match found {
                    Some((key, _)) => self.apply(Action::SetTheme(key)),
                    None => log::warn!("script: no theme named '{named}'"),
                }
            }
            Step::Commit(which) => {
                let graph =
                    self.pages.get(self.active).and_then(|page| page.git.as_ref()).map(|git| git.graph.as_slice());
                let found = match (which.trim().parse::<usize>(), graph) {
                    (Ok(nth), Some(graph)) => graph.get(nth),
                    (Err(_), Some(graph)) => graph.iter().find(|node| node.commit.hash.starts_with(which.trim())),
                    _ => None,
                };
                let commit = found.map(|node| node.commit.clone());
                if commit.is_none() && which.trim() != "off" {
                    log::warn!("script: commit needs off, the place of a commit in the graph or the start of its hash");
                }
                self.apply(Action::ShowCommit(commit));
            }
            Step::Diff(what) => {
                let mut view = self.pages.get(self.active).map(|page| page.diff).unwrap_or_default();
                match what.split_once(' ').unwrap_or((what.as_str(), "")) {
                    ("on", _) => view.on = true,
                    ("off", _) => view.on = false,
                    ("fold", _) => view.fold = true,
                    ("unfold", _) => view.fold = false,
                    ("split", _) => view.split = true,
                    ("together", _) => view.split = false,
                    ("around", lines) => view.around = lines.trim().parse().unwrap_or(view.around),
                    ("all", _) => view.side = crate::page::DiffSide::All,
                    ("staged", _) => view.side = crate::page::DiffSide::Staged,
                    ("unstaged", _) => view.side = crate::page::DiffSide::Unstaged,
                    _ => log::warn!(
                        "script: diff needs on|off|split|together|fold|unfold|around <lines>|all|staged|unstaged"
                    ),
                }
                self.apply(Action::SetDiff(view));
            }
            Step::Tool(which) => match which.as_str() {
                "draw" | "rub" => self.ui.pen = crate::doodle::Pen { on: true, rubbing: which == "rub", ..self.ui.pen },
                "clear" => self.apply(Action::ClearDoodles),
                which => match which.split_once(' ') {
                    Some(("colour", nth)) => self.ui.pen.colour = nth.parse().unwrap_or(0).min(5),
                    Some(("width", nth)) => self.ui.pen.width = nth.parse().unwrap_or(0).min(2),
                    _ => {
                        let edit = which == "edit";
                        self.ui.pen.on = false;
                        self.apply(Action::SetPrefs(crate::prefs::Prefs { edit, ..self.ui.prefs.clone() }));
                    }
                },
            },
            Step::Touch(what) => {
                let (rel, text) = what.split_once(' ').unwrap_or((what.as_str(), ""));
                let file = self.pages.get(self.active).map(|page| page.root.join(rel));
                let written = file.as_ref().map(|file| {
                    if let Some(parent) = file.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    use std::io::Write as _;
                    let line = format!("{}\n", text.replace("\\n", "\n"));
                    let mut opened = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
                    opened.write_all(line.as_bytes())
                });
                if !matches!(written, Some(Ok(()))) {
                    log::warn!("script: cannot append to '{rel}'");
                }
                self.last_input = Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or(self.last_input);
            }
            Step::Rewrite(what) => {
                let (rel, text) = what.split_once(' ').unwrap_or((what.as_str(), ""));
                let file = self.pages.get(self.active).map(|page| page.root.join(rel));
                let text = text.replace("\\n", "\n");
                let mut body: Vec<u8> = Vec::new();
                let mut rest = text.as_str();
                while let Some(at) = rest.find("\\x") {
                    body.extend_from_slice(&rest.as_bytes()[..at]);
                    let byte = rest.get(at + 2..at + 4).and_then(|hex| u8::from_str_radix(hex, 16).ok());
                    body.push(byte.unwrap_or(b'?'));
                    rest = rest.get(at + 4..).unwrap_or("");
                }
                body.extend_from_slice(rest.as_bytes());
                body.push(b'\n');
                if file.is_none_or(|file| std::fs::write(file, body).is_err()) {
                    log::warn!("script: cannot rewrite '{rel}'");
                }
                self.last_input = Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or(self.last_input);
            }
            Step::Remove(rel) => {
                let file = self.pages.get(self.active).map(|page| page.root.join(&rel));
                if file.is_none_or(|file| std::fs::remove_file(file).is_err()) {
                    log::warn!("script: cannot remove '{rel}'");
                }
                self.last_input = Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or(self.last_input);
            }
            Step::Renamed(what) => {
                let root = self.pages.get(self.active).map(|page| page.root.clone());
                let moved = match (root, what.split_once(' ')) {
                    (Some(root), Some((from, to))) => std::fs::rename(root.join(from), root.join(to.trim())).is_ok(),
                    _ => false,
                };
                if !moved {
                    log::warn!("script: cannot rename '{what}'");
                }
                self.last_input = Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or(self.last_input);
            }
            Step::Drop(path) => self.drop_file(PathBuf::from(path)),
            Step::Mark(name) => {
                let name: String =
                    name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
                let folder = session::data_dir().join("marks");
                if name.is_empty()
                    || std::fs::create_dir_all(&folder).and_then(|_| std::fs::write(folder.join(&name), "")).is_err()
                {
                    log::warn!("script: the mark '{name}' could not be left");
                }
            }
            Step::Move(what) => {
                let mut parts = what.split_whitespace();
                let panel = parts.next().and_then(|name| {
                    let view = self.ext.rail_items().into_iter().find(|w| w.view == name || w.extension == name);
                    view.map(|w| Panel::of_rail(w.view)).or_else(|| Panel::from_key(name))
                });
                let place = parts.next();
                let side = match place {
                    Some("left") => Some(Side::Left),
                    Some("right") => Some(Side::Right),
                    _ => None,
                };
                let before = parts.next().map(|name| {
                    let view = self.ext.rail_items().into_iter().find(|w| w.view == name || w.extension == name);
                    view.map_or_else(|| name.to_string(), |w| Panel::of_rail(w.view).key())
                });
                match (panel, side, place) {
                    (Some(panel), Some(side), _) => self.ui.request_move(panel, side, before),
                    (Some(panel), None, Some("console")) => self.ui.request_console_tab(panel),
                    _ => log::warn!("script: move needs <panel> left|right [panel to sit before], or <panel> console"),
                }
            }
            Step::Find(what) => {
                let (verb, text) = what.split_once(' ').unwrap_or((what.as_str(), ""));
                match verb {
                    "next" => self.find(ui::FindOp::Next),
                    "previous" => self.find(ui::FindOp::Previous),
                    "replace" | "replace-all" => {
                        self.ui.find_kept.with = text.to_string();
                        self.find(if verb == "replace" { ui::FindOp::Replace } else { ui::FindOp::ReplaceAll });
                    }
                    "close" => self.find(ui::FindOp::Close),
                    _ => {
                        self.find(ui::FindOp::Open);
                        if let Some(find) = self.ui.find.as_mut() {
                            find.query = what.clone();
                            find.focus = false;
                        }
                        self.find(ui::FindOp::Changed);
                    }
                }
            }
            Step::FindFiles(text) => {
                self.find(ui::FindOp::Open);
                self.find(ui::FindOp::Mode(ui::FindIn::Files));
                if let Some(find) = self.ui.find.as_mut() {
                    find.query = text.clone();
                    find.focus = false;
                }
                self.find(ui::FindOp::Changed);
                let count = self.ui.find.as_ref().map_or(0, |find| find.count);
                log::info!("script: find-files {text:?} found {count}");
            }
            Step::FindOption(what) => {
                let (name, state) = what.split_once(' ').unwrap_or((what.as_str(), "on"));
                let kept = &mut self.ui.find_kept;
                let flag = match name {
                    "case" => Some(&mut kept.options.case),
                    "word" => Some(&mut kept.options.word),
                    "regex" => Some(&mut kept.options.regex),
                    "preserve" => Some(&mut kept.preserve),
                    _ => None,
                };
                match flag {
                    Some(flag) => {
                        *flag = state != "off";
                        self.find(ui::FindOp::Changed);
                    }
                    None => log::warn!("script: find-option case|word|regex|preserve on|off"),
                }
            }
            Step::Drag(from, to) if self.ui.pen.on => {
                self.focus_folder_at(from);
                for nth in 0..=24 {
                    let along = nth as f32 / 24.0;
                    self.cursor = [from[0] + (to[0] - from[0]) * along, from[1] + (to[1] - from[1]) * along];
                    self.ink(self.cursor, nth == 0);
                }
            }
            Step::Drag(from, to) => {
                self.cursor = from;
                let select = self.code_under(from).filter(|_| self.ui.prefs.edit);
                match select {
                    Some(rel) => {
                        self.cursor = to;
                        self.drag_select(&rel, from, true);
                    }
                    None => self.pan(to[0] - from[0], to[1] - from[1]),
                }
            }
            Step::Hover(what) => {
                let parts: Vec<&str> = what.split_whitespace().collect();
                let numbers: Vec<f32> = parts.iter().filter_map(|n| n.parse().ok()).collect();
                let at = match (parts.as_slice(), numbers.as_slice()) {
                    ([_, _], [x, y]) => Some([*x, *y]),
                    ([rel, _, _], [line, col]) => self.point_at_cell(rel, *line as usize, *col as usize),
                    _ => None,
                };
                match at {
                    Some(at) => {
                        self.cursor = at;
                        self.update_hover();
                    }
                    None => log::warn!("script: hover needs <x> <y>, or <path> <line> <column> of a card"),
                }
            }
            Step::ClickCell(rel, line, col) => match self.point_at_cell(&rel, line, col) {
                Some(at) => self.script_click(at),
                None => log::warn!("script: no card {rel} to click in"),
            },
            Step::Click(x, y) => self.script_click([x, y]),
            Step::Where => {
                let (s, vp) = (self.scale(), self.viewport());
                match self.pages.get(self.active).and_then(|page| page.portable_camera(s, vp)) {
                    Some(seen) => log::info!(
                        "script: the middle of the canvas shows ({:.0}, {:.0}) at zoom {:.3}",
                        seen.center[0],
                        seen.center[1],
                        seen.zoom
                    ),
                    None => log::warn!("script: no canvas is shown yet"),
                }
            }
            Step::Colours(arg) => self.script_colours(&arg),
            Step::Blame(arg) => self.script_blame(&arg),
            Step::Colour(arg) => match arg.split_once(' ') {
                _ if arg == "reset" => ui::settings_ask_reset(&mut self.ui, &self.ext),
                Some((key, hex)) => {
                    let field = canvas_render::theme::FIELDS.iter().find(|f| f.key == key);
                    match (field, canvas_render::theme::parse_hex(hex)) {
                        (Some(field), Some(color)) => self.apply(Action::SetColor(field.key, color)),
                        _ => log::warn!("script: colour wants a colour's key and #rrggbb, not '{arg}'"),
                    }
                }
                None => log::warn!("script: colour wants a colour's key and #rrggbb, or reset"),
            },
            Step::Bars(rel) => self.script_bars(&rel),
            Step::Count => match self.pages.get(self.active).and_then(|page| Some((page, page.ready()?))) {
                Some((page, r)) => {
                    let cards = r.layout.file_node.iter().filter(|&&n| n != canvas_core::layout::NONE).count();
                    log::info!("script: {} files on the canvas, {} cards", r.repo.files.len(), cards);
                    let whole = canvas_core::Layout::build_filtered(&r.repo, &page.layout_filter(&self.ui.filters));
                    let mut wrong = r.layout.differences(&whole);
                    if r.repo.symbols.tidied() != canvas_core::SymbolIndex::build(&r.repo.files) {
                        wrong.push("the symbol index".into());
                    }
                    let (mut mine, mut built) = (r.deps.clone(), canvas_core::deps::analyze(&r.repo));
                    (mine.ms, built.ms) = (0, 0);
                    if mine != built {
                        wrong.push("the dependencies".into());
                    }
                    let arranged = page.arranged.then(|| canvas_core::Order::build(&r.repo, &built));
                    if page.filter.order.as_deref() != arranged.as_ref() || r.layout.order != page.filter.order {
                        wrong.push("the order of the folders".into());
                    }
                    match wrong.is_empty() {
                        true => log::info!("script: the layout, the symbol index and the dependencies are what building them again gives"),
                        false => log::warn!("script: not what building again gives: {}", wrong.join("; ")),
                    }
                }
                None => log::warn!("script: no canvas is shown yet"),
            },
            Step::Trust => self.apply(Action::TrustFolders),
            Step::Plan(said) => self.script_plan(&said),
            Step::Churn => self.script_churn(),
            Step::Quit => self.exit_requested = true,
        }
        self.request_redraw();
        true
    }

    fn startup_asks(&mut self) {
        if self.ui.ask.is_some() || !FIRST_FRAME.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if let Some(file) = self.crash_file.take() {
            let ask = ui::Ask::new(
                ui::Asked::Crashed { file },
                "Hawk Canvas closed unexpectedly last time.",
                "What went wrong was written to a file. Opening it shows it as a card on the canvas.".to_string(),
            )
            .choice("Open the file", ui::ChoiceLook::Main, ui::Answer::Yes)
            .choice("Dismiss", ui::ChoiceLook::Plain, ui::Answer::Other);
            self.ui.ask = Some(ui::Ask { danger: false, ..ask });
            self.request_redraw();
        } else if std::mem::take(&mut self.defaults_due) {
            let defaults = self.ext.defaults_wanted();
            if defaults.is_empty() {
                return;
            }
            let ask = ui::Ask::new(
                ui::Asked::Defaults,
                "Install the extensions Hawk Canvas comes with?",
                "They come from Open VSX, at the version and with the checksum this version of Hawk Canvas names. Each runs code with your permissions. They can also be installed later from the Extensions panel.".to_string(),
            )
            .choice("Install them", ui::ChoiceLook::Main, ui::Answer::Yes)
            .choice("Not now", ui::ChoiceLook::Plain, ui::Answer::Other);
            self.ui.ask = Some(ui::Ask { items: defaults.iter().map(|p| p.line()).collect(), danger: false, ..ask });
            self.request_redraw();
        }
    }

    fn poll_background(&mut self) -> bool {
        let mut busy = self.zoom_rest.is_some();
        if self.long_line_waits {
            busy = true;
            if self.camera_seen.is_some_and(|(.., at)| at.elapsed() >= LONG_LINE_STILL) {
                self.long_line_waits = false;
                self.request_redraw();
            }
        }
        match self.ui.console.poll() {
            Some(Ok(())) => self.ext.notice(ext::Level::Info, "Console", "Git is installed: the console has bash now."),
            Some(Err(why)) => {
                self.ui.console.failed = Some(why.clone());
                self.ext.notice(ext::Level::Warn, "Console", why);
            }
            None => {}
        }
        if std::mem::take(&mut self.ui.console.printed) {
            self.request_redraw();
        }
        self.console_cards();
        self.startup_asks();
        self.take_edit_analysis();
        if let Some((_, at)) = self.zoom_rest.filter(|(since, _)| since.elapsed() > Duration::from_millis(180)) {
            self.zoom_rest = None;
            let vp = self.viewport();
            if let Some(page) = self.pages.get_mut(self.active).filter(|page| page.target.is_none()) {
                page.target = page.camera.rested(at, vp, LINE_H);
            }
            self.request_redraw();
        }
        let mut changed = false;
        if self.symbols_stale.is_some_and(|t| t.elapsed() > Duration::from_millis(700)) {
            self.symbols_stale = None;
            for page in &mut self.pages {
                if let PageState::Ready(r) = &mut page.state {
                    if !page.editors.is_empty() {
                        let typed = r.repo.reindex_symbols().into_iter().filter(|&index| {
                            let rel = &r.repo.files[index].rel_path;
                            page.editors.contains_key(rel) && !page.diffs.contains_key(rel)
                        });
                        let typed: std::collections::BTreeSet<u32> = typed.map(|index| index as u32).collect();
                        if !typed.is_empty() && r.deps.update_files(&r.repo, &typed) && page.arranged {
                            if let Some(g) = &self.gfx {
                                page.imports_typed(&typed, &g.gpu(), &self.ui.filters);
                            }
                        }
                    }
                }
            }
        }
        busy |= self.symbols_stale.is_some();
        busy |= self.poll_github();
        busy |= self.poll_copies();
        let due = take_due_edits(&mut self.unsent_edit, Duration::from_millis(250));
        if !due.is_empty() {
            for path in due {
                let text =
                    self.locate_file(&path).and_then(|(i, rel)| self.pages[i].editors.get(&rel).map(|e| e.text()));
                if let Some(text) = text {
                    self.ext.file_edited(&path, &text);
                }
                if let Some((i, _)) = self.locate_file(&path) {
                    self.pages[i].preview_unsaved();
                }
                self.refresh_preview();
            }
        }
        busy |= !self.unsent_edit.is_empty();
        if self.typed.is_some_and(|at| at.elapsed() > Duration::from_millis(700)) {
            self.typed = None;
            if self.ui.prefs.autosave {
                let mut unsaved = self.unsaved();
                unsaved.extend(self.share_unsaved());
                self.save_some(unsaved, false, true);
            }
        }
        busy |= self.typed.is_some();
        self.watch_own_build();
        busy |= self.poll_share();
        if !self.rescan_later.is_empty() {
            self.rescan_what_waited();
        }
        if !self.changed_under.is_empty() {
            self.settle_changed_under();
        }
        self.hot_exit_tick();
        busy |= self.poll_agents();
        self.poll_plan();
        if self.claude_offer_due.is_some_and(|due| due <= Instant::now()) {
            self.claude_offer_due = None;
            self.offer_claude();
            self.offer_codex();
        }
        let mut git_relayout = false;
        for (i, page) in self.pages.iter_mut().enumerate() {
            let done = page.poll_git_op();
            changed |= done;
            // The note under Commit is only seen for the folder in view; a branch switched from the
            // workspace list for another folder says how it went in a notice.
            if done && i != self.active {
                if let Some(crate::page::GitNote { ok, text, .. }) = &page.git_note {
                    let level = if *ok { ext::Level::Info } else { ext::Level::Warn };
                    self.ext.notice(level, "Source Control", format!("{}: {text}", page.title));
                }
            }
            if i == self.active && page.rebase.is_none() && self.ui.cards.contains(&Panel::Rebase) {
                self.ui.close_panel(&Panel::Rebase);
                changed = true;
            }
            for sym in std::mem::take(&mut page.want_exact) {
                if let Some((path, line, col)) = page.use_site(sym) {
                    self.ext.request_relations(&path, line, col, page.id, (sym.file, sym.index));
                }
            }
            if let Some((fine, said)) = page.git_said.take() {
                let level = if fine { ext::Level::Info } else { ext::Level::Warn };
                self.ext.notice(level, "Source Control", said);
            }
            changed |= page.poll_message();
            changed |= page.poll_commit();
            if page.poll_heads() {
                page.preview_unsaved();
                changed = true;
            }
            let shown = page.touched.len();
            page.touched.retain(|t| t.strength() > 0.0);
            changed |= shown != page.touched.len();
            busy |= !page.touched.is_empty();
            if page.poll_git() {
                changed = true;
                git_relayout |= i == self.active && page.only_changed;
            }
        }
        if git_relayout {
            self.relayout();
        }
        busy |= self.poll_search();
        if let Some(page) = self.pages.get_mut(self.active) {
            let selected = page.ready().and_then(|r| {
                let n = r.layout.nodes.get(page.selected?)?;
                matches!(n.kind, NodeKind::File(_)).then(|| n.rel_path.clone())
            });
            if page.ready().is_some() {
                page.want_timeline(selected);
            }
            changed |= page.poll_timeline();
        }
        let (blame_on, last_on) = (self.ui.prefs.blame_line, self.ui.prefs.last_change);
        for page in &mut self.pages {
            (page.show_blame, page.show_last_change) = (blame_on, last_on);
            changed |= page.poll_last_change();
            changed |= page.poll_blame();
        }
        if let Some(page) = self.pages.get_mut(self.active) {
            busy |= page.want_blame();
        }
        let cell = self
            .pages
            .get(self.active)
            .and_then(|p| p.hover_cell.filter(|_| Lod::for_zoom(p.camera.zoom) == Lod::Text));
        match (cell, &mut self.hover_probe) {
            (None, probe) => *probe = None,
            (Some(c), Some((at, since, asked))) if *at == c => {
                if !*asked && since.elapsed() > Duration::from_millis(350) {
                    *asked = true;
                    let place = self.pages.get(self.active).filter(|p| p.showing.is_none()).and_then(|p| {
                        let rel = &p.ready()?.repo.files.get(c.0 as usize)?.rel_path;
                        Some((p.root.join(rel), p.line_of(rel, c.1)?))
                    });
                    if let Some((path, line)) = place {
                        self.ext.request_hover(&path, line, c.2);
                    }
                }
                busy |= !*asked;
            }
            (Some(c), probe) => {
                *probe = Some((c, Instant::now(), false));
                busy = true;
            }
        }
        let folders: Vec<(PathBuf, bool)> =
            self.pages.iter().filter(|p| !p.is_waiting()).map(|p| (p.root.clone(), !p.only)).collect();
        self.watcher.set_folders(&folders);
        if let Some(batch) = self.watcher.poll() {
            self.web_changed(&batch.files);
            self.on_disk_changes_later(batch);
            changed = true;
        }
        let looked = self.disk_looks.answers();
        if !looked.is_empty() {
            self.take_in_disk_looks(looked);
            changed = true;
        }
        busy |= self.watcher.busy() || self.disk_looks.busy();
        self.watch_churn();
        busy |= self.settle_switches();
        busy |= self.change_when_diffed.is_some();
        let (folders, trusted) = self.host_folders();
        self.ext.set_folders(folders, trusted);
        let (events, ext_changed) = self.ext.poll();
        self.ask_trust();
        changed |= ext_changed;
        for event in events {
            match event {
                ext::Event::Write { path, text } => self.write_file(&path, &text),
                ext::Event::Reveal(path) => self.reveal_file(&path),
                ext::Event::GoTo { path, line, col, len, mark } => {
                    self.show_path(&path, Some(Spot { line, col, len, mark }))
                }
                ext::Event::Suggestions(found) => self.offer_code(found),
                ext::Event::Relations { page, of, found } => self.exact_relations(page, of, found),
                ext::Event::ExtraEdits { path, edits } => self.extra_edits(&path, edits),
                ext::Event::WebviewHtml { handle, html } => self.webviews.set_html(&handle, html),
                ext::Event::WebviewPost { handle, message } => self.webviews.post(&handle, &message),
                ext::Event::WebviewClosed(handle) => {
                    self.webviews.close(&handle);
                    for card in self.ui.cards.clone() {
                        let Panel::Webview(view) = &card else { continue };
                        if view.starts_with(ext::TABS) && self.ext.shown(view).is_none() {
                            let extension = &view[ext::TABS.len()..];
                            let other = self.ext.rail_items().into_iter().find(|item| item.extension == extension);
                            self.ui.close_panel(&card);
                            if let Some(item) = other {
                                self.ui.show(Panel::Webview(item.view));
                            }
                        }
                    }
                }
                ext::Event::ShowWebview(key) => {
                    self.ui.show(Panel::Webview(key));
                }
                ext::Event::ShowUses { path, line, col } => self.show_uses(&path, line, col),
            }
        }
        let mut roots: Vec<PathBuf> = self.pages.iter().map(|p| p.root.clone()).collect();
        roots.push(self.ext.extensions_dir().to_path_buf());
        if roots != self.webview_roots {
            self.webviews.set_roots(roots.clone());
            self.webview_roots = roots;
        }
        for (handle, message) in self.webviews.poll() {
            self.ext.webview_message(&handle, message);
        }
        for key in self.webviews.take_keys() {
            self.page_chord(&key);
        }
        for wheel in self.webviews.take_wheels() {
            let Some(place) = self.player_place().filter(|_| wheel.page == crate::media::PLAYER) else { continue };
            let turned = self.scale() * WHEEL_NOTCH / 100.0;
            let moved = [-wheel.moved[0] * turned, -wheel.moved[1] * turned];
            let at = [place.x + wheel.at[0] * self.scale(), place.y + wheel.at[1] * self.scale()];
            self.cursor = at;
            self.wheel(moved, at, wheel.ctrl, wheel.shift);
        }
        for link in self.webviews.take_links() {
            self.follow_link(link);
        }
        self.web_events();
        self.poll_updates();
        for id in std::mem::take(&mut self.versions_due) {
            self.read_dependencies(id);
            changed = true;
        }
        if self.versions.poll() {
            self.show_versions();
            changed = true;
        }
        let diffed = self.sync_diffs();
        self.change_when_diffed();
        if diffed {
            self.find_refresh(false);
            changed = true;
        }
        let trim = self.text_checked.elapsed() > Duration::from_secs(2);
        if trim {
            self.text_checked = Instant::now();
        }
        let idle = self.drag.is_none() && self.last_input.elapsed() > Duration::from_millis(400);
        let step = self.offload.text.step(&mut self.pages, crate::page::text_budget(), trim, idle);
        changed |= step.redraw;
        busy |= step.busy;
        if step.more {
            crate::ext::wake_ui();
        }
        self.dropped_checked();
        busy |= self.follow_now();
        if changed {
            self.request_redraw();
        }
        busy
    }

    fn poll_pages(&mut self) {
        let Some(g) = &mut self.gfx else { return };
        let mut changed = false;
        let mut made: Vec<(usize, String)> = Vec::new();
        for (index, page) in self.pages.iter_mut().enumerate() {
            if let Some(loaded) = page.poll() {
                let gpu = g.renderer.create_scene(&g.device, &loaded.repo.name, loaded.scene);
                g.renderer.text.drop_page(page.id);
                page.state = PageState::Ready(Box::new(Ready {
                    repo: loaded.repo,
                    deps: loaded.deps,
                    layout: loaded.layout,
                    gpu,
                    tokens: Default::default(),
                    load_ms: loaded.total_ms,
                    tree: Vec::new(),
                    tree_dirty: true,
                }));
                page.filter.order = loaded.order;
                if page.arranged != page.filter.order.is_some() {
                    page.set_arranged(page.arranged, &g.renderer, &g.device, &self.ui.filters);
                }
                let kept: Vec<String> = page.editors.keys().cloned().collect();
                for rel in &kept {
                    page.show_edit(rel, "kept", &g.gpu(), &self.ui.filters);
                }
                let there = |rel: &String| page.ready().is_some_and(|r| r.repo.file_index(rel).is_some());
                if page.editing.as_ref().is_some_and(|rel| !there(rel)) {
                    page.editing = None;
                }
                page.curves_dirty = true;
                changed = true;
                self.versions_due.push(page.id);
                made.extend(page.reveal.take().map(|rel| (index, rel)));
            }
        }
        if changed {
            g.window.request_redraw();
        }
        if self.frame_all_when_read && self.pages.iter().all(|page| !page.is_loading() && !page.is_waiting()) {
            self.frame_all_when_read = false;
            self.frame_every_folder();
        }
        let read = self
            .show_when_read
            .as_ref()
            .is_some_and(|(path, _)| self.locate_file(path).is_none_or(|(i, _)| self.pages[i].ready().is_some()));
        if let Some((path, at)) = self.show_when_read.take_if(|_| read) {
            self.open_media(&path);
            self.show_path(&path, at);
        }
        for (index, rel) in made {
            let lines = self.pages[index]
                .ready()
                .and_then(|r| Some(r.repo.files[r.repo.file_index(&rel)?].line_count() as u32))
                .unwrap_or(0);
            if lines > 0 {
                self.pages[index].touch(&rel, vec![(0, lines)]);
                self.follow_change(index, &rel, 0);
            }
        }
    }

    fn poll_updates(&mut self) {
        use crate::update::News;
        const UPDATE: &str = "Update and restart";
        const PAGE: &str = "Open the download page";
        match self.updater.poll() {
            Some(News::Available(release)) => {
                let text = format!("Version {} is available. This is {}.", release.version, crate::update::current());
                let first = if release.download.is_some() { UPDATE } else { PAGE };
                self.ext.ask("Hawk Canvas", text, &[first, "Later"], "update");
                self.request_redraw();
            }
            Some(News::Installed(program)) => {
                self.restart_as = Some(program);
                self.exit_requested = true;
            }
            Some(News::Failed(why)) => {
                self.ext.notice(ext::Level::Error, "Hawk Canvas", format!("the update was not installed: {why}"));
                self.request_redraw();
            }
            Some(News::UpToDate) => {
                let text = format!("version {} is the latest", crate::update::current());
                self.ext.notice(ext::Level::Info, "Hawk Canvas", text);
                self.request_redraw();
            }
            Some(News::CheckFailed(why)) => {
                self.ext.notice(ext::Level::Warn, "Hawk Canvas", format!("could not look for a new version: {why}"));
                self.request_redraw();
            }
            None => {}
        }
        for (about, choice) in self.ext.take_answers() {
            if let Some(about) = about.strip_prefix(churn_watch::ASKED) {
                self.churn_answered(about, &choice);
                continue;
            }
            if let Some(path) = about.strip_prefix(version_hints::INSTALL) {
                self.install_answered(path, &choice);
                continue;
            }
            if let Some(id) = about.strip_prefix("checker:") {
                match (choice.as_str(), id.split_once('.')) {
                    (INSTALL_IT, Some((namespace, name))) => self.ext.install(namespace, name),
                    (NEVER, _) => {
                        let mut prefs = self.ui.prefs.clone();
                        prefs.unwanted.push(id.to_string());
                        self.apply(Action::SetPrefs(prefs));
                    }
                    _ => {}
                }
                self.request_redraw();
                continue;
            }
            if about == assistants::CLAUDE_OFFER {
                self.claude_answered(&choice);
                continue;
            }
            if about == assistants::CODEX_OFFER {
                self.codex_answered(&choice);
                continue;
            }
            if about != "update" {
                continue;
            }
            match choice.as_str() {
                UPDATE if self.updater.install() => {
                    self.ext.notice(ext::Level::Info, "Hawk Canvas", "downloading the new version…");
                }
                PAGE => {
                    if let Some(release) = &self.updater.offer {
                        crate::update::open_page(&release.page);
                    }
                }
                _ => {}
            }
            self.request_redraw();
        }
    }

    fn describe(&self) -> (String, Option<(String, String)>) {
        let Some(page) = self.pages.get(self.active) else {
            return (
                format!(
                    "{}  ·  drop folders on the window  ·  each folder gets its own canvas",
                    self.ui.keys.hint("Open a folder", Command::OpenFolder)
                ),
                None,
            );
        };
        match &page.state {
            PageState::Waiting => (format!("{} has not been read yet", page.root.display()), None),
            PageState::Loading { .. } => (format!("Scanning {} …", page.root.display()), None),
            PageState::Failed(e) => (e.clone(), None),
            PageState::Ready(r) => {
                let overview = || format!("{}  ·  {} files", page.title, r.repo.files.len());
                if let Some(editor) = page.editor() {
                    let place = format!("Ln {}, Col {}", editor.caret.line + 1, editor.display_col(editor.caret) + 1);
                    return (format!("{}  ·  {place}", editor.rel_path), None);
                }
                let Some(n) = page.hover.or(page.selected).and_then(|i| r.layout.nodes.get(i)) else {
                    return (overview(), None);
                };
                let on_canvas = page.hover.is_some() && !self.over_ui(self.cursor) && self.drag.is_none();
                match n.kind {
                    NodeKind::File(fi) => {
                        let f = &r.repo.files[fi];
                        let lines = page.line_count(&f.rel_path).unwrap_or(f.line_count());
                        let lang = self.grammars.language(f).unwrap_or(f.lang.name());
                        let mut status = format!("{}  ·  {lines} lines  ·  {lang}", f.rel_path);
                        if let Some(note) = &f.note {
                            status.push_str(&format!("  ·  {note}"));
                        }
                        if let Some(what) = canvas_core::scan::media_kind(&f.rel_path) {
                            let how = if what == "picture" { "" } else { "  ·  click it to play it here" };
                            status = format!("{}  ·  {what}{how}", f.rel_path);
                        }
                        let sym = page.hover_cell.and_then(|(file, line, _)| r.repo.sym_at(file, line));
                        let in_file = |cell: (u32, u32, u32)| Some((page.line_of(&f.rel_path, cell.1)?, cell.2));
                        let problem =
                            page.hover_cell.filter(|_| on_canvas).and_then(in_file).and_then(|(line, col)| {
                                let key = ext::path_key(&page.root.join(&f.rel_path).to_string_lossy());
                                let found = self.ext.diagnostics.get(&key)?;
                                found.items.iter().filter(|d| d.covers(line, col)).min_by_key(|d| d.severity)
                            });
                        if let Some(d) = problem {
                            return (status, Some((d.title(), d.message.clone())));
                        }
                        let known = page.hover_cell.filter(|_| on_canvas).and_then(in_file).and_then(|(line, col)| {
                            let h = self.ext.hover.as_ref()?;
                            let here = h.line == line && h.col == col && !h.text.is_empty();
                            (here && h.path == page.root.join(&f.rel_path)).then(|| crate::ui::hover_text(&h.text))
                        });
                        if let Some(tip) = known {
                            return (status, Some(tip));
                        }
                        // The name and place of what is under the pointer are in the status bar; a box
                        // following the pointer over every line of code only got in the way.
                        if let Some(sym) = sym {
                            status = format!("{status}  ·  {} {}", r.repo.sym(sym).kind.badge(), r.repo.sym_name(sym));
                        }
                        (status, None)
                    }
                    NodeKind::Dir => {
                        let path = if n.rel_path.is_empty() { r.repo.name.clone() } else { n.rel_path.clone() };
                        let status = format!("{path}/  ·  {} files  ·  {} lines", n.files, n.lines);
                        let detail = if n.collapsed {
                            format!("{} files · collapsed, click + to expand", n.files)
                        } else {
                            format!("{} files · {} lines", n.files, n.lines)
                        };
                        (status, on_canvas.then(|| (format!("{}/", n.name), detail)))
                    }
                }
            }
        }
    }

    fn take_edit_analysis(&mut self) {
        if self.grammars.fresh() {
            self.request_redraw();
        }
        for done in self.analyser.take() {
            let Some(page) = self.pages.iter_mut().find(|page| page.id == done.page) else { continue };
            let PageState::Ready(r) = &mut page.state else { continue };
            let Some(g) = self.gfx.as_mut() else { continue };
            let Some(chunks) = r.repo.take_analysis(done.file, done.analysed) else { continue };
            r.tokens.forget_chunks(done.file, &chunks);
            g.renderer.text.drop_chunks(done.page, done.file as u32, &chunks);
            let gpu = g.gpu();
            r.gpu.blocks_changed(gpu.device, gpu.queue, &r.repo, &r.layout, done.file);
            self.symbols_stale.get_or_insert_with(Instant::now);
            self.request_redraw();
        }
    }

    fn paint_grammars(&mut self) {
        let changed = self.grammars.update(&self.ext, self.ui.prefs.grammars_everywhere);
        let painter = self.grammars.painter();
        let done = self.grammars.take();
        let Some(g) = self.gfx.as_mut() else { return };
        for page in &mut self.pages {
            let id = page.id;
            let PageState::Ready(r) = &mut page.state else { continue };
            if changed || (painter.is_some() && !r.tokens.has_painter()) {
                r.tokens.set_painter(painter.clone());
                g.renderer.text.drop_page(id);
                if r.unpaint() {
                    page.rebuild_scene(&g.renderer, &g.device);
                }
            }
        }
        for done in done {
            let Some(page) = self.pages.iter_mut().find(|page| page.id == done.page) else { continue };
            let PageState::Ready(r) = &mut page.state else { continue };
            if r.repo.files.get(done.file as usize).is_none_or(|file| file.serial() != done.serial) {
                continue;
            }
            let fresh = r.paint(done.file as usize, done.painted, &g.gpu());
            g.renderer.text.drop_chunks(done.page, done.file, &fresh);
        }
    }

    fn script_bars(&mut self, rel: &str) {
        let Some(r) = self.pages.get(self.active).and_then(|page| page.ready()) else { return };
        let Some(index) = r.repo.file_index(rel) else { return log::warn!("script: no file {rel}") };
        let f = &r.repo.files[index];
        let (from, blocks) = match &f.analysis.painted {
            Some(painted) => ("its grammar", &painted[..]),
            None => ("the app", &f.analysis.blocks[..]),
        };
        let kinds: Vec<String> = blocks.iter().take(8).map(|b| format!("{:?}", b.kind).to_lowercase()).collect();
        log::info!("script: bars of {rel} from {from}: {} blocks, {}", blocks.len(), kinds.join(" · "));
    }

    fn script_blame(&mut self, arg: &str) {
        let (rel, line) = match arg.rsplit_once(' ').map(|(rel, line)| (rel, line.parse::<usize>())) {
            Some((rel, Ok(line))) if line > 0 => (rel, line - 1),
            _ => return log::warn!("script: blame wants a path and a line"),
        };
        let Some(page) = self.pages.get_mut(self.active) else { return };
        match page.blame_now(rel, line) {
            Some(said) => log::info!("script: blame of {rel} line {}: {said}", line + 1),
            None => log::warn!("script: no blame of {rel} line {}", line + 1),
        }
    }

    fn script_colours(&mut self, arg: &str) {
        let (rel, line) = match arg.rsplit_once(' ').map(|(rel, line)| (rel, line.parse::<usize>())) {
            Some((rel, Ok(line))) if line > 0 => (rel, line - 1),
            _ => return log::warn!("script: colours wants a path and a line"),
        };
        let Some(r) = self.pages.get_mut(self.active).and_then(|page| page.ready_mut()) else { return };
        let Some(index) = r.repo.file_index(rel).filter(|&i| line < r.repo.files[i].line_count()) else {
            return log::warn!("script: no line {} in {rel}", line + 1);
        };
        let file = &r.repo.files[index];
        let tokens = r.tokens.chunk(index, file, line / canvas_core::CHUNK_LINES);
        let said: Vec<String> = tokens
            .line(line % canvas_core::CHUNK_LINES)
            .iter()
            .map(|t| format!("{} {}", format!("{:?}", t.kind).to_lowercase(), &file.text()[t.range()]))
            .collect();
        log::info!("script: colours of {rel} line {}: {}", line + 1, said.join(" · "));
    }

    fn ask_grammars(&mut self) {
        for page in &mut self.pages {
            let id = page.id;
            let PageState::Ready(r) = &mut page.state else { continue };
            for index in r.tokens.take_asked() {
                if let Some(file) = r.repo.files.get(index as usize) {
                    self.grammars.ask(id, index as usize, file, false);
                }
            }
        }
    }

    fn redraw(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        let Some(g) = self.gfx.as_mut() else { return };
        if g.window.is_minimized() == Some(true) || !can_show(g.window.inner_size()) {
            return;
        }
        if std::mem::take(&mut g.resized) {
            let t = Instant::now();
            g.surface.configure(&g.device, &g.config);
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            if ms > 40.0 {
                log::debug!("configuring the surface took {ms:.1} ms");
            }
        }
        let t_acquire = Instant::now();
        let acquired = g.surface.get_current_texture();
        let acquire_ms = t_acquire.elapsed().as_secs_f32() * 1000.0;
        if acquire_ms > 40.0 {
            log::debug!("acquiring the frame took {acquire_ms:.1} ms");
        }
        let frame = match acquired {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Timeout => {
                self.next_repaint = Some(Instant::now() + Duration::from_millis(16));
                return;
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                self.occluded = true;
                return;
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                g.surface.configure(&g.device, &g.config);
                g.window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                match g.instance.create_surface(g.window.clone()) {
                    Ok(surface) => g.surface = surface,
                    Err(e) => log::error!("recreate surface: {e}"),
                }
                g.surface.configure(&g.device, &g.config);
                g.window.request_redraw();
                return;
            }
            _ => {
                log::error!("surface validation error");
                return;
            }
        };
        self.occluded = false;
        self.frames_drawn += 1;
        let s = self.scale();
        let vp = self.viewport();

        self.ui.maximized = self.gfx.as_ref().is_some_and(|g| g.window.is_maximized());

        self.ui.completion = self.completion.as_ref().and_then(|offer| {
            let (tl, br) = self.caret_cell()?;
            Some(ui::CompletionView {
                at: egui::pos2(tl[0] / s, br[1] / s),
                items: match &offer.items {
                    Offered::Paths(items) => items
                        .iter()
                        .map(|c| ui::CompletionRow {
                            label: c.name.clone(),
                            detail: String::new(),
                            icon: ui::CompletionIcon::Path { is_dir: c.is_dir },
                        })
                        .collect(),
                    Offered::Code { items, .. } => items
                        .iter()
                        .map(|(_, item)| ui::CompletionRow {
                            label: item.label.clone(),
                            detail: item.detail.clone(),
                            icon: ui::CompletionIcon::Kind(item.kind.clone()),
                        })
                        .collect(),
                },
                selected: offer.selected,
            })
        });
        self.paint_grammars();
        self.share_view();
        self.agents_view();
        self.plan_view();
        self.know_folders();
        self.ui.workspace = self.workspace_rows();
        if self.ui.recent != self.recent {
            self.ui.recent = self.recent.clone();
        }
        let mut travelling = false;
        for page in &mut self.pages {
            if let Some(t) = page.target {
                if page.camera.approach(&t, dt) {
                    page.target = None;
                } else {
                    travelling = true;
                }
            }
        }
        self.follow_active_camera();
        if let Some(g) = self.gfx.as_ref() {
            self.pictures.begin_frame(&g.egui);
        }
        self.front_changed();
        self.place_pictures();
        self.place_card_button();
        self.place_doodles();
        self.place_web();
        let asked = self.ui.ask.as_ref().and_then(|ask| ask.preview.clone());
        self.ui.ask_picture = match &asked {
            Some(ui::Preview::Picture(file)) => self.pictures.get(file),
            _ => None,
        };
        if self.peeking && !matches!(asked, Some(ui::Preview::Plays(_))) {
            self.webviews.close(crate::media::PEEK);
            self.peeking = false;
        }
        let standing = self.stand_still();
        let (status, tooltip) = self.describe();
        let zoom = self.pages.get(self.active).map(|p| p.camera.zoom / s).unwrap_or(1.0);
        self.ui.minimap.seen = self.pages.get(self.active).map(|page| {
            let view = page.camera.view(self.viewport());
            let a = view.to_world([self.canvas.x, self.canvas.y]);
            let b = view.to_world([self.canvas.right(), self.canvas.bottom()]);
            Rect::new(a[0], a[1], b[0] - a[0], b[1] - a[1])
        });
        let mut actions = Vec::new();
        self.ui.tree.os_over = None;
        if self.os_hover {
            let s = self.scale();
            self.ui.tree.os_over = self.system_cursor().map(|c| egui::pos2(c[0] / s, c[1] / s));
            self.request_redraw();
        }
        let (mut full, canvas_pts) = {
            let g = self.gfx.as_mut().unwrap();
            let mut raw = g.egui_state.take_egui_input(&g.window);
            raw.events.extend(self.ui_events.pop_front().unwrap_or_default());
            self.ui.update = self.updater.state();
            self.ui.can_go = (!self.back.is_empty(), !self.forward.is_empty());
            let info = FrameInfo { stats: &self.stats, frame_ms: self.frame_ms, zoom, tooltip, status };
            let mut canvas = egui::Rect::NOTHING;
            let (ui_state, pages, active, ext) = (&mut self.ui, &mut self.pages, self.active, &mut self.ext);
            let full = g.egui.run_ui(raw, |ui| {
                canvas = ui::build(ui, ui_state, pages, active, ext, &info, &mut actions);
                ui::note_covers(ui.ctx(), ui_state);
            });
            (full, canvas)
        };
        {
            let g = self.gfx.as_mut().unwrap();
            g.egui_state.handle_platform_output(&g.window, full.platform_output);
        }
        if canvas_pts.is_positive() {
            self.canvas_full =
                Rect::new(canvas_pts.left() * s, canvas_pts.top() * s, canvas_pts.width() * s, canvas_pts.height() * s);
        }
        for a in actions {
            self.apply(a);
        }
        let shared = self.shares_canvas();
        if shared != self.was_shared {
            self.was_shared = shared;
            if !shared {
                let active = self.active;
                for page in self.pages.iter_mut().enumerate().filter(|(i, _)| *i != active).map(|(_, page)| page) {
                    page.restore_camera = None;
                    page.framed = false;
                    page.target = None;
                    page.pane_center = None;
                }
            }
        }
        self.canvas = self.canvas_full;
        let shown = self.shown();
        self.place_extension_page();
        {
            let scaled = |r: &egui::Rect| Rect::new(r.left() * s, r.top() * s, r.width() * s, r.height() * s);
            let places: Vec<(String, Rect, Option<usize>)> = self
                .ui
                .page_places
                .iter()
                .enumerate()
                .filter_map(|(place, (panel, r))| {
                    let handle = match panel {
                        Panel::Media => self.ui.media.as_ref().map(|_| crate::media::HANDLE.to_string())?,
                        Panel::Extension => ext::details::PAGE.to_string(),
                        Panel::Webview(view) => self.ext.shown(view)?.handle.clone()?,
                        _ => return None,
                    };
                    Some((handle, scaled(r), Some(place)))
                })
                .collect();
            // Each page gets the colour of what holds it: a docked panel is a list-row tint over the window's
            // colour, anything else is a card.
            let t = canvas_render::theme::get();
            let (docked, card) = (
                canvas_render::theme::to_hex(canvas_render::theme::over(t.row, t.chrome)),
                canvas_render::theme::to_hex(t.card),
            );
            for (place, (panel, _)) in self.ui.page_places.iter().enumerate() {
                let Some((handle, ..)) = places.iter().find(|(.., at)| *at == Some(place)) else { continue };
                let held = self.ui.dock == *panel || self.ui.beside.as_ref() == Some(panel);
                let back = if held && self.ui.place_of(panel) != ui::Place::Card { &docked } else { &card };
                self.webviews.backdrop(handle, back);
            }
            let mut places = places;
            let player = self.player_place();
            if std::mem::replace(&mut self.player_shown, player.is_some()) && player.is_none() {
                let quiet = "document.querySelectorAll('video,audio').forEach((m) => m.pause())";
                self.webviews.run_in(crate::media::PLAYER, quiet);
            }
            places.extend(player.map(|at| (crate::media::PLAYER.to_string(), at, None)));
            let peek = self.ui.ask_page.filter(|_| self.peeking);
            places.extend(peek.map(|at| (crate::media::PEEK.to_string(), scaled(&at), None)));
            places.extend(self.web_places().into_iter().map(|(handle, at)| (handle, at, None)));
            let (area, far) = (self.canvas, 1.0e6);
            let beyond = [
                Rect::new(area.x - far, -far, far, 2.0 * far),
                Rect::new(area.right(), -far, far, 2.0 * far),
                Rect::new(-far, area.y - far, 2.0 * far, far),
                Rect::new(-far, area.bottom(), 2.0 * far, far),
            ];
            let targets: Vec<(&str, Rect, Vec<Rect>)> = places
                .iter()
                .map(|(handle, at, place)| {
                    let covers = ui::covers_of(&self.ui.covers, &self.ui.card_places, *place);
                    let mut covers: Vec<Rect> = covers.iter().map(scaled).collect();
                    if handle == crate::media::PLAYER || crate::web_card::of_handle(handle).is_some() {
                        covers.extend(beyond);
                    } else if handle == crate::media::PEEK {
                        covers.clear();
                    }
                    (handle.as_str(), *at, covers)
                })
                .collect();
            let g = self.gfx.as_ref().unwrap();
            let t = Instant::now();
            if self.webviews.show(&g.window, &targets) {
                self.request_redraw();
            }
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            if ms > 8.0 {
                log::debug!("placing the webview took {ms:.1} ms");
            }
        }
        let area = self.canvas;

        let mut animating = travelling || standing;
        for i in shown.iter().copied() {
            let active = i == self.active;
            let Some(page) = self.pages.get_mut(i) else { continue };
            page.ensure_scanned();
            if let PageState::Ready(r) = &page.state {
                page.extent = Some(r.layout.bounds);
                if !page.framed {
                    let restored = page.restore_camera.take();
                    if active || !shared {
                        page.camera = match restored {
                            Some(c) => Page::place_camera(c, s, vp, area.center()),
                            None => Camera::fit(r.layout.bounds, area, vp, 24.0 * s),
                        };
                    }
                    page.framed = true;
                    page.pane_center = Some(area.center());
                    page.pane_viewport = vp;
                }
                let middle = area.center();
                let was = std::mem::replace(&mut page.pane_viewport, vp);
                if let Some(old) = page.pane_center.replace(middle) {
                    page.camera.keep_middle(old, was, middle, vp);
                    if let Some(t) = page.target.as_mut() {
                        t.keep_middle(old, was, middle, vp);
                    }
                }
                if let Some(bench) = self.bench.as_mut().filter(|_| active) {
                    let fit = Camera::fit(r.layout.bounds, area, vp, 24.0 * s);
                    bench.drive(&mut page.camera, fit, 1.6 * s, vp);
                    page.target = None;
                    animating = true;
                }
            }
            animating |= page.touched.iter().any(|t| t.strength() < 1.0);
        }
        self.follow_active_camera();
        if animating {
            self.update_hover();
        }
        self.sync_documents();

        let filters = self.ui.filters;
        let mut canvas_overlay = CanvasOverlay::default();
        {
            let g = self.gfx.as_mut().unwrap();
            match self.pages.get_mut(self.active) {
                Some(page) => {
                    if page.curves_node != page.selected {
                        page.curves_node = page.selected;
                        page.curves_dirty = true;
                    }
                    let step = overlay::zoom_step(page.camera.zoom);
                    if page.target.is_none() && page.dep_zoom.is_some_and(|z| z != step) {
                        page.curves_dirty = true;
                    }
                    if page.curves_dirty || self.curves_for != Some(page.id) {
                        let mut curves = overlay::build_curves(page, &filters, &self.ui.deps, s);
                        curves.extend(self.plans.curves(&page.root, s));
                        g.renderer.set_curves(&g.device, &g.queue, &curves);
                        page.curves_dirty = false;
                        self.curves_for = Some(page.id);
                    }
                    let view = page.camera.view(vp);
                    let (ext, pictures) = (&self.ext, &self.pictures);
                    canvas_overlay = overlay::build(page, view, area, s, &filters, ext, pictures, &mut g.renderer.text);
                }
                None => {
                    if self.curves_for.take().is_some() {
                        g.renderer.set_curves(&g.device, &g.queue, &[]);
                    }
                }
            }
        }
        self.chip_hits = std::mem::take(&mut canvas_overlay.chip_hits);
        self.toggle_hits = std::mem::take(&mut canvas_overlay.toggle_hits);
        self.title_hits = std::mem::take(&mut canvas_overlay.title_hits);
        self.preview_hits = std::mem::take(&mut canvas_overlay.preview_hits);
        self.lens_hits = std::mem::take(&mut canvas_overlay.lens_hits);
        self.version_hits = std::mem::take(&mut canvas_overlay.version_hits);
        let long_line = self.long_line_now(vp, area, s);
        let strip_rows: Vec<StripRow> =
            long_line.as_ref().map_or_else(Vec::new, |(long, caret)| long.draw(&mut canvas_overlay, *caret, s));
        let page_id = self.pages.get(self.active).map_or(0, |p| p.id);
        let long_shown = long_line.as_ref().map(|(long, _)| (page_id, long.file, long.line, long.rest.frame));
        if long_shown.map(|(id, file, line, _)| (id, file, line))
            != self.long_line.map(|(id, file, line, _)| (id, file, line))
        {
            if let Some(((long, _), page)) = long_line.as_ref().zip(self.pages.get(self.active)) {
                let path = page.ready().and_then(|r| r.repo.files.get(long.file)).map_or("", |f| f.rel_path.as_str());
                let place = if long.rest.beside { "beside its card" } else { "over its card" };
                log::info!(
                    "the rest of line {} of {path} is shown {place}, {} rows",
                    long.line + 1,
                    long.rest.rows.len()
                );
            }
        }
        self.long_line = long_shown;
        self.in_long_line = long_shown.is_some_and(|(.., frame)| frame.contains(self.cursor));
        let labels: Vec<Label> = canvas_overlay.labels.iter().map(|l| l.as_label()).collect();
        let chip_labels: Vec<Label> = canvas_overlay.chip_labels.iter().map(|l| l.as_label()).collect();

        let build_ms = now.elapsed().as_secs_f32() * 1000.0;
        let g = self.gfx.as_mut().unwrap();
        let textures = std::mem::take(&mut full.textures_delta);
        for (id, deltas) in &textures.set {
            for delta in deltas {
                g.egui_renderer.update_texture(&g.device, &g.queue, *id, delta);
            }
        }
        let unused_textures = textures.free.clone();
        {
            let mut done = textures;
            done.clear();
        }
        let target = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());

        let side_by_side = shown.len() > 1;
        let edges = |r: Rect| [r.x, r.y, r.right(), r.bottom()];
        let mut first = true;
        let mut others_pending = false;
        let pane = area;
        for i in shown.iter().copied().filter(|i| *i != self.active) {
            let Some(page) = self.pages.get_mut(i) else { continue };
            let view = page.camera.view(vp);
            let (ext, pictures) = (&self.ext, &self.pictures);
            let over = overlay::build(page, view, pane, s, &filters, ext, pictures, &mut g.renderer.text);
            let labels: Vec<Label> = over.labels.iter().map(|l| l.as_label()).collect();
            let chip_labels: Vec<Label> = over.chip_labels.iter().map(|l| l.as_label()).collect();
            let id = page.id;
            let scene = match &mut page.state {
                PageState::Ready(r) => {
                    let Ready { repo, layout, gpu, tokens, .. } = &mut **r;
                    Some(ScenePass { page: id, gpu, repo, layout, tokens, clip: edges(pane) })
                }
                _ => None,
            };
            let mut encoder = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("pane") });
            let stats = g.renderer.render(
                &g.device,
                &g.queue,
                &mut encoder,
                &target,
                view,
                Pane { area: Some(edges(pane)), clear: first, curves: false },
                scene,
                &Overlay {
                    under: &over.under,
                    labels: &labels,
                    over: &over.over,
                    chips: &over.chips,
                    chip_labels: &chip_labels,
                    strip: None,
                },
            );
            g.queue.submit(Some(encoder.finish()));
            first = false;
            others_pending |= stats.text_pending;
        }

        let (view, scene) = match self.pages.get_mut(self.active) {
            Some(page) => {
                let view = page.camera.view(vp);
                let id = page.id;
                let scene = match &mut page.state {
                    PageState::Ready(r) => {
                        let Ready { repo, layout, gpu, tokens, .. } = &mut **r;
                        Some(ScenePass {
                            page: id,
                            gpu,
                            repo,
                            layout,
                            tokens,
                            clip: [area.x, area.y, area.right(), area.bottom()],
                        })
                    }
                    _ => None,
                };
                (view, scene)
            }
            None => (Camera::default().view(vp), None),
        };

        let t0 = Instant::now();
        let prev = self.stats;
        let mut encoder = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        self.stats = g.renderer.render(
            &g.device,
            &g.queue,
            &mut encoder,
            &target,
            view,
            Pane { area: side_by_side.then(|| edges(area)), clear: first, curves: true },
            scene,
            &Overlay {
                under: &canvas_overlay.under,
                labels: &labels,
                over: &canvas_overlay.over,
                chips: &canvas_overlay.chips,
                chip_labels: &chip_labels,
                strip: long_line.as_ref().map(|(long, _)| CodeStrip {
                    page: page_id,
                    file_index: long.file,
                    line: long.line,
                    zoom: view.zoom,
                    rows: &strip_rows,
                }),
            },
        );

        self.stats.text_pending |= others_pending;

        let ppp = full.pixels_per_point;
        let prims = g.egui.tessellate(full.shapes, ppp);
        let screen =
            egui_wgpu::ScreenDescriptor { size_in_pixels: [g.config.width, g.config.height], pixels_per_point: ppp };
        let extra = g.egui_renderer.update_buffers(&g.device, &g.queue, &mut encoder, &prims, &screen);
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            g.egui_renderer.render(&mut pass.forget_lifetime(), &prims, &screen);
        }
        for id in &unused_textures {
            g.egui_renderer.free_texture(id);
        }
        g.queue.submit(extra.into_iter().chain(Some(encoder.finish())));
        g.renderer.end_frame();

        let render_ms = t0.elapsed().as_secs_f32() * 1000.0;
        self.frame_ms = self.frame_ms * 0.8 + (build_ms + render_ms) * 0.2;
        self.slowest_frame = self.slowest_frame.max(build_ms + render_ms);
        g.window.pre_present_notify();
        let t_present = Instant::now();
        g.queue.present(frame);
        let present_ms = t_present.elapsed().as_secs_f32() * 1000.0;
        if present_ms > 40.0 {
            log::debug!("presenting took {present_ms:.1} ms (build {build_ms:.1}, render {render_ms:.1})");
        }

        if let Some(b) = self.bench.as_mut() {
            b.record(dt * 1000.0, build_ms + render_ms);
        }

        let repaint = full.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay);
        self.next_repaint = None;
        let mut again = false;
        match repaint {
            Some(d) if d.is_zero() => again = true,
            Some(d) if d < Duration::from_secs(3600) => self.next_repaint = Some(Instant::now() + d),
            _ => {}
        }
        let st = &self.stats;
        let stats_changed = (prev.lod, prev.code_instances, prev.frame_instances, prev.draw_calls)
            != (st.lod, st.code_instances, st.frame_instances, st.draw_calls);
        if again || animating || st.text_pending || stats_changed {
            g.window.request_redraw();
        }
        self.ask_grammars();
    }
}

impl ApplicationHandler for App {
    fn new_events(&mut self, _event_loop: &ActiveEventLoop, _cause: winit::event::StartCause) {
        self.offload.stall.begin();
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: ()) {}

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(g) = &self.gfx {
            g.window.set_visible(false);
        }
        self.share_stop(None);
        self.agents.close();
        self.ext.shutdown();
        self.ui.console.end_all();
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        let screens: Vec<crate::window_place::Screen> = event_loop
            .available_monitors()
            .map(|m| crate::window_place::Screen {
                origin: [m.position().x, m.position().y],
                size: [m.size().width, m.size().height],
                scale: m.scale_factor() as f32,
            })
            .collect();
        let first = event_loop.primary_monitor().map(|m| [m.position().x, m.position().y]);
        let place = crate::window_place::place(&screens, first, self.window_size, self.window_pos);
        let size = place.size;
        let attrs = Window::default_attributes()
            .with_title("Hawk Canvas")
            .with_inner_size(LogicalSize::new(size[0] as f64, size[1] as f64))
            .with_position(winit::dpi::PhysicalPosition::new(place.position[0], place.position[1]))
            .with_maximized(self.start_maximized)
            .with_min_inner_size(LogicalSize::new(MIN_WINDOW[0], MIN_WINDOW[1]))
            .with_decorations(false)
            .with_active(!quiet_window())
            .with_window_icon(crate::icon::window_icon());
        #[cfg(windows)]
        let attrs = {
            use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
            attrs
                .with_undecorated_shadow(true)
                .with_corner_preference(CornerPreference::Round)
                .with_taskbar_icon(crate::icon::taskbar_icon())
        };
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
        if quiet_window() {
            keep_out_of_the_way(&window);
        }

        let connect = |backends: wgpu::Backends, fallback: bool| {
            let mut descriptor =
                wgpu::InstanceDescriptor::new_with_display_handle(Box::new(event_loop.owned_display_handle()));
            descriptor.backends = backends;
            let instance = wgpu::Instance::new(descriptor);
            let surface = instance.create_surface(window.clone()).ok()?;
            let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: fallback,
                ..Default::default()
            }))
            .ok()?;
            Some((instance, surface, adapter))
        };
        let wanted = match std::env::var("CODE_CANVAS_BACKEND").unwrap_or_default().to_lowercase().as_str() {
            "vulkan" => wgpu::Backends::VULKAN,
            "dx12" => wgpu::Backends::DX12,
            "metal" => wgpu::Backends::METAL,
            "gl" => wgpu::Backends::GL,
            _ if cfg!(windows) => wgpu::Backends::DX12,
            _ => wgpu::Backends::all(),
        };
        let connected = connect(wanted, false)
            .or_else(|| connect(wgpu::Backends::all(), false))
            .or_else(|| {
                log::warn!("no graphics adapter was found: trying the software one");
                connect(wanted, true)
            })
            .or_else(|| connect(wgpu::Backends::all(), true));
        let Some((instance, surface, adapter)) = connected else {
            log::error!("no graphics adapter could be opened, not even the software one");
            crate::record_crash(
                "No usable graphics adapter (DirectX 12) was found",
                "startup, while opening the graphics adapter",
                "(none)",
            );
            std::process::exit(2);
        };
        let info = adapter.get_info();
        log::info!("GPU: {} ({:?})", info.name, info.backend);
        let (device, queue) = pollster::block_on(
            adapter.request_device(&wgpu::DeviceDescriptor { label: Some("code-canvas"), ..Default::default() }),
        )
        .expect("request device");
        device.on_uncaptured_error(Arc::new(|e| log::error!("GPU error: {e}")));

        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .expect("surface not supported by adapter");
        let caps = surface.get_capabilities(&adapter);
        if let Some(f) = caps.formats.iter().find(|f| !f.is_srgb()) {
            config.format = *f;
        }
        config.present_mode = if std::env::var_os("CODE_CANVAS_NO_VSYNC").is_some() {
            wgpu::PresentMode::AutoNoVsync
        } else {
            wgpu::PresentMode::AutoVsync
        };
        surface.configure(&device, &config);

        let renderer = Renderer::new(&device, &queue, config.format);
        let egui = egui::Context::default();
        ui::style(&egui);
        let egui_state = egui_winit::State::new(
            egui.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(device.limits().max_texture_dimension_2d as usize),
        );
        let egui_renderer = egui_wgpu::Renderer::new(&device, config.format, egui_wgpu::RendererOptions::default());

        if let Some(b) = self.bench.as_mut() {
            let hz = window.current_monitor().and_then(|m| m.refresh_rate_millihertz()).map(|mhz| mhz as f32 / 1000.0);
            b.set_refresh_hz(hz);
            log::info!("benchmark mode: present {:?}, display {:?} Hz", config.present_mode, hz);
        }
        self.canvas = Rect::new(0.0, 0.0, config.width as f32, config.height as f32);
        self.canvas_full = self.canvas;
        self.gfx = Some(Gfx {
            renderer,
            egui_renderer,
            egui_state,
            egui,
            queue,
            device,
            config,
            surface,
            resized: false,
            instance,
            window,
        });

        for (path, saved) in std::mem::take(&mut self.initial) {
            let path = canvas_core::scan::clean_path(path.canonicalize().unwrap_or(path));
            if !self.pages.iter().any(|p| p.root == path) {
                self.pages.push(Page::open(self.next_id, path, saved.as_ref(), false));
                self.next_id += 1;
            }
        }
        if !self.pages.is_empty() {
            self.switch_to(self.initial_active.min(self.pages.len() - 1));
        }
        self.save_session();
        self.request_redraw();
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match &event {
            WindowEvent::CursorMoved { position, .. } => {
                let edge = self.edge_at([position.x as f32, position.y as f32]);
                if edge != self.resize_edge {
                    self.resize_edge = edge;
                    if let Some(g) = &self.gfx {
                        g.window.set_cursor(match edge {
                            Some(dir) => CursorIcon::from(dir),
                            None => CursorIcon::Default,
                        });
                    }
                }
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => {
                if let (Some(dir), Some(g)) = (self.resize_edge, &self.gfx) {
                    let _ = g.window.drag_resize_window(dir);
                    return;
                }
            }
            _ => {}
        }
        if let Some(g) = &mut self.gfx {
            if !matches!(event, WindowEvent::RedrawRequested) {
                let resp = g.egui_state.on_window_event(&g.window, &event);
                if resp.repaint {
                    g.window.request_redraw();
                }
            }
        }
        match event {
            WindowEvent::CloseRequested => self.exit_requested = true,
            WindowEvent::Occluded(false) | WindowEvent::Focused(true) => {
                self.occluded = false;
                self.request_redraw();
            }
            WindowEvent::Resized(size) => {
                self.occluded = false;
                if let Some(g) = self.gfx.as_mut().filter(|_| can_show(size)) {
                    g.config.width = size.width;
                    g.config.height = size.height;
                    g.resized = true;
                    g.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                let t = Instant::now();
                self.redraw();
                if !FIRST_FRAME.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    log::info!("first frame after {} ms", crate::started().elapsed().as_millis());
                }
                let ms = t.elapsed().as_secs_f32() * 1000.0;
                if ms > 25.0 {
                    log::debug!("slow frame: {ms:.1} ms");
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                self.last_input = Instant::now();
                self.on_key(&event)
            }
            WindowEvent::HoveredFile(_) => {
                self.os_hover = true;
                self.request_redraw();
            }
            WindowEvent::HoveredFileCancelled => {
                self.os_hover = false;
                self.ui.tree.os_over = None;
                self.request_redraw();
            }
            WindowEvent::DroppedFile(path) => {
                self.os_hover = false;
                self.ui.tree.os_over = None;
                let at = self.system_cursor();
                if at.is_some_and(|at| self.drop_from_system(path.clone(), at)) {
                    self.save_session();
                    return;
                }
                if path.is_dir() {
                    self.open_folder(path, None);
                } else if self.pages.get(self.active).is_some() {
                    self.drop_file(path);
                } else if let Some(parent) = path.parent() {
                    self.open_folder(parent.to_path_buf(), None);
                }
                self.save_session();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = [position.x as f32, position.y as f32];
                let mut selecting = None;
                if self.inking {
                    self.ink(p, false);
                } else if self.ui.pen.on {
                    self.request_redraw();
                }
                if let Some(d) = &mut self.drag {
                    let (dx, dy) = (p[0] - d.last[0], p[1] - d.last[1]);
                    d.last = p;
                    if (p[0] - d.start[0]).abs() + (p[1] - d.start[1]).abs() > 4.0 {
                        d.moved = true;
                        self.ui.card_menu = None;
                        self.sharing.following = None;
                        self.agents.following = None;
                    }
                    if let (true, Some(rel)) = (d.moved, &d.select) {
                        selecting = Some((rel.clone(), d.start, !std::mem::replace(&mut d.anchored, true)));
                    } else if d.moved {
                        if let Some(page) = self.pages.get_mut(self.active) {
                            page.target = None;
                            page.camera.pan_pixels(dx, dy);
                        }
                        self.request_redraw();
                    }
                }
                self.cursor = p;
                if let Some((rel, from, first)) = selecting {
                    self.drag_select(&rel, from, first);
                }
                self.update_hover();
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor = [-1.0, -1.0];
                self.update_hover();
            }
            WindowEvent::MouseInput { state, button, .. } => match state {
                ElementState::Pressed => {
                    self.last_input = Instant::now();
                    self.webviews.focus_app();
                    self.focus_folder_at(self.cursor);
                    if button == MouseButton::Left && self.ui.pen.on && !self.over_ui(self.cursor) {
                        self.inking = true;
                        self.ui.card_menu = None;
                        self.ink(self.cursor, true);
                    } else if self.drag.is_none() && !self.over_ui(self.cursor) {
                        let plain = button == MouseButton::Left
                            && !self.mods.control_key()
                            && !self.mods.shift_key()
                            && !self.mods.alt_key();
                        let select = if plain && self.ui.prefs.edit { self.code_under(self.cursor) } else { None };
                        self.drag = Some(Drag {
                            last: self.cursor,
                            start: self.cursor,
                            moved: false,
                            button,
                            select,
                            anchored: false,
                        });
                    }
                }
                ElementState::Released => {
                    if button == MouseButton::Left && std::mem::take(&mut self.inking) {
                        self.request_redraw();
                    }
                    if let Some(d) = self.drag.take() {
                        if d.button != button {
                            self.drag = Some(d);
                        } else if !d.moved && button == MouseButton::Left {
                            self.on_canvas_click(self.cursor);
                        } else if !d.moved && button == MouseButton::Right {
                            self.card_menu(self.cursor);
                        } else {
                            self.session_dirty = true;
                        }
                    }
                    self.update_hover();
                }
            },
            WindowEvent::MouseWheel { delta, .. } => {
                self.focus_folder_at(self.cursor);
                let had_menu = self.ui.card_menu.take().is_some();
                if had_menu {
                    self.request_redraw();
                }
                if self.over_ui(self.cursor) && !(had_menu && self.canvas.contains(self.cursor)) {
                    return;
                }
                self.last_input = Instant::now();
                let notch = WHEEL_NOTCH * self.scale();
                let moved = match delta {
                    MouseScrollDelta::LineDelta(x, y) => [x * notch, y * notch],
                    MouseScrollDelta::PixelDelta(p) => [p.x as f32, p.y as f32],
                };
                let held = self.drag.as_mut().filter(|drag| drag.button == MouseButton::Right);
                let with_button = held.map(|drag| drag.moved = true).is_some();
                let zooming = with_button || self.mods.control_key() || self.mods.super_key();
                self.wheel(moved, self.cursor, zooming, self.mods.shift_key());
            }
            WindowEvent::PinchGesture { delta, .. } => {
                self.focus_folder_at(self.cursor);
                if self.over_ui(self.cursor) {
                    return;
                }
                self.ui.card_menu = None;
                self.share_let_go();
                let vp = self.viewport();
                let cursor = self.cursor;
                if let Some(page) = self.pages.get_mut(self.active) {
                    page.target = None;
                    page.camera.zoom_at(cursor, vp, (1.0 + delta as f32).max(0.1));
                    self.zoom_rest = Some((Instant::now(), cursor));
                }
                self.update_hover();
                self.request_redraw();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.exit_requested && !self.confirm_exit() {
            self.exit_requested = false;
        }
        if self.exit_requested {
            self.save_session();
            if let Some(program) = self.restart_as.take() {
                if let Err(e) = std::process::Command::new(&program).spawn() {
                    log::error!("the new version did not start ({}): {e}", program.display());
                    self.exit_requested = false;
                    let old = program.with_extension("old.exe");
                    let text = format!(
                        "The new version was installed but did not start ({e}). This one keeps running; the one before it is kept as {}.",
                        old.display()
                    );
                    self.ext.notice(ext::Level::Error, "Hawk Canvas", text);
                    return;
                }
            }
            event_loop.exit();
            return;
        }
        self.poll_pages();
        self.follow_theme();
        let now = Instant::now();
        if self.next_repaint.is_some_and(|t| t <= now) {
            self.next_repaint = None;
            self.request_redraw();
        }
        if self.session_dirty && self.last_save.elapsed() > Duration::from_secs(3) {
            self.save_session();
        }
        let working = self.poll_background();
        let scripting = self.run_script();
        let loading = self.pages.iter().any(|p| p.is_loading());
        let progressing = loading || working;
        let tick_every = Duration::from_millis(100);
        let shown = self.window_shown();
        let tick = (progressing && shown).then(|| self.last_tick + tick_every);
        let step_due =
            self.script.as_ref().filter(|_| scripting).map(|s| s.not_before.max(now + Duration::from_millis(16)));
        let notice = self.ext.next_notice_change();
        let wake = [self.next_repaint, tick, notice, self.hot.wake, step_due].into_iter().flatten().min();
        let look_again = self.own_build.is_some().then(|| self.build_checked + Duration::from_secs(5));
        let churn_again = self.churn.is_busy().then(|| now + Duration::from_secs(5));
        let marker_ends = self.ui.markers.next_expiry();
        let wake = [wake, look_again, churn_again, marker_ends].into_iter().flatten().min();
        if progressing && shown && now >= self.last_tick + tick_every {
            self.last_tick = now;
            let seen = self.pages.iter().fold(0u64, |acc, p| match &p.state {
                PageState::Loading { progress, .. } => acc
                    .wrapping_mul(31)
                    .wrapping_add(progress.discovered.load(std::sync::atomic::Ordering::Relaxed) as u64)
                    .wrapping_mul(31)
                    .wrapping_add(progress.loaded.load(std::sync::atomic::Ordering::Relaxed) as u64),
                _ => acc,
            });
            if seen != self.progress_seen || working {
                self.progress_seen = seen;
                self.request_redraw();
            }
        }
        event_loop.set_control_flow(match wake {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
        self.offload.stall.end();
    }
}

fn write_all(writes: &[(usize, String, PathBuf, String)]) -> Vec<std::io::Result<()>> {
    let write = |part: &[(usize, String, PathBuf, String)]| -> Vec<std::io::Result<()>> {
        part.iter().map(|(.., path, text)| crate::files::write_atomic(path, text.as_bytes())).collect()
    };
    if writes.len() < 2 {
        return write(writes);
    }
    let per = writes.len().div_ceil(8);
    std::thread::scope(|scope| {
        let running: Vec<_> = writes.chunks(per).map(|part| (part.len(), scope.spawn(move || write(part)))).collect();
        let joined = running.into_iter().map(|(n, running)| {
            let stopped = || (0..n).map(|_| Err(std::io::Error::other("the write stopped"))).collect();
            running.join().unwrap_or_else(|_| stopped())
        });
        joined.flatten().collect()
    })
}

fn own_build() -> Option<(PathBuf, Option<std::time::SystemTime>, u64)> {
    if std::env::var_os("CODE_CANVAS_SCRIPT").is_some() || std::env::var_os("CODE_CANVAS_BENCH").is_some() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let file = std::fs::metadata(&exe).ok()?;
    Some((exe, file.modified().ok(), file.len()))
}

impl App {
    fn watch_own_build(&mut self) {
        const EVERY: Duration = Duration::from_secs(5);
        if self.build_checked.elapsed() < EVERY {
            return;
        }
        self.build_checked = Instant::now();
        let Some((exe, modified, len)) = self.own_build.clone() else { return };
        if !self.ui.new_build {
            let Ok(now) = std::fs::metadata(&exe) else { return };
            if now.len() == len && now.modified().ok() == modified {
                return;
            }
            log::info!("a new build of Hawk Canvas is in place of this one");
            self.ui.new_build = true;
            self.request_redraw();
        }
    }

    fn restart_into_new_build(&mut self) {
        let Some((exe, ..)) = self.own_build.clone() else { return };
        log::info!("restarting into the new build");
        self.restart(exe);
    }

    fn reload_window(&mut self) {
        let exe = self.own_build.as_ref().map(|(exe, ..)| exe.clone()).or_else(|| std::env::current_exe().ok());
        let Some(exe) = exe else { return };
        log::info!("reloading the window: restarting {}", exe.display());
        self.restart(exe);
    }

    fn restart(&mut self, exe: PathBuf) {
        let unsaved = self.unsaved();
        self.save_some(unsaved, false, true);
        self.restart_as = Some(exe);
        self.exit_requested = true;
    }
}

fn quiet_window() -> bool {
    std::env::var_os("CODE_CANVAS_QUIET").is_some_and(|quiet| !quiet.is_empty())
}

#[cfg(windows)]
fn keep_out_of_the_way(window: &Window) {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    const EXSTYLE: i32 = -20;
    const NO_ACTIVATE: isize = 0x0800_0000;
    const BOTTOM: isize = 1;
    const KEEP: u32 = 0x0001 | 0x0002 | 0x0010;
    #[link(name = "user32")]
    extern "system" {
        fn GetWindowLongPtrW(window: isize, index: i32) -> isize;
        fn SetWindowLongPtrW(window: isize, index: i32, value: isize) -> isize;
        fn SetWindowPos(window: isize, after: isize, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    }
    let Ok(handle) = window.window_handle() else { return };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
    let hwnd = handle.hwnd.get();
    unsafe {
        SetWindowLongPtrW(hwnd, EXSTYLE, GetWindowLongPtrW(hwnd, EXSTYLE) | NO_ACTIVATE);
        SetWindowPos(hwnd, BOTTOM, 0, 0, 0, 0, KEEP);
    }
}

#[cfg(not(windows))]
fn keep_out_of_the_way(_window: &Window) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed_keeps_the_names_that_have_its_letters_in_order() {
        assert!(typed_in_order("", "title"));
        assert!(typed_in_order("ti", "title"));
        assert!(typed_in_order("TL", "title"));
        assert!(typed_in_order("hm", "HashMap"));
        assert!(!typed_in_order("tx", "title"));
        assert!(!typed_in_order("titles", "title"));
        assert!(word_char('_') && word_char('ñ') && !word_char('.'));
    }
}

fn take_due_edits(pending: &mut HashMap<PathBuf, Instant>, wait: Duration) -> Vec<PathBuf> {
    let due: Vec<PathBuf> = pending.iter().filter(|(_, t)| t.elapsed() > wait).map(|(p, _)| p.clone()).collect();
    for path in &due {
        pending.remove(path);
    }
    due
}

#[cfg(test)]
mod unsent_edit_tests {
    use super::*;

    #[test]
    fn two_files_edited_close_together_are_both_sent() {
        let mut pending = HashMap::new();
        pending.insert(PathBuf::from("a.rs"), Instant::now());
        pending.insert(PathBuf::from("b.rs"), Instant::now());
        std::thread::sleep(Duration::from_millis(20));
        let mut due = take_due_edits(&mut pending, Duration::from_millis(10));
        due.sort();
        assert_eq!(due, vec![PathBuf::from("a.rs"), PathBuf::from("b.rs")]);
        assert!(pending.is_empty());
    }

    #[test]
    fn a_file_not_yet_due_stays_pending() {
        let mut pending = HashMap::new();
        pending.insert(PathBuf::from("a.rs"), Instant::now());
        assert!(take_due_edits(&mut pending, Duration::from_secs(60)).is_empty());
        assert_eq!(pending.len(), 1);
    }
}
