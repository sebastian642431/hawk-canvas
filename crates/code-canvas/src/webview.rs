use serde_json::Value;

pub type PageMessage = (String, Value);

#[derive(Clone, Debug, PartialEq)]
pub struct PageWheel {
    pub page: String,
    pub moved: [f32; 2],
    pub at: [f32; 2],
    pub ctrl: bool,
    pub shift: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PageNote {
    Still(String),
    Settled,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageKey {
    pub key: String,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub url: String,
    pub outside: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WebGo {
    Back,
    Forward,
    Reload,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WebEvent {
    Title(String),
    Address(String),
    Loaded(String),
    Opens(String),
    Text(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Way {
    Load,
    Child,
    Refuse,
}

pub fn web_way(url: &str, settled: bool, follow_here: bool) -> Way {
    if !crate::web_card::allowed(url) {
        Way::Refuse
    } else if !settled || follow_here {
        Way::Load
    } else {
        Way::Child
    }
}

#[cfg(windows)]
const WEB_JS: &str = r#"
(function () {
  window.alert = () => undefined;
  window.confirm = () => false;
  window.prompt = () => null;
  window.print = () => undefined;
  window.addEventListener('contextmenu', (e) => e.preventDefault());
})();
"#;

#[cfg(windows)]
const INIT_JS: &str = r#"
(function () {
  if (window.__codeCanvas) return;
  window.__codeCanvas = true;
  let state;
  const api = {
    postMessage: (message) => window.ipc.postMessage(JSON.stringify({ message })),
    getState: () => state,
    setState: (value) => (state = value),
  };
  window.acquireVsCodeApi = () => api;

  let T = window.__ccTheme || {};
  // The colour of what holds the page (a docked panel or a card), so the page does not show as a box of
  // another grey inside it.
  let B = null;
  const back = () => B || T.card;
  const exact = () => ({
    'font-family': '"Segoe UI", system-ui, sans-serif', 'font-size': '13px', 'font-weight': 'normal',
    'editor-font-family': 'Consolas, "Cascadia Mono", monospace', 'editor-font-size': '13px', 'editor-font-weight': 'normal',
    'foreground': T.text, 'descriptionForeground': T.text_dim, 'disabledForeground': T.text_faint, 'errorForeground': T.problem_error,
    'focusBorder': T.accent, 'editor-background': back(), 'editor-foreground': T.text,
    'sideBar-background': back(), 'sideBar-foreground': T.text, 'panel-background': back(), 'panel-border': T.border,
    'input-background': T.well, 'input-foreground': T.text, 'input-border': T.border, 'input-placeholderForeground': T.text_faint,
    'button-background': T.accent, 'button-foreground': T.on_accent, 'button-hoverBackground': T.accent_hover,
    'button-secondaryBackground': T.raised, 'button-secondaryForeground': T.text, 'button-secondaryHoverBackground': T.hover,
    'textLink-foreground': T.accent, 'textLink-activeForeground': T.accent_hover, 'textCodeBlock-background': T.well,
    'textPreformat-foreground': T.problem_warning, 'textBlockQuote-background': T.well, 'textBlockQuote-border': T.border,
    'list-hoverBackground': T.raised, 'list-activeSelectionBackground': T.hover, 'list-activeSelectionForeground': T.text,
    'badge-background': T.hover, 'badge-foreground': T.text, 'progressBar-background': T.accent,
    'scrollbarSlider-background': T.scroll,
    'scrollbarSlider-hoverBackground': T.scroll_hover, 'scrollbarSlider-activeBackground': T.scroll_active, 'widget-shadow': T.shadow,
    'dropdown-background': T.row, 'dropdown-foreground': T.text, 'dropdown-border': T.border,
    'menu-background': T.row, 'menu-foreground': T.text, 'menu-selectionBackground': T.hover,
    'editorWidget-background': T.row, 'editorWidget-border': T.border, 'toolbar-hoverBackground': T.toolbar_hover,
    'editor-selectionBackground': T.code_selection, 'editorCursor-foreground': T.caret,
    'charts-red': T.problem_error, 'charts-green': T.git_added, 'charts-yellow': T.problem_warning, 'charts-blue': T.accent,
    'charts-orange': T.tok_number, 'charts-purple': T.tok_keyword, 'icon-foreground': T.icon,
    'gitDecoration-addedResourceForeground': T.git_added, 'gitDecoration-modifiedResourceForeground': T.git_modified,
    'gitDecoration-deletedResourceForeground': T.git_removed,
    // Diff editors inside pages (Claude Code's edits) draw no borders around changes in VS Code, only
    // see-through washes; guessed from their names they came out as solid green and red boxes.
    'diffEditor-insertedTextBorder': 'transparent', 'diffEditor-removedTextBorder': 'transparent',
    'diffEditor-insertedTextBackground': tint(T.git_added, '40'), 'diffEditor-removedTextBackground': tint(T.git_removed, '40'),
    'diffEditor-insertedLineBackground': tint(T.git_added, '1f'), 'diffEditor-removedLineBackground': tint(T.git_removed, '1f'),
    'diffEditorGutter-insertedLineBackground': tint(T.git_added, '33'), 'diffEditorGutter-removedLineBackground': tint(T.git_removed, '33'),
    'diffEditorOverview-insertedForeground': tint(T.git_added, '99'), 'diffEditorOverview-removedForeground': tint(T.git_removed, '99'),
    'diffEditor-border': T.border, 'diffEditor-diagonalFill': tint(T.text_faint, '33'),
    'diffEditor-unchangedRegionBackground': back(), 'diffEditor-unchangedRegionForeground': T.text_dim,
    'diffEditor-unchangedCodeBackground': 'transparent',
    'diffEditor-move-border': tint(T.text_faint, '9c'), 'diffEditor-moveActive-border': T.problem_warning,
  });
  function tint(colour, alpha) {
    return (colour || '#808080').slice(0, 7) + alpha;
  }
  function guess(name) {
    const n = name.toLowerCase();
    const tone = /error|deleted|removed/.test(n) ? T.problem_error : /warning|modified/.test(n) ? T.problem_warning : /added|inserted|success/.test(n) ? T.git_added : /info|link|focus|active|selection|highlight/.test(n) ? T.accent : null;
    if (/shadow/.test(n)) return T.shadow;
    if (/border|outline|separator/.test(n)) return tone || T.border;
    if (/background/.test(n)) return tone ? tone.slice(0, 7) + '26' : /hover/.test(n) ? T.raised : back();
    if (/foreground|color/.test(n)) return tone || T.text;
    return null;
  }
  function applyTheme() {
    const root = document.documentElement;
    const known = exact();
    for (const [k, v] of Object.entries(known)) root.style.setProperty('--vscode-' + k, v);
    const wanted = new Set();
    for (const sheet of document.styleSheets) {
      let rules;
      try { rules = sheet.cssRules; } catch { continue; }
      for (const rule of rules) for (const m of (rule.cssText || '').matchAll(/var\(--vscode-([A-Za-z0-9-]+)/g)) wanted.add(m[1]);
    }
    for (const name of wanted) {
      if (name in known) continue;
      const value = guess(name);
      if (value) root.style.setProperty('--vscode-' + name, value);
    }
    const kind = T.kind || 'vscode-dark';
    root.style.colorScheme = kind === 'vscode-light' ? 'light' : 'dark';
    if (document.body) {
      document.body.classList.remove('vscode-dark', 'vscode-light');
      document.body.classList.add(kind);
      document.body.setAttribute('data-vscode-theme-kind', kind);
    }
  }
  const css = `
    ::-webkit-scrollbar { width: 10px; height: 10px; }
    ::-webkit-scrollbar-track, ::-webkit-scrollbar-corner { background: transparent; }
    ::-webkit-scrollbar-button { display: none; }
    ::-webkit-scrollbar-thumb {
      background-color: var(--vscode-scrollbarSlider-background);
      background-clip: content-box;
      border: 3px solid transparent;
      border-radius: 5px;
    }
    ::-webkit-scrollbar-thumb:vertical { min-height: 32px; }
    ::-webkit-scrollbar-thumb:horizontal { min-width: 32px; }
    ::-webkit-scrollbar-thumb:hover { background-color: var(--vscode-scrollbarSlider-hoverBackground); border-width: 2px; }
    ::-webkit-scrollbar-thumb:active { background-color: var(--vscode-scrollbarSlider-activeBackground); border-width: 2px; }
    [class*="userMessageAttachments_"], [class*="attachedFilesContainerAbove_"] { scrollbar-width: auto !important; }
    [class*="root_"] { scrollbar-color: auto !important; }

    [class*="truncationGradient_"] { display: none !important; }
    [class*="userMessage_"] [class*="content_"][class*="collapsed_"] { max-height: 3lh !important; }
    [class*="toolBodyRowContent_"]:not([class*="toolBodyRowContent_disableClipping_"]) {
      -webkit-mask-image: none !important;
      mask-image: none !important;
      max-height: calc(3 * 1.5 * 0.85em - 4px) !important;
    }
    [class*="stickyHeader_"] { background-image: none !important; background-color: var(--sticky-bg) !important; }
  `;
  function addStyles() {
    if (document.getElementById('_defaultStyles')) return;
    const style = document.createElement('style');
    style.id = '_defaultStyles';
    style.textContent = css;
    (document.head || document.documentElement).appendChild(style);
  }

  window.__codeCanvasTheme = (theme) => {
    T = theme;
    applyTheme();
  };
  window.__codeCanvasBack = (colour) => {
    B = colour;
    applyTheme();
  };

  let follow = window.__ccFollow !== false;
  window.__codeCanvasFollow = (on) => {
    follow = !!on;
  };
  let lastGesture = 0;
  const gesture = () => {
    lastGesture = Date.now();
  };
  for (const kind of ['wheel', 'touchmove', 'pointerdown', 'keydown']) {
    window.addEventListener(kind, gesture, { capture: true, passive: true });
  }
  const followed = new WeakSet();
  function followScroll(box) {
    if (followed.has(box)) return;
    followed.add(box);
    let held = true;
    const gap = () => box.scrollHeight - box.scrollTop - box.clientHeight;
    box.addEventListener(
      'scroll',
      () => {
        if (gap() < 48) held = true;
        else if (Date.now() - lastGesture < 1500) held = false;
      },
      { passive: true },
    );
    const toEnd = () => {
      if (follow && held && gap() > 1) box.scrollTop = box.scrollHeight;
    };
    new MutationObserver(toEnd).observe(box, { childList: true, subtree: true, characterData: true });
    new ResizeObserver(toEnd).observe(box);
  }
  function findConversations() {
    document.querySelectorAll('[class*="messagesContainer_"]').forEach(followScroll);
  }
  document.addEventListener('DOMContentLoaded', () => {
    findConversations();
    new MutationObserver(findConversations).observe(document.documentElement, { childList: true, subtree: true });
  });

  const editing = new Set(['a', 'c', 'v', 'x', 'z', 'y', 'insert', 'backspace', 'delete', 'enter', 'home', 'end',
    'pageup', 'pagedown', 'arrowleft', 'arrowright', 'arrowup', 'arrowdown', 'control', 'shift', 'alt', 'meta']);
  document.addEventListener('click', (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.button !== 0) return;
    const a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    if (!a || !/^https?:/i.test(a.href)) return;
    e.preventDefault();
    e.stopPropagation();
    window.ipc.postMessage(JSON.stringify({ outside: a.href }));
  }, true);

  window.addEventListener('keydown', (e) => {
    const key = (e.key || '').toLowerCase();
    const ctrl = e.ctrlKey || e.metaKey;
    const chord = ctrl && !e.altKey && !editing.has(key);
    if (!chord && !/^f([1-9]|1[0-2])$/.test(key)) return;
    if (chord) e.preventDefault();
    window.ipc.postMessage(JSON.stringify({ key: { key, ctrl, shift: e.shiftKey, alt: e.altKey } }));
  }, true);

  document.addEventListener('DOMContentLoaded', () => {
    addStyles();
    applyTheme();
  });
  window.addEventListener('load', () => {
    addStyles();
    applyTheme();
    window.ipc.postMessage(JSON.stringify({ ready: true }));
  });
})();
"#;

#[cfg(windows)]
fn theme_json() -> String {
    use canvas_render::theme;
    let t = theme::get();
    let mut colours = serde_json::Map::new();
    for field in theme::FIELDS {
        colours.insert(field.key.to_string(), Value::String(theme::to_hex((field.get)(&t))));
    }
    let light = t.is_light();
    let toward = if light { 0x000000ff } else { 0xffffffff };
    let derived = [
        ("accent_hover", theme::mix(t.accent, toward, 0.16)),
        ("icon", theme::mix(t.text, t.text_dim, 0.35)),
        ("scroll", theme::with_alpha(t.text, 0x1f)),
        ("scroll_hover", theme::with_alpha(t.text, 0x33)),
        ("scroll_active", theme::with_alpha(t.text, 0x4d)),
        ("toolbar_hover", theme::with_alpha(t.text, 0x14)),
        ("shadow", if light { 0x00000029 } else { 0x00000080 }),
    ];
    for (key, colour) in derived {
        colours.insert(key.to_string(), Value::String(theme::to_hex(colour)));
    }
    let kind = if light { "vscode-light" } else { "vscode-dark" };
    colours.insert("kind".to_string(), Value::String(kind.to_string()));
    Value::Object(colours).to_string()
}

/// Pages of the app's own whose links to the web open in the browser, not in the page: a
/// Markdown file and an extension's page.
#[cfg(windows)]
fn opens_links(handle: &str) -> bool {
    handle == crate::media::HANDLE || handle == crate::ext::details::PAGE
}

const ORIGIN: &str = "https://ccres.localhost";

fn decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex =
            (bytes[i] == b'%').then(|| path.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn own_page(source: &str, handle: &str) -> bool {
    let Some(rest) = source.strip_prefix(ORIGIN) else { return false };
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    path.starts_with('/') && decode(path) == format!("/view/{handle}")
}

#[cfg(windows)]
mod platform {
    use std::borrow::Cow;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};

    use canvas_core::Rect;
    use serde_json::Value;
    use wry::dpi::{PhysicalPosition, PhysicalSize};
    use wry::http::{header::CONTENT_TYPE, Request, Response};
    use wry::{
        NewWindowResponse, PageLoadEvent, PermissionResponse, WebContext, WebView, WebViewBuilder,
        WebViewBuilderExtWindows, WebViewExtWindows,
    };

    use super::{
        decode, opens_links, own_page, theme_json, web_way, Link, PageKey, PageMessage, PageNote, PageWheel, Way,
        WebEvent, WebGo, INIT_JS, ORIGIN, WEB_JS,
    };

    #[derive(Default)]
    struct Shared {
        html: HashMap<String, String>,
        /// How many times each page's HTML was set, and which of those times the page last
        /// fetched: a page set again while its webview was still starting may have missed it.
        made: HashMap<String, u64>,
        served: HashMap<String, u64>,
        roots: Vec<PathBuf>,
        files: Vec<PathBuf>,
    }

    struct View {
        web: WebView,
        ready: bool,
        queued: Vec<String>,
        theme: u64,
        holes: Vec<[i32; 4]>,
        veiled: bool,
        /// The colour of what holds the page, as last given to it.
        back: Option<String>,
    }

    const FAR: i32 = 1 << 20;
    const ROUND: i32 = 22;
    const CARD_ROUND: f64 = 11.0;
    const HIDE_SETTLES: std::time::Duration = std::time::Duration::from_millis(400);

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateRectRgn(left: i32, top: i32, right: i32, bottom: i32) -> *mut std::ffi::c_void;
        fn CreateRoundRectRgn(left: i32, top: i32, right: i32, bottom: i32, w: i32, h: i32) -> *mut std::ffi::c_void;
        fn CombineRgn(
            into: *mut std::ffi::c_void,
            one: *mut std::ffi::c_void,
            other: *mut std::ffi::c_void,
            mode: i32,
        ) -> i32;
        fn DeleteObject(object: *mut std::ffi::c_void) -> i32;
        fn CreateCompatibleDC(dc: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn CreateDIBSection(
            dc: *mut std::ffi::c_void,
            info: *const BitmapInfo,
            usage: u32,
            bits: *mut *mut std::ffi::c_void,
            section: *mut std::ffi::c_void,
            offset: u32,
        ) -> *mut std::ffi::c_void;
        fn SelectObject(dc: *mut std::ffi::c_void, object: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn DeleteDC(dc: *mut std::ffi::c_void) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn SetWindowRgn(window: *mut std::ffi::c_void, region: *mut std::ffi::c_void, redraw: i32) -> i32;
        fn PrintWindow(window: *mut std::ffi::c_void, dc: *mut std::ffi::c_void, flags: u32) -> i32;
        fn GetClientRect(window: *mut std::ffi::c_void, rect: *mut WinRect) -> i32;
    }

    #[repr(C)]
    #[derive(Default)]
    struct WinRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct BitmapInfo {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bits: u16,
        compression: u32,
        image_size: u32,
        x_per_metre: i32,
        y_per_metre: i32,
        used: u32,
        important: u32,
        colours: [u32; 1],
    }

    const PW_RENDERFULLCONTENT: u32 = 2;
    const LARGEST_PICTURE: i32 = 4096;

    fn picture_of(window: *mut std::ffi::c_void) -> Option<egui::ColorImage> {
        let mut area = WinRect::default();
        if unsafe { GetClientRect(window, &mut area) } == 0 {
            return None;
        }
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        if w <= 0 || h <= 0 || w > LARGEST_PICTURE || h > LARGEST_PICTURE {
            return None;
        }
        let info = BitmapInfo {
            size: 40,
            width: w,
            height: -h,
            planes: 1,
            bits: 32,
            compression: 0,
            image_size: 0,
            x_per_metre: 0,
            y_per_metre: 0,
            used: 0,
            important: 0,
            colours: [0],
        };
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let before = SelectObject(dc, bitmap);
            let printed = PrintWindow(window, dc, PW_RENDERFULLCONTENT) != 0;
            let picture = printed.then(|| {
                let bgra = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
                let pixels = bgra.chunks_exact(4).map(|p| egui::Color32::from_rgb(p[2], p[1], p[0])).collect();
                egui::ColorImage::new([w as usize, h as usize], pixels)
            });
            SelectObject(dc, before);
            DeleteObject(bitmap);
            DeleteDC(dc);
            picture
        }
    }

    fn cut_out(web: &WebView, holes: &[[i32; 4]]) {
        const DIFFERENCE: i32 = 4;
        let window = web.hwnd().0;
        unsafe {
            if holes.is_empty() {
                SetWindowRgn(window, std::ptr::null_mut(), 1);
                return;
            }
            let seen = CreateRectRgn(0, 0, FAR, FAR);
            for [left, top, right, bottom] in holes {
                let hole = CreateRoundRectRgn(*left, *top, *right + 1, *bottom + 1, ROUND, ROUND);
                CombineRgn(seen, seen, hole, DIFFERENCE);
                DeleteObject(hole);
            }
            if SetWindowRgn(window, seen, 1) == 0 {
                DeleteObject(seen);
            }
        }
    }

    fn above_the_corners(area: Rect, corner: f32) -> Rect {
        Rect::new(area.x, area.y, area.w, (area.h - corner).max(1.0))
    }

    fn holes_in(area: Rect, covers: &[Rect]) -> Option<Vec<[i32; 4]>> {
        let mut holes = Vec::new();
        for cover in covers.iter().filter(|cover| cover.intersects(&area)) {
            let left = (cover.x - area.x).floor().max(0.0);
            let top = (cover.y - area.y).floor().max(0.0);
            let right = (cover.right() - area.x).ceil().min(area.w);
            let bottom = (cover.bottom() - area.y).ceil().min(area.h);
            if left <= 0.0 && top <= 0.0 && right >= area.w && bottom >= area.h {
                return None;
            }
            let hole = [
                (cover.x - area.x).floor() as i32,
                (cover.y - area.y).floor() as i32,
                (cover.right() - area.x).ceil() as i32,
                (cover.bottom() - area.y).ceil() as i32,
            ];
            if right > left && bottom > top && !holes.contains(&hole) {
                holes.push(hole);
            }
        }
        Some(holes)
    }

    fn only_its_corner(holes: &[[i32; 4]], w: i32, h: i32) -> bool {
        const CORNER: i32 = 48;
        holes.iter().all(|&[left, top, right, bottom]| {
            right >= w - 1 && bottom >= h - 1 && right - left.max(0) <= CORNER && bottom - top.max(0) <= CORNER
        })
    }

    pub struct WebViews {
        shared: Arc<Mutex<Shared>>,
        views: HashMap<String, View>,
        tx: Sender<(String, String)>,
        rx: Receiver<(String, String)>,
        shown: Vec<(String, Rect)>,
        keys: Vec<PageKey>,
        wheels: Vec<PageWheel>,
        notes: Vec<(String, PageNote)>,
        links: Vec<Link>,
        follow: bool,
        hidden_at: Option<std::time::Instant>,
        web: HashMap<String, WebPage>,
        web_tx: Sender<(String, WebEvent)>,
        web_rx: Receiver<(String, WebEvent)>,
        context: Option<WebContext>,
    }

    struct WebPage {
        url: String,
        follow: Arc<AtomicBool>,
        settled: Arc<AtomicBool>,
    }

    fn short(url: &str) -> String {
        url.chars().take(200).collect()
    }

    fn mime(path: &Path) -> &'static str {
        match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
            "html" | "htm" => "text/html; charset=utf-8",
            "js" | "mjs" => "text/javascript; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "json" | "map" => "application/json",
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "ico" => "image/x-icon",
            "woff" => "font/woff",
            "woff2" => "font/woff2",
            "ttf" => "font/ttf",
            "otf" => "font/otf",
            "wasm" => "application/wasm",
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "ogg" | "opus" => "audio/ogg",
            "m4a" | "aac" => "audio/mp4",
            "flac" => "audio/flac",
            "mp4" | "m4v" => "video/mp4",
            "webm" => "video/webm",
            "mov" => "video/quicktime",
            "mkv" => "video/x-matroska",
            "ogv" => "video/ogg",
            "bmp" => "image/bmp",
            "avif" => "image/avif",
            "pdf" => "application/pdf",
            _ => "application/octet-stream",
        }
    }

    fn respond(status: u16, kind: &str, body: Vec<u8>) -> Response<Cow<'static, [u8]>> {
        Response::builder()
            .status(status)
            .header(CONTENT_TYPE, kind)
            .header("Access-Control-Allow-Origin", "*")
            .body(Cow::Owned(body))
            .unwrap_or_else(|_| Response::new(Cow::Borrowed(&[][..])))
    }

    fn serve(shared: &Mutex<Shared>, request: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
        let path = decode(request.uri().path());
        if let Some(handle) = path.strip_prefix("/view/") {
            let mut shared = shared.lock().unwrap();
            let made = shared.made.get(handle).copied().unwrap_or(0);
            shared.served.insert(handle.to_string(), made);
            return match shared.html.get(handle) {
                Some(html) => respond(200, "text/html; charset=utf-8", html.clone().into_bytes()),
                None => respond(404, "text/plain", b"no such view".to_vec()),
            };
        }
        let Some(file) = path.strip_prefix("/file/") else { return respond(404, "text/plain", Vec::new()) };
        let file = PathBuf::from(file);
        let Ok(real) = file.canonicalize() else { return respond(404, "text/plain", Vec::new()) };
        let key = |p: &Path| crate::ext::path_key(&canvas_core::scan::clean_path(p.to_path_buf()).to_string_lossy());
        let real_key = key(&real);
        let allowed = {
            let shared = shared.lock().unwrap();
            shared.files.iter().any(|f| key(f) == real_key)
                || shared.roots.iter().any(|root| {
                    let mut prefix = key(root);
                    prefix.push('/');
                    real_key.starts_with(&prefix)
                })
        };
        if !allowed {
            return respond(403, "text/plain", b"outside the allowed folders".to_vec());
        }
        let range = request.headers().get("Range").and_then(|v| v.to_str().ok()).and_then(parse_range);
        match range {
            Some((from, to)) => serve_range(&real, from, to),
            None => {
                if std::fs::metadata(&real).map(|m| m.len() > MAX_SERVED).unwrap_or(false) {
                    return respond(413, "text/plain", b"file too big".to_vec());
                }
                match std::fs::read(&real) {
                    Ok(bytes) => respond(200, mime(&real), bytes),
                    Err(_) => respond(404, "text/plain", Vec::new()),
                }
            }
        }
    }

    fn parse_range(header: &str) -> Option<(u64, Option<u64>)> {
        let (from, to) = header.trim().strip_prefix("bytes=")?.split(',').next()?.split_once('-')?;
        Some((from.trim().parse().ok()?, to.trim().parse().ok()))
    }

    const MAX_SERVED: u64 = 256 * 1024 * 1024;

    fn serve_range(path: &Path, from: u64, to: Option<u64>) -> Response<Cow<'static, [u8]>> {
        use std::io::{Read, Seek, SeekFrom};
        const PIECE: u64 = 4 * 1024 * 1024;
        let Ok(mut file) = std::fs::File::open(path) else { return respond(404, "text/plain", Vec::new()) };
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        if size > MAX_SERVED {
            return respond(413, "text/plain", b"file too big".to_vec());
        }
        if from >= size {
            return Response::builder()
                .status(416)
                .header("Content-Range", format!("bytes */{size}"))
                .body(Cow::Borrowed(&[][..]))
                .unwrap_or_else(|_| Response::new(Cow::Borrowed(&[][..])));
        }
        let last = to.unwrap_or(u64::MAX).min(size - 1).min(from + PIECE - 1);
        let mut bytes = vec![0u8; (last - from + 1) as usize];
        if file.seek(SeekFrom::Start(from)).is_err() || file.read_exact(&mut bytes).is_err() {
            return respond(404, "text/plain", Vec::new());
        }
        Response::builder()
            .status(206)
            .header(CONTENT_TYPE, mime(path))
            .header("Accept-Ranges", "bytes")
            .header("Content-Range", format!("bytes {from}-{last}/{size}"))
            .header("Access-Control-Allow-Origin", "*")
            .body(Cow::Owned(bytes))
            .unwrap_or_else(|_| Response::new(Cow::Borrowed(&[][..])))
    }

    fn bounds(r: Rect) -> wry::Rect {
        wry::Rect {
            position: PhysicalPosition::new(r.x.round() as i32, r.y.round() as i32).into(),
            size: PhysicalSize::new(r.w.round().max(1.0) as u32, r.h.round().max(1.0) as u32).into(),
        }
    }

    impl WebViews {
        pub fn new() -> Self {
            let (tx, rx) = mpsc::channel();
            let (web_tx, web_rx) = mpsc::channel();
            WebViews {
                shared: Default::default(),
                views: HashMap::new(),
                tx,
                rx,
                shown: Vec::new(),
                keys: Vec::new(),
                wheels: Vec::new(),
                notes: Vec::new(),
                links: Vec::new(),
                follow: true,
                hidden_at: None,
                web: HashMap::new(),
                web_tx,
                web_rx,
                context: None,
            }
        }

        pub fn set_roots(&mut self, roots: Vec<PathBuf>) {
            self.shared.lock().unwrap().roots = roots.into_iter().map(|r| r.canonicalize().unwrap_or(r)).collect();
        }

        pub fn allow_file(&mut self, file: &Path) {
            let file = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
            let mut shared = self.shared.lock().unwrap();
            if !shared.files.contains(&file) {
                shared.files.push(file);
                if shared.files.len() > 64 {
                    shared.files.remove(0);
                }
            }
        }

        pub fn set_html(&mut self, handle: &str, html: String) {
            {
                let mut shared = self.shared.lock().unwrap();
                shared.html.insert(handle.to_string(), html);
                *shared.made.entry(handle.to_string()).or_insert(0) += 1;
            }
            if let Some(view) = self.views.get_mut(handle) {
                view.ready = false;
                view.queued.clear();
                view.back = None;
                let _ = view.web.load_url(&format!("{ORIGIN}/view/{handle}"));
            }
        }

        pub fn has_html(&self, handle: &str) -> bool {
            self.shared.lock().unwrap().html.contains_key(handle)
        }

        pub fn post(&mut self, handle: &str, message: &Value) {
            let script = format!("window.postMessage({message}, '*')");
            match self.views.get_mut(handle) {
                Some(view) if view.ready => {
                    let _ = view.web.evaluate_script(&script);
                }
                Some(view) => view.queued.push(script),
                None => {}
            }
        }

        pub fn run_in(&mut self, handle: &str, script: &str) {
            if let Some(view) = self.views.get(handle) {
                let _ = view.web.evaluate_script(script);
            }
        }

        /// Gives a page the colour of the panel or card it is in, once it is loaded (and again after a reload).
        pub fn backdrop(&mut self, handle: &str, colour: &str) {
            let Some(view) = self.views.get_mut(handle).filter(|view| view.ready) else { return };
            if view.back.as_deref() != Some(colour) {
                let _ = view
                    .web
                    .evaluate_script(&format!("window.__codeCanvasBack && window.__codeCanvasBack('{colour}')"));
                view.back = Some(colour.to_string());
            }
        }

        pub fn run(&mut self, script: &str) {
            for (handle, _) in self.shown.iter().filter(|(handle, _)| !self.web.contains_key(handle)) {
                if let Some(view) = self.views.get(handle) {
                    let _ = view.web.evaluate_script(script);
                }
            }
        }

        pub fn veil(&mut self, handle: &str, veiled: bool) {
            if let Some(view) = self.views.get_mut(handle) {
                view.veiled = veiled;
            }
        }

        pub fn close(&mut self, handle: &str) {
            self.views.remove(handle);
            self.web.remove(handle);
            self.shared.lock().unwrap().html.remove(handle);
            self.shown.retain(|(shown, _)| shown != handle);
        }

        pub fn show(&mut self, window: &winit::window::Window, targets: &[(&str, Rect, Vec<Rect>)]) -> bool {
            let corner = (CARD_ROUND * window.scale_factor()) as f32;
            let targets: Vec<(&str, Rect, Vec<[i32; 4]>)> = targets
                .iter()
                .map(|(handle, area, covers)| (*handle, above_the_corners(*area, corner), covers))
                .filter_map(|(handle, area, covers)| Some((handle, area, holes_in(area, covers)?)))
                .collect();
            let (kept, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.shown)
                .into_iter()
                .partition(|(shown, _)| targets.iter().any(|(wanted, ..)| wanted == shown));
            let mut waits = false;
            for (handle, area, holes) in targets {
                if !self.views.contains_key(handle) {
                    let web = self.web.contains_key(handle);
                    if !web && !self.has_html(handle) {
                        continue;
                    }
                    if self.hidden_at.is_some_and(|at| at.elapsed() < HIDE_SETTLES) {
                        waits = true;
                        continue;
                    }
                    let made = match web {
                        true => self.create_web(window, handle, area),
                        false => self.create(window, handle, area),
                    };
                    match made {
                        Ok(made) => {
                            let theme = canvas_render::theme::revision();
                            let view = View {
                                web: made,
                                ready: web,
                                queued: Vec::new(),
                                theme,
                                holes: Vec::new(),
                                veiled: false,
                                back: None,
                            };
                            self.views.insert(handle.to_string(), view);
                        }
                        Err(e) => {
                            log::error!("webview {handle} could not be created: {e}");
                            continue;
                        }
                    }
                }
                let placed = kept.iter().find(|(shown, _)| shown == handle).map(|(_, at)| *at);
                if let Some(view) = self.views.get_mut(handle) {
                    if placed != Some(area) {
                        let _ = view.web.set_bounds(bounds(area));
                    }
                    let holes = if view.veiled { vec![[0, 0, FAR, FAR]] } else { holes };
                    if view.holes != holes {
                        cut_out(&view.web, &holes);
                        view.holes = holes;
                    }
                    if placed.is_none() {
                        let _ = view.web.set_visible(true);
                    }
                }
                self.shown.push((handle.to_string(), area));
            }
            for (handle, _) in gone {
                if let Some(view) = self.views.get(&handle) {
                    log::info!("a page goes out of sight: {handle}");
                    let _ = view.web.set_visible(false);
                    self.hidden_at = Some(std::time::Instant::now());
                }
            }
            waits
        }

        fn create(&self, window: &winit::window::Window, handle: &str, area: Rect) -> wry::Result<WebView> {
            let shared = self.shared.clone();
            let (tx, owner) = (self.tx.clone(), handle.to_string());
            WebViewBuilder::new()
                .with_bounds(bounds(area))
                .with_https_scheme(true)
                .with_asynchronous_custom_protocol("ccres".into(), move |_id, request, responder| {
                    let shared = shared.clone();
                    std::thread::spawn(move || responder.respond(serve(&shared, &request)));
                })
                .with_initialization_script(format!(
                    "window.__ccTheme = {};\nwindow.__ccFollow = {};\n{INIT_JS}",
                    theme_json(),
                    self.follow
                ))
                .with_browser_accelerator_keys(false)
                .with_new_window_req_handler({
                    let (tx, owner) = (self.tx.clone(), handle.to_string());
                    move |url: String, _| {
                        let web = url.starts_with("https://") || url.starts_with("http://");
                        if opens_links(&owner) && web {
                            let _ = tx.send((owner.clone(), serde_json::json!({ "navigate": url }).to_string()));
                            crate::ext::wake_ui();
                        } else {
                            log::warn!("the page {owner} was kept from opening a window on {}", short(&url));
                        }
                        NewWindowResponse::Deny
                    }
                })
                .with_navigation_handler({
                    let (tx, owner) = (self.tx.clone(), handle.to_string());
                    move |url: String| {
                        if own_page(&url, &owner) {
                            return true;
                        }
                        let web = url.starts_with("https://") || url.starts_with("http://");
                        if opens_links(&owner) && web {
                            let _ = tx.send((owner.clone(), serde_json::json!({ "navigate": url }).to_string()));
                            crate::ext::wake_ui();
                        } else {
                            log::warn!(
                                "the page {owner} was kept from going to {}",
                                url.chars().take(200).collect::<String>()
                            );
                        }
                        false
                    }
                })
                .with_ipc_handler(move |request: Request<String>| {
                    let source = request.uri().to_string();
                    if !own_page(&source, &owner) {
                        log::warn!(
                            "a message to the app from {} was refused: not the page of {owner}",
                            source.chars().take(200).collect::<String>()
                        );
                        return;
                    }
                    let _ = tx.send((owner.clone(), request.body().clone()));
                    crate::ext::wake_ui();
                })
                .with_background_color({
                    let [r, g, b, _] = canvas_render::theme::unpack(canvas_render::theme::get().card);
                    (r, g, b, 255)
                })
                .with_url(format!("{ORIGIN}/view/{handle}"))
                .build_as_child(window)
        }

        fn create_web(&mut self, window: &winit::window::Window, handle: &str, area: Rect) -> wry::Result<WebView> {
            let Some(page) = self.web.get(handle) else { return Err(wry::Error::MessageSender) };
            let (url, follow, settled) = (page.url.clone(), page.follow.clone(), page.settled.clone());
            settled.store(false, Ordering::Relaxed);
            let send = {
                let (tx, owner) = (self.web_tx.clone(), handle.to_string());
                move |event: WebEvent| {
                    let _ = tx.send((owner.clone(), event));
                    crate::ext::wake_ui();
                }
            };
            let context =
                self.context.get_or_insert_with(|| WebContext::new(Some(crate::session::data_dir().join("web-pages"))));
            let owner = handle.to_string();
            WebViewBuilder::new_with_web_context(context)
                .with_bounds(bounds(area))
                .with_focused(false)
                .with_devtools(false)
                .with_browser_accelerator_keys(false)
                .with_initialization_script(WEB_JS)
                .with_navigation_handler({
                    let (send, settled, owner) = (send.clone(), settled.clone(), owner.clone());
                    move |url: String| match web_way(
                        &url,
                        settled.load(Ordering::Relaxed),
                        follow.load(Ordering::Relaxed),
                    ) {
                        Way::Load => true,
                        Way::Child => {
                            send(WebEvent::Opens(url));
                            false
                        }
                        Way::Refuse => {
                            log::warn!("the web page {owner} was kept from going to {}", short(&url));
                            false
                        }
                    }
                })
                .with_new_window_req_handler({
                    let (send, owner) = (send.clone(), owner.clone());
                    move |url: String, _| {
                        match crate::web_card::allowed(&url) {
                            true => send(WebEvent::Opens(url)),
                            false => log::warn!("the web page {owner} was kept from opening {}", short(&url)),
                        }
                        NewWindowResponse::Deny
                    }
                })
                .with_download_started_handler({
                    let owner = owner.clone();
                    move |url: String, _: &mut PathBuf| {
                        log::warn!("the web page {owner} was kept from downloading {}", short(&url));
                        false
                    }
                })
                .with_permission_handler({
                    let owner = owner.clone();
                    move |kind| {
                        log::warn!("the web page {owner} was refused the permission {kind:?}");
                        PermissionResponse::Deny
                    }
                })
                .with_document_title_changed_handler({
                    let send = send.clone();
                    move |title: String| send(WebEvent::Title(title))
                })
                .with_on_page_load_handler(move |event, url: String| match event {
                    PageLoadEvent::Started => send(WebEvent::Address(url)),
                    PageLoadEvent::Finished => {
                        settled.store(true, Ordering::Relaxed);
                        send(WebEvent::Loaded(url));
                    }
                })
                .with_background_color((255, 255, 255, 255))
                .with_url(url)
                .build_as_child(window)
        }

        pub fn open_web(&mut self, handle: &str, url: &str, follow_here: bool) {
            match self.web.get(handle) {
                Some(page) => page.follow.store(follow_here, Ordering::Relaxed),
                None => {
                    let page = WebPage {
                        url: url.to_string(),
                        follow: Arc::new(AtomicBool::new(follow_here)),
                        settled: Arc::new(AtomicBool::new(false)),
                    };
                    self.web.insert(handle.to_string(), page);
                }
            }
        }

        pub fn is_web(&self, handle: &str) -> bool {
            self.web.contains_key(handle)
        }

        pub fn web_load(&mut self, handle: &str, url: &str) {
            if !crate::web_card::allowed(url) {
                return;
            }
            let Some(page) = self.web.get_mut(handle) else { return };
            page.url = url.to_string();
            page.settled.store(false, Ordering::Relaxed);
            if let Some(view) = self.views.get(handle) {
                let _ = view.web.load_url(url);
            }
        }

        pub fn web_go(&mut self, handle: &str, go: WebGo) {
            let (Some(page), Some(view)) = (self.web.get(handle), self.views.get(handle)) else { return };
            page.settled.store(false, Ordering::Relaxed);
            let _ = match go {
                WebGo::Back => view.web.go_back(),
                WebGo::Forward => view.web.go_forward(),
                WebGo::Reload => view.web.reload(),
            };
        }

        pub fn web_text(&mut self, handle: &str) {
            let Some(view) = self.views.get(handle) else { return };
            let (tx, owner) = (self.web_tx.clone(), handle.to_string());
            let _ = view.web.evaluate_script_with_callback(
                "document.body ? document.body.innerText : ''",
                move |json: String| {
                    let text = serde_json::from_str::<String>(&json).unwrap_or_default();
                    let _ = tx.send((owner.clone(), WebEvent::Text(crate::web_card::page_text(&text))));
                    crate::ext::wake_ui();
                },
            );
        }

        pub fn take_web(&mut self) -> Vec<(String, WebEvent)> {
            let mut out = Vec::new();
            while let Ok((handle, event)) = self.web_rx.try_recv() {
                if let (Some(page), WebEvent::Loaded(url)) = (self.web.get_mut(&handle), &event) {
                    page.url = url.clone();
                }
                out.push((handle, event));
            }
            out
        }

        pub fn capture(&self, handle: &str) -> Option<egui::ColorImage> {
            let view = self.views.get(handle).filter(|view| self.web.contains_key(handle) && !view.veiled)?;
            let picture = picture_of(view.web.hwnd().0)?;
            let [w, h] = picture.size;
            if !only_its_corner(&view.holes, w as i32, h as i32) {
                return None;
            }
            (!crate::web_card::blank(&picture)).then_some(picture)
        }

        pub fn set_follow(&mut self, follow: bool) {
            self.follow = follow;
            let script = format!("window.__codeCanvasFollow && window.__codeCanvasFollow({follow})");
            for (_, view) in self.views.iter().filter(|(handle, _)| !self.web.contains_key(*handle)) {
                let _ = view.web.evaluate_script(&script);
            }
        }

        pub fn retheme(&mut self) {
            let revision = canvas_render::theme::revision();
            if self.views.iter().all(|(handle, v)| v.theme == revision || self.web.contains_key(handle)) {
                return;
            }
            let script = format!("window.__codeCanvasTheme && window.__codeCanvasTheme({})", theme_json());
            let web = &self.web;
            let due = |(handle, v): &(&String, &mut View)| v.ready && v.theme != revision && !web.contains_key(*handle);
            for (_, view) in self.views.iter_mut().filter(due) {
                view.theme = revision;
                let _ = view.web.evaluate_script(&script);
            }
        }

        pub fn poll(&mut self) -> Vec<PageMessage> {
            let mut out = Vec::new();
            while let Ok((handle, body)) = self.rx.try_recv() {
                let Ok(v) = serde_json::from_str::<Value>(&body) else { continue };
                if v.get("ready").is_some() {
                    let behind = {
                        let shared = self.shared.lock().unwrap();
                        shared.made.get(&handle).copied().unwrap_or(0)
                            > shared.served.get(&handle).copied().unwrap_or(0)
                    };
                    if let Some(view) = self.views.get_mut(&handle) {
                        if behind {
                            // It was set again while this page was loading: show the newer one.
                            let _ = view.web.load_url(&format!("{ORIGIN}/view/{handle}"));
                            continue;
                        }
                        view.ready = true;
                        for script in view.queued.drain(..) {
                            let _ = view.web.evaluate_script(&script);
                        }
                    }
                } else if let Some(url) = v.get("navigate").and_then(Value::as_str) {
                    if opens_links(&handle) {
                        self.links.push(Link { url: url.to_string(), outside: false });
                    }
                } else if let Some(url) = v.get("outside").and_then(Value::as_str) {
                    let web = url.starts_with("https://") || url.starts_with("http://");
                    if opens_links(&handle) && web {
                        self.links.push(Link { url: url.to_string(), outside: true });
                    }
                } else if let Some(w) = v.get("wheel") {
                    let number = |v: Option<&Value>| v.and_then(Value::as_f64).unwrap_or(0.0) as f32;
                    let flag = |name: &str| w.get(name).and_then(Value::as_bool).unwrap_or(false);
                    self.wheels.push(PageWheel {
                        page: handle,
                        moved: [number(w.get("x")), number(w.get("y"))],
                        at: [number(w.pointer("/at/0")), number(w.pointer("/at/1"))],
                        ctrl: flag("ctrl"),
                        shift: flag("shift"),
                    });
                } else if let Some(still) = v.get("still").and_then(Value::as_str) {
                    self.notes.push((handle, PageNote::Still(still.to_string())));
                } else if v.get("settled").is_some() {
                    self.notes.push((handle, PageNote::Settled));
                } else if let Some(message) = v.get("message") {
                    out.push((handle, message.clone()));
                } else if let Some(k) = v.get("key") {
                    let flag = |name: &str| k.get(name).and_then(Value::as_bool).unwrap_or(false);
                    if let Some(key) = k.get("key").and_then(Value::as_str) {
                        self.keys.push(PageKey {
                            key: key.to_string(),
                            ctrl: flag("ctrl"),
                            shift: flag("shift"),
                            alt: flag("alt"),
                        });
                    }
                }
            }
            out
        }

        pub fn take_keys(&mut self) -> Vec<PageKey> {
            std::mem::take(&mut self.keys)
        }

        pub fn take_wheels(&mut self) -> Vec<PageWheel> {
            std::mem::take(&mut self.wheels)
        }

        pub fn take_notes(&mut self) -> Vec<(String, PageNote)> {
            std::mem::take(&mut self.notes)
        }

        pub fn take_links(&mut self) -> Vec<Link> {
            std::mem::take(&mut self.links)
        }

        pub fn focus_page(&self) {
            if let Some(view) = self.shown.first().and_then(|(handle, _)| self.views.get(handle)) {
                let _ = view.web.focus();
            }
        }

        pub fn focus_app(&self) {
            let shown = self.shown.first().and_then(|(handle, _)| self.views.get(handle));
            if let Some(view) = shown.or_else(|| self.views.values().next()) {
                let _ = view.web.focus_parent();
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_page_with_only_its_resize_grip_cut_out_can_be_pictured() {
            assert!(only_its_corner(&[], 788, 544));
            assert!(only_its_corner(&[[773, 530, 788, 544]], 788, 544), "the card's own grip in the corner");
            assert!(!only_its_corner(&[[773, 530, 788, 544], [0, 0, 300, 40]], 788, 544), "a menu over the page");
            assert!(!only_its_corner(&[[300, 200, 314, 214]], 788, 544), "a small cover inside the page");
            assert!(!only_its_corner(&[[600, 400, 788, 544]], 788, 544), "a big cover in the corner");
        }

        #[test]
        fn what_floats_over_a_page_is_cut_out_of_it() {
            let page = Rect::new(100.0, 50.0, 800.0, 600.0);
            let toolbar = Rect::new(60.0, 600.0, 340.0, 40.0);
            let elsewhere = Rect::new(0.0, 0.0, 90.0, 40.0);
            assert_eq!(holes_in(page, &[]), Some(Vec::new()));
            assert_eq!(holes_in(page, &[elsewhere]), Some(Vec::new()));
            assert_eq!(
                holes_in(page, &[toolbar, elsewhere, toolbar]),
                Some(vec![[-40, 550, 300, 590]]),
                "the hole keeps the cover's own edges, past the page too, so its round corners fall on the cover's"
            );
            let whole_window = Rect::new(0.0, 0.0, 1706.0, 920.0);
            assert_eq!(holes_in(page, &[toolbar, whole_window]), None, "nothing of it is left to see");
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::PathBuf;

    use canvas_core::Rect;
    use serde_json::Value;

    use super::{Link, PageKey, PageMessage, PageNote, PageWheel, WebEvent, WebGo};

    pub struct WebViews;

    impl WebViews {
        pub fn new() -> Self {
            WebViews
        }
        pub fn set_roots(&mut self, _roots: Vec<PathBuf>) {}
        pub fn allow_file(&mut self, _file: &std::path::Path) {}
        pub fn set_html(&mut self, _handle: &str, _html: String) {}
        pub fn has_html(&self, _handle: &str) -> bool {
            true
        }
        pub fn post(&mut self, _handle: &str, _message: &Value) {}
        pub fn close(&mut self, _handle: &str) {}
        pub fn veil(&mut self, _handle: &str, _veiled: bool) {}
        pub fn run(&mut self, _script: &str) {}
        pub fn run_in(&mut self, _handle: &str, _script: &str) {}
        pub fn backdrop(&mut self, _handle: &str, _colour: &str) {}
        pub fn show(&mut self, _window: &winit::window::Window, _targets: &[(&str, Rect, Vec<Rect>)]) -> bool {
            false
        }
        pub fn poll(&mut self) -> Vec<PageMessage> {
            Vec::new()
        }
        pub fn take_keys(&mut self) -> Vec<PageKey> {
            Vec::new()
        }
        pub fn take_wheels(&mut self) -> Vec<PageWheel> {
            Vec::new()
        }
        pub fn take_notes(&mut self) -> Vec<(String, PageNote)> {
            Vec::new()
        }
        pub fn take_links(&mut self) -> Vec<Link> {
            Vec::new()
        }
        pub fn open_web(&mut self, _handle: &str, _url: &str, _follow_here: bool) {}
        pub fn is_web(&self, _handle: &str) -> bool {
            false
        }
        pub fn web_load(&mut self, _handle: &str, _url: &str) {}
        pub fn web_go(&mut self, _handle: &str, _go: WebGo) {}
        pub fn web_text(&mut self, _handle: &str) {}
        pub fn take_web(&mut self) -> Vec<(String, WebEvent)> {
            Vec::new()
        }
        pub fn capture(&self, _handle: &str) -> Option<egui::ColorImage> {
            None
        }
        pub fn focus_app(&self) {}
        pub fn focus_page(&self) {}
        pub fn retheme(&mut self) {}
        pub fn set_follow(&mut self, _follow: bool) {}
    }
}

pub use platform::WebViews;

pub const AVAILABLE: bool = cfg!(windows);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_page_of_its_own_speaks_for_a_webview() {
        assert!(own_page("https://ccres.localhost/view/w1", "w1"));
        assert!(own_page("https://ccres.localhost/view/w1#top", "w1"));
        assert!(own_page("https://ccres.localhost/view/w1?x=1", "w1"));
        assert!(own_page("https://ccres.localhost/view/claude%2Esidebar", "claude.sidebar"));
        assert!(!own_page("https://ccres.localhost/view/w2", "w1"), "another webview's page");
        assert!(!own_page("https://ccres.localhost/view/w1/more", "w1"));
        assert!(!own_page("https://ccres.localhost/file/C:/repo/page.html", "w1"), "a file of the folder");
        assert!(!own_page("https://evil.example/view/w1", "w1"));
        assert!(!own_page("https://ccres.localhost.evil.example/view/w1", "w1"));
        assert!(!own_page("http://ccres.localhost/view/w1", "w1"));
        assert!(!own_page("", "w1"));
    }

    #[test]
    fn a_web_page_card_loads_only_the_web_and_sends_links_to_new_cards() {
        assert_eq!(web_way("https://docs.rs", false, false), Way::Load, "the first page and its redirects");
        assert_eq!(web_way("https://docs.rs/x", true, false), Way::Child, "a link once the page is loaded");
        assert_eq!(web_way("https://docs.rs/x", true, true), Way::Load, "follow here");
        assert_eq!(web_way("about:blank", true, true), Way::Load);
        for refused in ["file:///C:/x", "ccres://localhost/view/x", "javascript:x"] {
            assert_eq!(web_way(refused, false, true), Way::Refuse, "{refused}");
        }
    }
}
