use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::Value;

pub const REPOSITORY: &str = "sebastian642431/hawk-canvas";
const FORMER_REPOSITORY: &str = "sebastian642431/code-canvas";
/// The program in a release; releases from before the name Hawk Canvas carry only the second.
const ASSETS: [&str; 2] = ["hawk-canvas.exe", "code-canvas.exe"];
const EVERY: Duration = Duration::from_secs(6 * 3600);

pub fn current() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| {
        std::env::var("CODE_CANVAS_PRETEND_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string())
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub page: String,
    pub download: Option<String>,
    pub sha256: Option<String>,
    pub sha256_url: Option<String>,
}

fn hex_digest(text: &str) -> Option<String> {
    let hex = text.trim().strip_prefix("sha256:").unwrap_or(text.trim());
    let hex = hex.split_whitespace().next()?;
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
}

fn sha256_of(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn numbers(version: &str) -> Vec<u64> {
    let core = version.trim().trim_start_matches('v').split(['-', '+']).next().unwrap_or("");
    core.split('.').map_while(|part| part.parse().ok()).collect()
}

pub fn newer(current: &str, candidate: &str) -> bool {
    let pre_release = candidate.split('+').next().unwrap_or("").contains('-');
    let (now, then) = (numbers(current), numbers(candidate));
    !pre_release && !then.is_empty() && then > now
}

pub fn parse_release(json: &Value) -> Option<Release> {
    let text = |key: &str| json.get(key).and_then(Value::as_str);
    if json.get("draft").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let version = text("tag_name")?.trim_start_matches('v').to_string();
    let wanted = format!("https://github.com/{REPOSITORY}/releases/download/");
    let former = format!("https://github.com/{FORMER_REPOSITORY}/releases/download/");
    let assets = json.get("assets").and_then(Value::as_array).map_or(&[][..], |assets| assets.as_slice());
    let from_here = |url: &&str| url.starts_with(&wanted) || url.starts_with(&former);
    let chosen = ASSETS.iter().find_map(|name| {
        assets.iter().filter(|a| a.get("name").and_then(Value::as_str) == Some(*name)).find_map(|a| {
            let url = a.get("browser_download_url").and_then(Value::as_str).filter(from_here)?;
            let digest = a.get("digest").and_then(Value::as_str).and_then(hex_digest);
            Some((*name, url.to_string(), digest))
        })
    });
    let sha256_url = chosen.as_ref().and_then(|(name, _, _)| {
        let wanted = format!("{name}.sha256");
        assets
            .iter()
            .filter(|a| a.get("name").and_then(Value::as_str) == Some(wanted.as_str()))
            .filter_map(|a| a.get("browser_download_url").and_then(Value::as_str))
            .find(from_here)
            .map(str::to_string)
    });
    let (download, sha256) = match chosen {
        Some((_, url, digest)) => (Some(url), digest),
        None => (None, None),
    };
    let page =
        text("html_url").map(str::to_string).unwrap_or_else(|| format!("https://github.com/{REPOSITORY}/releases"));
    let listed = cfg!(windows);
    Some(Release {
        version,
        page,
        download: download.filter(|_| listed),
        sha256: sha256.filter(|_| listed),
        sha256_url: sha256_url.filter(|_| listed),
    })
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(600))).build().into()
}

const USER_AGENT: &str = concat!("hawk-canvas/", env!("CARGO_PKG_VERSION"));

fn latest() -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
    let mut response = agent()
        .get(&url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?;
    let body = response.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let json: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    parse_release(&json).ok_or_else(|| "no release".to_string())
}

const ASIDES: usize = 8;

fn aside(exe: &Path, nth: usize) -> PathBuf {
    match nth {
        0 => exe.with_extension("old.exe"),
        nth => exe.with_extension(format!("old-{nth}.exe")),
    }
}

pub fn swap(exe: &Path, fresh: &Path) -> Result<(), String> {
    let mut failed = String::new();
    for old in (0..ASIDES).map(|nth| aside(exe, nth)) {
        let _ = std::fs::remove_file(&old);
        match std::fs::rename(exe, &old) {
            Ok(()) => {
                if let Err(e) = std::fs::rename(fresh, exe) {
                    let _ = std::fs::rename(&old, exe);
                    return Err(format!("the new version could not be put in place: {e}"));
                }
                return Ok(());
            }
            Err(e) => failed = e.to_string(),
        }
    }
    Err(format!("the running program could not be moved aside: {failed}"))
}

pub fn clean_up() {
    if let Ok(exe) = std::env::current_exe() {
        for nth in 0..ASIDES {
            let _ = std::fs::remove_file(aside(&exe, nth));
        }
        let fresh = exe.with_extension("new.exe");
        let age = std::fs::metadata(&fresh).and_then(|file| file.modified()).ok().and_then(|at| at.elapsed().ok());
        if age.is_some_and(|age| age > std::time::Duration::from_secs(3600)) {
            let _ = std::fs::remove_file(fresh);
        }
    }
}

fn expected_hash(release: &Release) -> Result<String, String> {
    if let Some(hash) = &release.sha256 {
        return Ok(hash.clone());
    }
    let url = release.sha256_url.as_deref().ok_or("this release publishes no checksum, so it is not installed")?;
    let mut response = agent().get(url).header("User-Agent", USER_AGENT).call().map_err(|e| e.to_string())?;
    let text = response.body_mut().with_config().limit(4096).read_to_string().map_err(|e| e.to_string())?;
    hex_digest(&text).ok_or_else(|| "the checksum published with the release is not readable".to_string())
}

fn install(release: &Release) -> Result<PathBuf, String> {
    use std::io::Read;
    let url = release.download.as_deref().ok_or("this release has no program for this system")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let fresh = exe.with_extension("new.exe");
    let mut response = agent().get(url).header("User-Agent", USER_AGENT).call().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    const LIMIT: u64 = 400 * 1024 * 1024;
    response.body_mut().as_reader().take(LIMIT).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() < 1024 * 1024 || !bytes.starts_with(b"MZ") {
        return Err("what was downloaded is not the program".to_string());
    }
    let expected = expected_hash(release)?;
    if sha256_of(&bytes) != expected {
        return Err("what was downloaded does not match the checksum published with the release".to_string());
    }
    std::fs::write(&fresh, &bytes).map_err(|e| format!("the download could not be saved: {e}"))?;
    swap(&exe, &fresh)?;
    Ok(exe)
}

fn openable(target: &str) -> Option<String> {
    if target.is_empty() || target.chars().any(char::is_control) {
        return None;
    }
    let lower = target.to_ascii_lowercase();
    if ["http://", "https://", "mailto:"].iter().any(|scheme| lower.starts_with(scheme)) {
        return Some(target.to_string());
    }
    let path = std::path::absolute(Path::new(target)).ok()?;
    path.exists().then(|| path.to_string_lossy().into_owned())
}

#[cfg(windows)]
fn launch(target: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |text: &str| std::ffi::OsStr::new(text).encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let (verb, target) = (wide("open"), wide(target));
    let code = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if code as usize > 32 {
        Ok(())
    } else {
        Err(format!("the system answered {}", code as usize))
    }
}

#[cfg(not(windows))]
fn launch(target: &str) -> Result<(), String> {
    let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    std::process::Command::new(program).arg(target).spawn().map(|_| ()).map_err(|e| e.to_string())
}

pub fn open_page(target: &str) {
    let Some(target) = openable(target) else {
        log::warn!("not opening {target:?}: it is neither a web address, a mail address nor an existing path");
        return;
    };
    if let Err(e) = launch(&target) {
        log::warn!("could not open {target}: {e}");
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum State {
    #[default]
    Unknown,
    Checking,
    UpToDate,
    Available(String),
    Installing(String),
    Failed(String),
}

pub enum News {
    Available(Release),
    UpToDate,
    CheckFailed(String),
    Installed(PathBuf),
    Failed(String),
}

pub struct Updater {
    enabled: bool,
    checked: Option<Instant>,
    check: Option<Receiver<Result<Release, String>>>,
    installing: Option<Receiver<Result<PathBuf, String>>>,
    pub offer: Option<Release>,
    told: Option<String>,
    asked: bool,
    last: Option<Result<(), String>>,
    waker: fn(),
}

impl Updater {
    pub fn new(enabled: bool, waker: fn()) -> Self {
        Updater {
            enabled,
            checked: None,
            check: None,
            installing: None,
            offer: None,
            told: None,
            asked: false,
            last: None,
            waker,
        }
    }

    pub fn check_now(&mut self) {
        self.checked = None;
        self.told = None;
        self.asked = true;
    }

    pub fn state(&self) -> State {
        if self.installing.is_some() {
            return State::Installing(self.offer.as_ref().map(|r| r.version.clone()).unwrap_or_default());
        }
        if self.check.is_some() {
            return State::Checking;
        }
        match (&self.offer, &self.last) {
            (Some(release), _) => State::Available(release.version.clone()),
            (None, Some(Ok(()))) => State::UpToDate,
            (None, Some(Err(why))) => State::Failed(why.clone()),
            (None, None) => State::Unknown,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn poll(&mut self) -> Option<News> {
        if let Some(rx) = &self.installing {
            if let Ok(done) = rx.try_recv() {
                self.installing = None;
                return Some(match done {
                    Ok(exe) => News::Installed(exe),
                    Err(why) => News::Failed(why),
                });
            }
        }
        if let Some(rx) = &self.check {
            if let Ok(found) = rx.try_recv() {
                self.check = None;
                let asked = std::mem::take(&mut self.asked);
                match found {
                    Ok(release) if newer(current(), &release.version) => {
                        let fresh = self.told.as_deref() != Some(release.version.as_str());
                        self.offer = Some(release.clone());
                        self.last = Some(Ok(()));
                        if fresh {
                            self.told = Some(release.version.clone());
                            return Some(News::Available(release));
                        }
                    }
                    Ok(_) => {
                        self.offer = None;
                        self.last = Some(Ok(()));
                        if asked {
                            return Some(News::UpToDate);
                        }
                    }
                    Err(why) => {
                        log::debug!("looking for updates: {why}");
                        self.last = Some(Err(why.clone()));
                        if asked {
                            return Some(News::CheckFailed(why));
                        }
                    }
                }
            }
        }
        let due = self.checked.is_none_or(|at| at.elapsed() > EVERY);
        if (self.enabled || self.asked) && due && self.check.is_none() {
            self.checked = Some(Instant::now());
            let (tx, rx) = mpsc::channel();
            let waker = self.waker;
            std::thread::spawn(move || {
                let _ = tx.send(latest());
                waker();
            });
            self.check = Some(rx);
        }
        None
    }

    pub fn install(&mut self) -> bool {
        let Some(release) = self.offer.clone().filter(|_| self.installing.is_none()) else { return false };
        let (tx, rx) = mpsc::channel();
        let waker = self.waker;
        std::thread::spawn(move || {
            let _ = tx.send(install(&release));
            waker();
        });
        self.installing = Some(rx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn which_version_is_newer() {
        assert!(newer("0.1.0", "0.2.0"));
        assert!(newer("0.1.9", "0.1.10"));
        assert!(newer("0.9.9", "v1.0.0"));
        assert!(!newer("0.2.0", "0.2.0"));
        assert!(!newer("0.2.0", "0.1.9"));
        assert!(!newer("0.2.0", "0.3.0-rc.1"));
        assert!(!newer("0.2.0", "nightly"));
        assert!(!current().is_empty());
    }

    #[test]
    fn a_release_from_githubs_answer() {
        let answer = json!({
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/sebastian642431/hawk-canvas/releases/tag/v0.2.0",
            "draft": false,
            "assets": [
                { "name": "code-canvas-windows-x64.zip", "browser_download_url": "https://github.com/sebastian642431/hawk-canvas/releases/download/v0.2.0/code-canvas-windows-x64.zip" },
                { "name": "hawk-canvas.exe", "browser_download_url": "https://github.com/sebastian642431/hawk-canvas/releases/download/v0.2.0/hawk-canvas.exe" }
            ]
        });
        let release = parse_release(&answer).unwrap();
        assert_eq!(release.version, "0.2.0");
        assert_eq!(release.sha256, None);
        assert!(release.page.ends_with("/tag/v0.2.0"));
        if cfg!(windows) {
            assert!(release.download.unwrap().ends_with("/v0.2.0/hawk-canvas.exe"));
        }

        let elsewhere = json!({ "tag_name": "v9.0.0", "assets": [
            { "name": "hawk-canvas.exe", "browser_download_url": "https://example.com/hawk-canvas.exe" }
        ]});
        assert_eq!(parse_release(&elsewhere).unwrap().download, None);

        let former = json!({ "tag_name": "v0.1.0", "assets": [
            { "name": "hawk-canvas.exe", "browser_download_url": "https://github.com/sebastian642431/code-canvas/releases/download/v0.1.0/hawk-canvas.exe" }
        ]});
        assert_eq!(parse_release(&former).unwrap().download.is_some(), cfg!(windows));

        let both = |names: &[&str]| {
            let base = "https://github.com/sebastian642431/hawk-canvas/releases/download/v1.0.0/";
            let assets: Vec<Value> = names
                .iter()
                .map(|name| json!({ "name": name, "browser_download_url": format!("{base}{name}") }))
                .collect();
            parse_release(&json!({ "tag_name": "v1.0.0", "assets": assets })).unwrap().download
        };
        if cfg!(windows) {
            let new_first = both(&["code-canvas.exe", "hawk-canvas.exe"]).unwrap();
            assert!(new_first.ends_with("/hawk-canvas.exe"), "the program of its new name is taken first");
            let old_only = both(&["code-canvas.exe"]).unwrap();
            assert!(old_only.ends_with("/code-canvas.exe"), "a release from before the new name still updates");
        }
        assert_eq!(parse_release(&json!({ "tag_name": "v1.0.0", "draft": true })), None);
        assert_eq!(parse_release(&json!({ "message": "Not Found" })), None);
    }

    #[test]
    fn the_checksum_file_of_the_release_workflow_is_read_whatever_its_case() {
        let hex = "0123456789abcdef".repeat(4);
        let line = format!("{hex}  hawk-canvas.exe");
        assert_eq!(hex_digest(&line), Some(hex.clone()));
        assert_eq!(hex_digest(&line.to_uppercase()), Some(hex.clone()));
        assert_eq!(
            hex_digest(&format!(
                "{line}
"
            )),
            Some(hex)
        );
        assert_eq!(hex_digest("short  hawk-canvas.exe"), None);
    }

    #[test]
    fn the_checksum_comes_from_the_digest_or_from_the_checksum_asset() {
        let hex = "ab".repeat(32);
        let base = "https://github.com/sebastian642431/hawk-canvas/releases/download/v1.0.0/";
        let answer = json!({ "tag_name": "v1.0.0", "assets": [
            { "name": "hawk-canvas.exe", "browser_download_url": format!("{base}hawk-canvas.exe"), "digest": format!("sha256:{}", hex.to_uppercase()) },
            { "name": "hawk-canvas.exe.sha256", "browser_download_url": format!("{base}hawk-canvas.exe.sha256") }
        ]});
        let release = parse_release(&answer).unwrap();
        if cfg!(windows) {
            assert_eq!(release.sha256.as_deref(), Some(hex.as_str()));
            assert!(release.sha256_url.unwrap().ends_with("/hawk-canvas.exe.sha256"));
        }
        let none = json!({ "tag_name": "v1.0.0", "assets": [
            { "name": "hawk-canvas.exe", "browser_download_url": format!("{base}hawk-canvas.exe"), "digest": "md5:12" }
        ]});
        let release = parse_release(&none).unwrap();
        assert_eq!((release.sha256, release.sha256_url), (None, None));
        assert_eq!(hex_digest(&format!("{hex}  hawk-canvas.exe\n")).as_deref(), Some(hex.as_str()));
        assert_eq!(hex_digest("sha256:short"), None);
        assert_eq!(hex_digest(""), None);
    }

    #[test]
    fn the_hash_of_known_bytes() {
        assert_eq!(sha256_of(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn a_release_without_any_checksum_is_refused() {
        let release = Release {
            version: "1.0.0".into(),
            page: String::new(),
            download: Some("https://example.com/x.exe".into()),
            sha256: None,
            sha256_url: None,
        };
        assert!(expected_hash(&release).is_err());
        let known = Release { sha256: Some("ab".repeat(32)), ..release };
        assert_eq!(expected_hash(&known).unwrap(), "ab".repeat(32));
    }

    #[test]
    fn only_web_addresses_mail_and_existing_paths_are_opened() {
        assert_eq!(openable("https://example.com/a?b=1&c=2").as_deref(), Some("https://example.com/a?b=1&c=2"));
        assert_eq!(openable("HTTP://example.com").as_deref(), Some("HTTP://example.com"));
        assert!(openable("mailto:a@b.c").is_some());
        assert_eq!(openable(""), None);
        assert_eq!(openable("calc.exe"), None);
        assert_eq!(openable("javascript:alert(1)"), None);
        assert_eq!(openable("file:///C:/Windows/notepad.exe"), None);
        assert_eq!(openable("https://example.com/\nx"), None);
        assert_eq!(openable("C:\\definitely\\not\\here & calc"), None);
        let dir = std::env::temp_dir().join(format!("code-canvas-test-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a & b.txt");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(openable(&file.to_string_lossy()), Some(file.to_string_lossy().into_owned()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_running_program_is_moved_aside() {
        let dir = std::env::temp_dir().join(format!("code-canvas-test-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (exe, fresh) = (dir.join("code-canvas.exe"), dir.join("code-canvas.new.exe"));
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&fresh, "new").unwrap();
        swap(&exe, &fresh).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(dir.join("code-canvas.old.exe")).unwrap(), "old");
        assert!(!fresh.exists());

        assert!(swap(&exe, &fresh).is_err());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_copy_still_in_use_does_not_stop_the_next_update() {
        let dir = std::env::temp_dir().join(format!("code-canvas-test-update-busy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("code-canvas.old.exe")).unwrap();
        std::fs::write(dir.join("code-canvas.old.exe").join("held"), "a copy that cannot be removed").unwrap();
        let (exe, fresh) = (dir.join("code-canvas.exe"), dir.join("code-canvas.new.exe"));
        std::fs::write(&exe, "running").unwrap();
        std::fs::write(&fresh, "newer").unwrap();
        swap(&exe, &fresh).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "newer");
        assert_eq!(std::fs::read_to_string(dir.join("code-canvas.old-1.exe")).unwrap(), "running");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn the_real_latest_release() {
        let release = latest().expect("a release");
        println!("latest: {} ({:?}); this build is {}", release.version, release.download, current());
        assert!(!numbers(&release.version).is_empty());
    }
}
