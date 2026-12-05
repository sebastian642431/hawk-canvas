use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

pub(super) struct Item {
    pub path: PathBuf,
    pub rel: String,
    pub on_canvas: bool,
    pub under: Vec<String>,
}

pub(super) struct Look {
    pub page: u32,
    pub root: PathBuf,
    pub only: bool,
    pub items: Vec<Item>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Looked {
    pub page: u32,
    pub root: PathBuf,
    pub known: Vec<String>,
    pub fresh: Vec<(String, bool)>,
    pub deleted: Vec<String>,
}

pub(super) fn look(look: Look) -> Looked {
    let mut out = Looked { page: look.page, root: look.root, ..Default::default() };
    let mut other = Vec::new();
    for item in look.items {
        match (item.on_canvas, item.path.is_file()) {
            (true, true) => out.known.push(item.rel),
            (true, false) => {
                out.deleted.push(item.rel.clone());
                other.push(item.rel);
            }
            (false, true) => other.push(item.rel),
            (false, false) if !item.path.exists() => other.extend(item.under),
            (false, false) => {}
        }
    }
    if look.only {
        other.clear();
    }
    let fresh = match other.is_empty() {
        true => Vec::new(),
        false => crate::git::not_ignored(&out.root, other),
    };
    out.fresh = fresh
        .into_iter()
        .map(|rel| {
            let made = out.root.join(&rel).is_file();
            (rel, made)
        })
        .collect();
    out
}

type Line = (Sender<Vec<Look>>, Receiver<Vec<Looked>>);

#[derive(Default)]
pub(super) struct Worker {
    line: Option<Line>,
    waiting: usize,
}

impl Worker {
    pub fn ask(&mut self, looks: Vec<Look>) -> Option<Vec<Looked>> {
        let (ask, _) = self.line.get_or_insert_with(|| {
            let (ask, asked) = channel::<Vec<Look>>();
            let (tell, told) = channel();
            let worker = move || {
                for looks in asked {
                    let looked: Vec<Looked> = looks.into_iter().map(look).collect();
                    if tell.send(looked).is_err() {
                        break;
                    }
                    crate::ext::wake_ui();
                }
            };
            let _ = std::thread::Builder::new().name("disk looks".into()).spawn(worker);
            (ask, told)
        });
        match ask.send(looks) {
            Ok(()) => {
                self.waiting += 1;
                None
            }
            Err(back) => {
                self.line = None;
                Some(back.0.into_iter().map(look).collect())
            }
        }
    }

    pub fn answers(&mut self) -> Vec<Looked> {
        let mut out = Vec::new();
        let Some((_, told)) = &self.line else { return out };
        while let Ok(looked) = told.try_recv() {
            self.waiting = self.waiting.saturating_sub(1);
            out.extend(looked);
        }
        if self.waiting > 0 && told.try_recv() == Err(std::sync::mpsc::TryRecvError::Disconnected) {
            self.waiting = 0;
            self.line = None;
        }
        out
    }

    pub fn busy(&self) -> bool {
        self.waiting > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_sorts_written_made_and_deleted_files_on_a_worker() {
        let root = std::env::temp_dir().join(format!("code-canvas-disk-looks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/kept.rs"), "fn a() {}\n").unwrap();
        std::fs::write(root.join("src/new.rs"), "fn b() {}\n").unwrap();
        let item = |rel: &str, on_canvas: bool, under: &[&str]| Item {
            path: root.join(rel),
            rel: rel.to_string(),
            on_canvas,
            under: under.iter().map(|s| s.to_string()).collect(),
        };
        let items = vec![
            item("src/kept.rs", true, &[]),
            item("src/new.rs", false, &[]),
            item("src/gone.rs", true, &[]),
            item("old", false, &["old/a.rs", "old/b.rs"]),
        ];
        let mut worker = Worker::default();
        let sync = look(Look { page: 3, root: root.clone(), only: false, items });
        assert_eq!(sync.known, ["src/kept.rs"]);
        assert_eq!(sync.deleted, ["src/gone.rs"]);
        let mut fresh = sync.fresh.clone();
        fresh.sort();
        let wanted = [("old/a.rs", false), ("old/b.rs", false), ("src/gone.rs", false), ("src/new.rs", true)];
        assert_eq!(fresh, wanted.map(|(rel, made)| (rel.to_string(), made)));
        let items = vec![item("src/kept.rs", true, &[]), item("src/new.rs", false, &[])];
        let asked = worker.ask(vec![Look { page: 3, root: root.clone(), only: true, items }]);
        assert!(asked.is_none() && worker.busy());
        let mut got = Vec::new();
        let waited = std::time::Instant::now();
        while got.is_empty() && waited.elapsed() < std::time::Duration::from_secs(60) {
            got = worker.answers();
            std::thread::yield_now();
        }
        assert!(!worker.busy());
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].page, got[0].known.clone(), got[0].fresh.is_empty()),
            (3, vec!["src/kept.rs".to_string()], true)
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
