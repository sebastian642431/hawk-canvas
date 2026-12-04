use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub struct Entry {
    pub path: PathBuf,
    pub base: u64,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
struct Head {
    path: PathBuf,
    base: u64,
}

pub fn stamp(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn file_of(dir: &Path, path: &Path) -> PathBuf {
    dir.join(format!("{:016x}.txt", stamp(&path.to_string_lossy())))
}

pub fn encode(path: &Path, base: u64, text: &str) -> String {
    let head = serde_json::to_string(&Head { path: path.to_path_buf(), base }).unwrap_or_default();
    format!("{head}\n{text}")
}

pub fn decode(raw: &str) -> Option<Entry> {
    let (head, text) = raw.split_once('\n')?;
    let head: Head = serde_json::from_str(head).ok()?;
    Some(Entry { path: head.path, base: head.base, text: text.to_string() })
}

pub fn write_in(dir: &Path, path: &Path, base: u64, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    crate::files::write_atomic(&file_of(dir, path), encode(path, base, text).as_bytes())
}

pub fn remove_in(dir: &Path, path: &Path) {
    let _ = std::fs::remove_file(file_of(dir, path));
}

pub fn list_in(dir: &Path) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<Entry> = read
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
        .filter_map(|e| decode(&std::fs::read_to_string(e.path()).ok()?))
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

pub fn dir() -> PathBuf {
    crate::session::data_dir().join("backup")
}

pub fn write(path: &Path, base: u64, text: &str) {
    if let Err(e) = write_in(&dir(), path, base, text) {
        log::warn!("could not back up {}: {e}", path.display());
    }
}

pub fn remove(path: &Path) {
    remove_in(&dir(), path);
}

pub fn list() -> Vec<Entry> {
    list_in(&dir())
}

pub fn worth_offering(entry: &Entry, disk: Option<&str>) -> bool {
    disk.is_some_and(|disk| disk != entry.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hawk-canvas-backup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_backup_comes_back_as_written_with_its_path_and_base() {
        let dir = scratch("round");
        let path = Path::new("C:/work/a b/src/main.rs");
        let text = "fn main() {\r\n    println!(\"hi\");\n}\n\n";
        write_in(&dir, path, stamp("old"), text).unwrap();
        write_in(&dir, Path::new("/other.txt"), 7, "other").unwrap();
        let listed = list_in(&dir);
        assert_eq!(listed.len(), 2);
        let back = listed.iter().find(|e| e.path == path).unwrap();
        assert_eq!((back.base, back.text.as_str()), (stamp("old"), text));
        write_in(&dir, path, 9, "newer").unwrap();
        assert_eq!(list_in(&dir).iter().find(|e| e.path == path).unwrap().text, "newer");
        remove_in(&dir, path);
        assert_eq!(list_in(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_backup_is_skipped() {
        assert!(decode("no head here").is_none());
        assert!(decode("{\"path\":1}\ntext").is_none());
    }

    #[test]
    fn only_a_backup_that_differs_from_the_file_is_offered() {
        let entry = Entry { path: PathBuf::from("/a.rs"), base: 1, text: "mine".into() };
        assert!(worth_offering(&entry, Some("theirs")));
        assert!(!worth_offering(&entry, Some("mine")));
        assert!(!worth_offering(&entry, None));
    }
}
