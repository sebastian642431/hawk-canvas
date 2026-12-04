use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};

use canvas_core::scan;
use canvas_core::SourceFile;

struct Job {
    page: u32,
    file: usize,
    serial: u64,
    rel: String,
    text: String,
    starts: Vec<u32>,
}

pub struct Done {
    pub page: u32,
    pub file: usize,
    pub analysed: SourceFile,
}

#[derive(Default)]
pub struct Analyser {
    worker: Option<(Sender<Job>, Receiver<Done>)>,
}

impl Analyser {
    pub fn ask(&mut self, page: u32, file: usize, source: &SourceFile) {
        if self.worker.is_none() {
            let (jobs, rx) = channel::<Job>();
            let (tx, done) = channel::<Done>();
            let spawned = std::thread::Builder::new().name("edit analysis".into()).spawn(move || run(rx, tx));
            if spawned.is_err() {
                return log::warn!("edit analysis: no thread");
            }
            self.worker = Some((jobs, done));
        }
        let Some((jobs, _)) = &self.worker else { return };
        let job = Job {
            page,
            file,
            serial: source.serial(),
            rel: source.rel_path.clone(),
            text: source.text().to_string(),
            starts: source.line_starts().to_vec(),
        };
        if jobs.send(job).is_err() {
            self.worker = None;
        }
    }

    pub fn take(&mut self) -> Vec<Done> {
        match &self.worker {
            Some((_, done)) => done.try_iter().collect(),
            None => Vec::new(),
        }
    }
}

fn run(rx: Receiver<Job>, tx: Sender<Done>) {
    let mut waiting: HashMap<(u32, usize), Job> = HashMap::new();
    loop {
        if waiting.is_empty() {
            let Ok(job) = rx.recv() else { return };
            waiting.insert((job.page, job.file), job);
        }
        for job in rx.try_iter() {
            waiting.insert((job.page, job.file), job);
        }
        let Some(key) = waiting.keys().next().copied() else { continue };
        let Some(job) = waiting.remove(&key) else { continue };
        let analysed = scan::analysed(job.rel, job.text, job.starts, job.serial);
        if tx.send(Done { page: job.page, file: job.file, analysed }).is_err() {
            return;
        }
        crate::ext::wake_ui();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_the_latest_text_of_a_file_is_analysed_once_it_piles_up() {
        let (jobs, rx) = channel::<Job>();
        let (tx, done) = channel::<Done>();
        for serial in 1..=3u64 {
            let text = format!("fn v{serial}() {{}}");
            let job = Job { page: 1, file: 0, serial, rel: "a.rs".into(), text, starts: vec![0] };
            jobs.send(job).unwrap();
        }
        drop(jobs);
        run(rx, tx);
        let got: Vec<Done> = done.recv_timeout(Duration::from_secs(5)).into_iter().chain(done.try_iter()).collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].analysed.serial(), 3);
        assert_eq!(got[0].analysed.analysis.symbols.len(), 1);
    }
}
