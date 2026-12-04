use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LOG_LIMIT: u64 = 10 * 1024 * 1024;
const CLEAN_EXIT: &str = "clean-exit";
const PREVIOUS_LOG: &str = "hawk-canvas.prev.log";

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn rotate_log(log: &Path) {
    if !log.exists() {
        return;
    }
    let previous = log.with_file_name(PREVIOUS_LOG);
    let _ = std::fs::remove_file(&previous);
    let _ = std::fs::rename(log, &previous);
}

pub struct Capped<W: Write> {
    inner: Option<W>,
    written: u64,
    limit: u64,
}

impl<W: Write> Capped<W> {
    pub fn new(inner: Option<W>, limit: u64) -> Self {
        Capped { inner, written: 0, limit }
    }

    pub fn write_line(&mut self, buf: &[u8]) {
        let Some(inner) = self.inner.as_mut() else { return };
        if self.written + buf.len() as u64 > self.limit {
            let _ = inner.write_all(b"\nThe log reached its size limit: nothing more is written to it.\n");
            let _ = inner.flush();
            self.inner = None;
            return;
        }
        if inner.write_all(buf).is_ok() {
            self.written += buf.len() as u64;
        }
    }

    pub fn flush(&mut self) {
        if let Some(inner) = self.inner.as_mut() {
            let _ = inner.flush();
        }
    }
}

pub fn crash_text(message: &str, location: &str, backtrace: &str, version: &str) -> String {
    format!("Hawk Canvas {version} crashed.\n\nMessage: {message}\nLocation: {location}\n\nBacktrace:\n{backtrace}\n")
}

pub fn write_crash(dir: &Path, time: u64, text: &str) -> Option<PathBuf> {
    let path = dir.join(format!("crash-{time}.txt"));
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok()?;
    file.write_all(text.as_bytes()).ok()?;
    Some(path)
}

fn crash_time(name: &str) -> Option<u64> {
    name.strip_prefix("crash-")?.strip_suffix(".txt")?.parse().ok()
}

pub fn mark_clean_exit(dir: &Path) {
    let _ = std::fs::write(dir.join(CLEAN_EXIT), unix_now().to_string());
}

pub fn newest_unexpected(crashes: &[(u64, PathBuf)], clean_exit: Option<u64>) -> Option<PathBuf> {
    let (time, path) = crashes.iter().max_by_key(|(time, _)| *time)?;
    clean_exit.is_none_or(|clean| *time > clean).then(|| path.clone())
}

pub fn last_unexpected(dir: &Path) -> Option<PathBuf> {
    let crashes: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| Some((crash_time(e.file_name().to_str()?)?, e.path())))
        .collect();
    let clean = std::fs::read_to_string(dir.join(CLEAN_EXIT)).ok().and_then(|s| s.trim().parse().ok());
    newest_unexpected(&crashes, clean)
}

pub fn forget_old_crashes(dir: &Path, keep: usize) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut crashes: Vec<(u64, PathBuf)> =
        read.flatten().filter_map(|e| Some((crash_time(e.file_name().to_str()?)?, e.path()))).collect();
    crashes.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    for (_, path) in crashes.into_iter().skip(keep) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hawk-crash-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rotation_renames_the_old_log_and_replaces_the_previous_one() {
        let dir = temp("rotate");
        let log = dir.join("hawk-canvas.log");
        std::fs::write(dir.join(PREVIOUS_LOG), "oldest").unwrap();
        std::fs::write(&log, "last run").unwrap();
        rotate_log(&log);
        assert!(!log.exists());
        assert_eq!(std::fs::read_to_string(dir.join(PREVIOUS_LOG)).unwrap(), "last run");
        rotate_log(&log);
        assert_eq!(std::fs::read_to_string(dir.join(PREVIOUS_LOG)).unwrap(), "last run");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_log_stops_at_its_limit_with_a_final_line() {
        let mut capped = Capped::new(Some(Vec::new()), 10);
        capped.write_line(b"12345");
        capped.write_line(b"67890");
        assert_eq!(capped.inner.as_deref(), Some(&b"1234567890"[..]));
        capped.write_line(b"X");
        assert!(capped.inner.is_none());
    }

    #[test]
    fn the_final_line_is_written_before_the_sink_is_dropped() {
        struct Shared(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl Write for Shared {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut capped = Capped::new(Some(Shared(seen.clone())), 4);
        capped.write_line(b"abcd");
        capped.write_line(b"e");
        capped.write_line(b"f");
        let text = String::from_utf8(seen.lock().unwrap().clone()).unwrap();
        assert!(text.starts_with("abcd"));
        assert_eq!(text.matches("size limit").count(), 1);
        assert!(!text.contains('e') || text.ends_with("to it.\n"));
    }

    #[test]
    fn a_crash_file_is_written_and_found_again() {
        let dir = temp("write");
        let text = crash_text("boom", "src/x.rs:1:2", "frames", "9.9.9");
        let path = write_crash(&dir, 1234, &text).unwrap();
        assert_eq!(path.file_name().unwrap(), "crash-1234.txt");
        let back = std::fs::read_to_string(&path).unwrap();
        assert!(back.contains("Message: boom") && back.contains("Location: src/x.rs:1:2") && back.contains("9.9.9"));
        assert_eq!(crash_time("crash-1234.txt"), Some(1234));
        assert_eq!(crash_time("crash-x.txt"), None);
        assert_eq!(last_unexpected(&dir), Some(path));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_a_crash_newer_than_the_last_clean_exit_is_reported() {
        let old = (100, PathBuf::from("crash-100.txt"));
        let new = (300, PathBuf::from("crash-300.txt"));
        let both = [old.clone(), new.clone()];
        assert_eq!(newest_unexpected(&both, None), Some(new.1.clone()));
        assert_eq!(newest_unexpected(&both, Some(200)), Some(new.1.clone()));
        assert_eq!(newest_unexpected(&both, Some(300)), None);
        assert_eq!(newest_unexpected(&both, Some(400)), None);
        assert_eq!(newest_unexpected(&[], None), None);
    }

    #[test]
    fn a_clean_exit_silences_an_older_crash() {
        let dir = temp("clean");
        write_crash(&dir, 1, "x").unwrap();
        assert!(last_unexpected(&dir).is_some());
        mark_clean_exit(&dir);
        assert_eq!(last_unexpected(&dir), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn old_crash_files_are_pruned() {
        let dir = temp("prune");
        for t in 1..=5 {
            write_crash(&dir, t, "x").unwrap();
        }
        forget_old_crashes(&dir, 2);
        let mut left: Vec<u64> =
            std::fs::read_dir(&dir).unwrap().flatten().filter_map(|e| crash_time(e.file_name().to_str()?)).collect();
        left.sort();
        assert_eq!(left, vec![4, 5]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
