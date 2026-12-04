use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};

const SETTLE: Duration = Duration::from_millis(350);
const MAX_WAIT: Duration = Duration::from_secs(2);
const OWN: Duration = Duration::from_secs(10);
const MAX_PENDING: usize = 20_000;

type Stamp = Option<u64>;

fn stamp_of(bytes: &[u8]) -> Stamp {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    Some(hasher.finish())
}

fn stamp(path: &Path) -> Stamp {
    stamp_of(&std::fs::read(path).ok()?)
}

struct Own {
    at: Instant,
    left: Stamp,
}

pub struct Watcher {
    inner: Option<RecommendedWatcher>,
    rx: Receiver<PathBuf>,
    watched: Vec<(PathBuf, bool)>,
    woke: Arc<AtomicBool>,
    pending: HashMap<PathBuf, (Instant, Instant)>,
    overflow: bool,
    own: HashMap<PathBuf, Own>,
}

#[derive(Default)]
pub struct Batch {
    pub files: Vec<PathBuf>,
    pub git: Vec<PathBuf>,
}

impl Watcher {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let woke = Arc::new(AtomicBool::new(false));
        let flag = woke.clone();
        let inner = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            if matches!(event.kind, notify::EventKind::Access(_)) {
                return;
            }
            let mut sent = false;
            for path in event.paths {
                if crate::files::is_temp(&path) {
                    continue;
                }
                sent |= tx.send(path).is_ok();
            }
            if sent && !flag.swap(true, Ordering::AcqRel) {
                crate::ext::wake_ui();
            }
        });
        if let Err(e) = &inner {
            log::warn!("files will not be watched for changes: {e}");
        }
        Watcher {
            inner: inner.ok(),
            rx,
            watched: Vec::new(),
            woke,
            pending: HashMap::new(),
            overflow: false,
            own: HashMap::new(),
        }
    }

    pub fn set_folders(&mut self, folders: &[(PathBuf, bool)]) {
        if folders == self.watched.as_slice() {
            return;
        }
        let Some(w) = self.inner.as_mut() else { return };
        for (old, _) in self.watched.iter().filter(|o| !folders.contains(o)) {
            let _ = w.unwatch(old);
        }
        for (new, deep) in folders.iter().filter(|n| !self.watched.contains(n)) {
            let mode = if *deep { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive };
            if let Err(e) = w.watch(new, mode) {
                log::warn!("cannot watch {}: {e}", new.display());
            }
        }
        self.watched = folders.to_vec();
    }

    pub fn write(&mut self, path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
        crate::files::write_atomic(path, contents.as_ref())?;
        self.wrote(path, contents.as_ref());
        Ok(())
    }

    pub fn wrote(&mut self, path: &Path, contents: &[u8]) {
        let left = stamp_of(contents);
        let resolved = std::fs::canonicalize(path).ok().filter(|r| r != path);
        for key in std::iter::once(path.to_path_buf()).chain(resolved) {
            self.own.insert(key, Own { at: Instant::now(), left });
        }
    }

    pub fn busy(&self) -> bool {
        let now = Instant::now();
        self.pending.values().any(|&(first, last)| !Self::due(now, first, last))
    }

    fn due(now: Instant, first: Instant, last: Instant) -> bool {
        now.saturating_duration_since(last) >= SETTLE || now.saturating_duration_since(first) >= MAX_WAIT
    }

    pub fn poll(&mut self) -> Option<Batch> {
        self.poll_at(Instant::now())
    }

    fn poll_at(&mut self, now: Instant) -> Option<Batch> {
        self.woke.store(false, Ordering::Release);
        while let Ok(path) = self.rx.try_recv() {
            if let Some(times) = self.pending.get_mut(&path) {
                times.1 = now;
            } else if self.pending.len() >= MAX_PENDING {
                self.overflow = true;
            } else {
                self.pending.insert(path, (now, now));
            }
        }
        self.own.retain(|_, own| own.at.elapsed() < OWN);
        let ready: Vec<PathBuf> = self
            .pending
            .iter()
            .filter(|(_, &(first, last))| Self::due(now, first, last))
            .map(|(path, _)| path.clone())
            .collect();
        if ready.is_empty() {
            return None;
        }
        let mut batch = Batch::default();
        if std::mem::take(&mut self.overflow) {
            batch.git = self.watched.iter().map(|(root, _)| root.clone()).collect();
        }
        for path in ready {
            self.pending.remove(&path);
            if self.own.get(&path).is_some_and(|own| own.left == stamp(&path)) {
                continue;
            }
            self.own.remove(&path);
            let Some((root, _)) = self.watched.iter().find(|(r, _)| path.starts_with(r)) else { continue };
            let inside_git = path.strip_prefix(root).is_ok_and(|rel| rel.components().any(|c| c.as_os_str() == ".git"));
            if inside_git {
                if path.extension().is_none_or(|e| e != "lock") && !batch.git.contains(root) {
                    batch.git.push(root.clone());
                }
            } else {
                batch.files.push(path);
            }
        }
        (!batch.files.is_empty() || !batch.git.is_empty()).then_some(batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_the_app_wrote_itself_goes_unnoticed() {
        let dir = std::env::temp_dir().join(format!("code-canvas-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (saved, mirrored) = (dir.join("saved.txt"), dir.join("mirrored.txt"));
        let mut watcher = Watcher::new();
        watcher.inner = None;
        watcher.watched = vec![(dir.clone(), true)];
        let seen = |watcher: &mut Watcher, path: &Path| {
            let old = Instant::now().checked_sub(SETTLE * 2).unwrap();
            watcher.pending.insert(path.to_path_buf(), (old, old));
            watcher.poll().map(|batch| batch.files)
        };

        watcher.write(&saved, "one\n").unwrap();
        assert_eq!(seen(&mut watcher, &saved), None, "its own save");
        std::fs::write(&saved, "one\ntwo, by another program\n").unwrap();
        assert_eq!(seen(&mut watcher, &saved), Some(vec![saved.clone()]), "another program, right after the save");
        assert_eq!(seen(&mut watcher, &saved), Some(vec![saved.clone()]));
        watcher.write(&saved, "two\n").unwrap();
        std::fs::write(&saved, "TWO\n").unwrap();
        assert_eq!(seen(&mut watcher, &saved).map(|files| files.len()), Some(1), "the same size, written later");

        watcher.write(&mirrored, "one\n").unwrap();
        assert_eq!(seen(&mut watcher, &mirrored), None, "its own write");
        assert_eq!(seen(&mut watcher, &mirrored), None, "the same write, told twice");
        std::fs::remove_file(&mirrored).unwrap();
        assert_eq!(seen(&mut watcher, &mirrored), Some(vec![mirrored.clone()]), "deleted by another program");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn quiet(dir: &Path) -> Watcher {
        let mut watcher = Watcher::new();
        watcher.inner = None;
        watcher.watched = vec![(dir.to_path_buf(), true)];
        watcher
    }

    fn feed(watcher: &mut Watcher, path: &Path, at: Instant) {
        match watcher.pending.get_mut(path) {
            Some(times) => times.1 = at,
            None => {
                watcher.pending.insert(path.to_path_buf(), (at, at));
            }
        }
    }

    #[test]
    fn a_file_written_all_the_time_does_not_hold_back_the_others() {
        let dir = std::env::temp_dir().join("code-canvas-watch-starve");
        let (log, other) = (dir.join("a.log"), dir.join("b.txt"));
        let mut watcher = quiet(&dir);
        let start = Instant::now();
        let step = Duration::from_millis(100);
        let (mut other_at, mut log_at) = (None, None);
        for tick in 0..30u32 {
            let now = start + step * tick;
            feed(&mut watcher, &log, now);
            if tick == 2 {
                feed(&mut watcher, &other, now);
            }
            if let Some(batch) = watcher.poll_at(now) {
                if batch.files.contains(&other) && other_at.is_none() {
                    other_at = Some(now - (start + step * 2));
                }
                if batch.files.contains(&log) && log_at.is_none() {
                    log_at = Some(now - start);
                }
            }
        }
        let other_at = other_at.expect("the quiet file is reported");
        assert!(other_at <= SETTLE + step, "reported after {other_at:?}");
        let log_at = log_at.expect("the busy file is reported too");
        assert!(log_at <= MAX_WAIT + step, "reported after {log_at:?}");
    }

    #[test]
    fn too_many_paths_ask_for_a_refresh_of_every_folder() {
        let dir = std::env::temp_dir().join("code-canvas-watch-overflow");
        let mut watcher = quiet(&dir);
        let (tx, rx) = mpsc::channel();
        watcher.rx = rx;
        for n in 0..MAX_PENDING + 50 {
            tx.send(dir.join(format!("f{n}"))).unwrap();
        }
        let start = Instant::now();
        assert!(watcher.poll_at(start).is_none());
        assert_eq!(watcher.pending.len(), MAX_PENDING);
        let batch = watcher.poll_at(start + SETTLE * 2).expect("released");
        assert_eq!(batch.git, vec![dir.clone()]);
        assert_eq!(batch.files.len(), MAX_PENDING);
    }

    #[test]
    fn the_temporary_file_of_a_save_is_not_a_change() {
        assert!(crate::files::is_temp(Path::new("a/.x.rs.hawk-tmp-1-2")));
        assert!(!crate::files::is_temp(Path::new("a/x.rs")));
    }
}
