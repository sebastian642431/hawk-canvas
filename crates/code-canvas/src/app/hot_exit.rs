use super::*;
use crate::backup;

const EVERY: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct HotExit {
    written: HashMap<PathBuf, u64>,
    at: Option<Instant>,
    offered: HashSet<PathBuf>,
    offer: Vec<backup::Entry>,
    pub(super) wake: Option<Instant>,
}

impl App {
    pub(super) fn hot_exit_tick(&mut self) {
        let now = Instant::now();
        if self.hot.at.is_some_and(|at| now.duration_since(at) < EVERY) {
            return;
        }
        self.hot.at = Some(now);
        self.write_backups();
        self.offer_restore();
        let waiting = self.pages.iter().any(|p| p.shared.is_none() && p.editors.values().any(|e| e.dirty));
        self.hot.wake = (waiting || !self.hot.written.is_empty()).then_some(now + EVERY);
    }

    pub(super) fn write_backups(&mut self) {
        let mut dirty = HashSet::new();
        for page in self.pages.iter().filter(|p| p.shared.is_none()) {
            for editor in page.editors.values().filter(|e| e.dirty) {
                let path = page.root.join(&editor.rel_path);
                if self.hot.written.get(&path) != Some(&editor.rev) {
                    backup::write(&path, editor.base_stamp(), &editor.text());
                    self.hot.written.insert(path.clone(), editor.rev);
                }
                dirty.insert(path);
            }
        }
        self.hot.written.retain(|path, _| {
            let keep = dirty.contains(path);
            if !keep {
                backup::remove(path);
            }
            keep
        });
    }

    fn offer_restore(&mut self) {
        if self.ui.ask.is_some() || !self.hot.offer.is_empty() {
            return;
        }
        if self.pages.iter().any(|p| matches!(p.state, PageState::Loading { .. })) {
            return;
        }
        let fresh: Vec<PathBuf> = self
            .pages
            .iter()
            .filter(|p| p.shared.is_none() && p.ready().is_some() && !self.hot.offered.contains(&p.root))
            .map(|p| p.root.clone())
            .collect();
        if fresh.is_empty() {
            return;
        }
        self.hot.offered.extend(fresh);
        let mut offer = Vec::new();
        let mut moved = 0;
        for entry in backup::list() {
            let Some((i, rel)) = self.locate_file(&entry.path) else { continue };
            if self.pages[i].editors.get(&rel).is_some_and(|e| e.dirty) {
                continue;
            }
            let disk = std::fs::read_to_string(&entry.path).ok();
            if disk.as_deref() == Some(entry.text.as_str()) {
                backup::remove(&entry.path);
            } else if backup::worth_offering(&entry, disk.as_deref()) {
                moved += usize::from(disk.as_deref().map(backup::stamp) != Some(entry.base));
                offer.push(entry);
            }
        }
        if offer.is_empty() {
            return;
        }
        let title = match offer.len() {
            1 => "Restore the changes that were not saved?".to_string(),
            n => format!("Restore the changes to {n} files that were not saved?"),
        };
        let mut text =
            "They were kept when the app closed. Restored, they are open again as unsaved changes.".to_string();
        if moved > 0 {
            text.push_str(" Some of the files were changed on disk since; restoring replaces what is there in the editor, not on disk.");
        }
        let mut ask = ui::Ask::new(ui::Asked::Restore, &title, text)
            .choice("Restore", ui::ChoiceLook::Main, ui::Answer::Yes)
            .choice("Discard", ui::ChoiceLook::Plain, ui::Answer::Other)
            .choice("Later", ui::ChoiceLook::Plain, ui::Answer::Cancel);
        ask.danger = false;
        ask.items = offer.iter().map(|e| e.path.to_string_lossy().replace('\\', "/")).collect();
        self.ui.ask = Some(ask);
        self.hot.offer = offer;
        self.request_redraw();
    }

    pub(super) fn restore_answered(&mut self, answer: ui::Answer) {
        let offer = std::mem::take(&mut self.hot.offer);
        match answer {
            ui::Answer::Yes => offer.into_iter().for_each(|entry| self.restore_one(entry)),
            ui::Answer::Other => offer.iter().for_each(|entry| backup::remove(&entry.path)),
            _ => {}
        }
    }

    fn restore_one(&mut self, entry: backup::Entry) {
        let Some((i, rel)) = self.locate_file(&entry.path) else { return };
        let page = &mut self.pages[i];
        let was = page.editing.clone();
        let opened = page.begin_edit(&rel);
        page.editing = was;
        if !opened {
            return;
        }
        if let Some(editor) = page.editors.get_mut(&rel) {
            editor.become_text(&crate::share::body(&entry.text));
        }
        if let Some(g) = self.gfx.as_mut() {
            g.renderer.text.drop_page(page.id);
            page.show_edit(&rel, "restored", &g.gpu(), &self.ui.filters);
        }
        page.want_head(&rel);
        page.preview_unsaved();
        self.unsent_edit.insert(entry.path, Instant::now());
    }

    pub(super) fn ask_disk_changed(&mut self, index: usize, rel: &str) -> bool {
        if self.ui.ask.is_some() {
            return false;
        }
        let Some(page) = self.pages.get(index) else { return false };
        let name = rel.rsplit('/').next().unwrap_or(rel);
        let title = format!("{name} was changed by another program");
        let text =
            "It has changes you have not saved here, and what the other program wrote cannot be merged with them.";
        log::info!("{title}: Keep mine, Take disk or Compare");
        let about = ui::Asked::DiskChanged { folder: page.root.clone(), path: rel.to_string() };
        let mut ask = ui::Ask::new(about, &title, text.to_string())
            .choice("Keep mine", ui::ChoiceLook::Main, ui::Answer::Yes)
            .choice("Take disk", ui::ChoiceLook::Plain, ui::Answer::Other)
            .choice("Compare", ui::ChoiceLook::Plain, ui::Answer::Third);
        ask.danger = false;
        ask.items = vec![rel.to_string()];
        self.ui.ask = Some(ask);
        self.request_redraw();
        true
    }

    pub(super) fn disk_changed_answered(&mut self, folder: PathBuf, path: String, answer: ui::Answer) {
        let Some(index) = self.pages.iter().position(|page| page.root == folder) else { return };
        match answer {
            ui::Answer::Yes => {
                self.changed_under.remove(&(self.pages[index].id, path));
            }
            ui::Answer::Other => {
                self.changed_under.remove(&(self.pages[index].id, path.clone()));
                if let Some(editor) = self.pages[index].editors.get_mut(&path) {
                    editor.mark_saved();
                    let file = self.pages[index].root.join(&path);
                    self.on_disk_changes(crate::watch::Batch { files: vec![file], git: Vec::new() });
                }
            }
            ui::Answer::Third => {
                let disk = std::fs::read(self.pages[index].root.join(&path))
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .unwrap_or_default();
                self.switch_to(index);
                self.pages[index].focus_compare(&path, disk);
                log::info!("the compare of {path} is brought into view");
                let (id, side) = (self.pages[index].id, self.pages[index].diff.side);
                self.change_when_diffed = Some((id, path, side, Instant::now()));
                self.request_redraw();
            }
            ui::Answer::Cancel => {}
        }
    }
}
