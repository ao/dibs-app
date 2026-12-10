//! Watching the vault: `notify` (FSEvents on macOS, inotify on Linux) into one worker thread
//! that debounces and runs the index's jobs one at a time.
//!
//! **One thread per vault, and every job on it.** The first full pass, every watcher batch and
//! every "this note was just written" nudge run here in order, so two passes never race each
//! other over the index. A switch of vault drops this worker — its channel closes, it finishes
//! the batch it is in and stops — and starts a new one.
//!
//! **Debounced.** Obsidian saves the open note every couple of seconds while the user types,
//! and Syncthing lands a remote change as a temp file plus a rename. Events are collected until
//! [`QUIET`] passes with none (or [`MOST`] since the first), then handled as one batch.
//!
//! **Which events matter.** `.obsidian/workspace.json` changes on nearly every click in
//! Obsidian, so only the settings files Dibs reads count as a settings change; every other
//! path under a dot folder is ignored here, before it costs anything.

use notify::{RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const QUIET: Duration = Duration::from_millis(400);
pub const MOST: Duration = Duration::from_secs(3);
/// More changed paths than this in one batch is a full pass.
pub const TARGETED_MAX: usize = 256;

/// The settings files `config.rs` reads. A change to one reloads them.
const SETTINGS_FILES: &[&str] = &[
    ".obsidian/app.json",
    ".obsidian/daily-notes.json",
    ".obsidian/templates.json",
    ".obsidian/core-plugins.json",
    ".obsidian/community-plugins.json",
    ".obsidian/plugins/periodic-notes/data.json",
];

/// What the worker asks its owner to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    /// Walk the whole vault.
    Full,
    /// Re-read Obsidian's settings, then walk the whole vault (an exclusion may have changed).
    Settings,
    /// Just these notes, vault-relative.
    Paths(Vec<String>),
}

enum Msg {
    Event(notify::Event),
    Rescan,
    Touched(Vec<String>),
}

pub struct Worker {
    tx: mpsc::Sender<Msg>,
    // Held for its lifetime: dropping it stops the OS watch.
    _watcher: Option<notify::RecommendedWatcher>,
    /// Whether the OS watch could be set up. Without it the vault is rescanned on use.
    pub watching: bool,
}

impl Worker {
    /// Start watching `root` and run `run` for each job, beginning with a full pass. `run` is
    /// called on the worker's own thread.
    pub fn spawn(root: PathBuf, run: Arc<dyn Fn(Job) + Send + Sync>) -> Self {
        let (tx, rx) = mpsc::channel::<Msg>();
        let events = tx.clone();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let _ = events.send(match res {
                Ok(event) => Msg::Event(event),
                Err(_) => Msg::Rescan,
            });
        })
        .and_then(|mut w| w.watch(&root, RecursiveMode::Recursive).map(|_| w));
        let watching = watcher.is_ok();
        if let Err(e) = &watcher {
            tracing::warn!("vault: not watching for changes ({e}); the vault is rescanned when it is searched instead");
        }
        let canonical = root.canonicalize().unwrap_or_else(|_| root.clone());
        let spawned = std::thread::Builder::new().name("dibs-vault".into()).spawn(move || {
            run(Job::Full);
            loop {
                let Ok(first) = rx.recv() else { return };
                let mut batch = Batch::default();
                batch.add(first, &root, &canonical);
                let started = Instant::now();
                loop {
                    let wait = QUIET.min(MOST.saturating_sub(started.elapsed()));
                    if wait.is_zero() {
                        break;
                    }
                    match rx.recv_timeout(wait) {
                        Ok(msg) => batch.add(msg, &root, &canonical),
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                for job in batch.jobs() {
                    run(job);
                }
            }
        });
        if let Err(e) = spawned {
            tracing::error!("vault: could not start the index thread: {e}");
        }
        Self { tx, _watcher: watcher.ok(), watching }
    }

    /// Ask for a full pass.
    pub fn rescan(&self) {
        let _ = self.tx.send(Msg::Rescan);
    }

    /// Say these notes were just written, so the index has them before the OS event arrives.
    pub fn touched(&self, rels: Vec<String>) {
        let _ = self.tx.send(Msg::Touched(rels));
    }
}

#[derive(Default)]
struct Batch {
    full: bool,
    settings: bool,
    paths: Vec<String>,
}

impl Batch {
    fn add(&mut self, msg: Msg, root: &Path, canonical: &Path) {
        match msg {
            Msg::Rescan => self.full = true,
            Msg::Touched(rels) => self.paths.extend(rels),
            Msg::Event(event) => {
                // Only the OS saying it lost events is a full pass. A removal or a rename is
                // its paths, looked at again (`sync::targeted`): at 50,000 notes a walk per
                // rename is most of a second of disk, every time Obsidian renames a note.
                if event.need_rescan() {
                    self.full = true;
                }
                for path in &event.paths {
                    let rel = super::scan::relative(canonical, path).or_else(|| super::scan::relative(root, path));
                    let Some(rel) = rel else { continue };
                    if SETTINGS_FILES.contains(&rel.as_str()) {
                        self.settings = true;
                        continue;
                    }
                    if rel.split('/').any(|part| part.starts_with('.')) {
                        continue;
                    }
                    self.paths.push(rel);
                }
            }
        }
    }

    fn jobs(mut self) -> Vec<Job> {
        if self.settings {
            return vec![Job::Settings];
        }
        if self.full || self.paths.len() > TARGETED_MAX {
            return vec![Job::Full];
        }
        self.paths.sort();
        self.paths.dedup();
        if self.paths.is_empty() {
            Vec::new()
        } else {
            vec![Job::Paths(self.paths)]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::EventKind;
    use std::sync::Mutex;

    fn event(kind: EventKind, paths: &[&Path]) -> Msg {
        let mut e = notify::Event::new(kind);
        for p in paths {
            e = e.add_path(p.to_path_buf());
        }
        Msg::Event(e)
    }

    #[test]
    fn batches_become_the_cheapest_correct_job() {
        let root = Path::new("/v");
        let modify = EventKind::Modify(notify::event::ModifyKind::Data(notify::event::DataChange::Content));
        let mut b = Batch::default();
        b.add(event(modify, &[Path::new("/v/a.md"), Path::new("/v/.obsidian/workspace.json")]), root, root);
        b.add(event(modify, &[Path::new("/v/a.md"), Path::new("/elsewhere/x.md")]), root, root);
        assert_eq!(b.jobs(), vec![Job::Paths(vec!["a.md".into()])]);

        let mut b = Batch::default();
        b.add(event(EventKind::Remove(notify::event::RemoveKind::File), &[Path::new("/v/a.md")]), root, root);
        let rename = EventKind::Modify(notify::event::ModifyKind::Name(notify::event::RenameMode::Both));
        b.add(event(rename, &[Path::new("/v/b.md"), Path::new("/v/c.md")]), root, root);
        assert_eq!(b.jobs(), vec![Job::Paths(vec!["a.md".into(), "b.md".into(), "c.md".into()])], "renames are re-statted, not a full pass");

        let mut b = Batch::default();
        b.add(Msg::Event(notify::Event::new(modify).set_flag(notify::event::Flag::Rescan)), root, root);
        assert_eq!(b.jobs(), vec![Job::Full]);

        let mut b = Batch::default();
        b.add(event(modify, &[Path::new("/v/.obsidian/app.json")]), root, root);
        assert_eq!(b.jobs(), vec![Job::Settings]);

        let b = Batch::default();
        assert!(b.jobs().is_empty());
    }

    #[test]
    fn a_note_saved_on_disk_reaches_the_index_through_the_os_watcher() {
        // The real watcher (inotify here, FSEvents on the Mac), end to end: the first job is a
        // full pass, and a file written afterwards arrives as a job without anyone asking.
        let dir = tempfile::tempdir().unwrap();
        let seen: Arc<Mutex<Vec<Job>>> = Arc::default();
        let record = seen.clone();
        let worker = Worker::spawn(dir.path().to_path_buf(), Arc::new(move |job| record.lock().unwrap().push(job)));
        let wait_for = |pred: &dyn Fn(&[Job]) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if pred(&seen.lock().unwrap()) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            false
        };
        assert!(wait_for(&|jobs| jobs.first() == Some(&Job::Full)));
        if !worker.watching {
            eprintln!("no OS watcher on this host; the rest of this test needs one");
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(dir.path().join("fresh.md"), "hello").unwrap();
        assert!(
            wait_for(&|jobs| jobs.iter().any(|j| matches!(j, Job::Paths(p) if p.contains(&"fresh.md".to_owned())) || *j == Job::Full && jobs.len() > 1)),
            "{:?}",
            seen.lock().unwrap()
        );
        worker.touched(vec!["written.md".into()]);
        assert!(wait_for(&|jobs| jobs.iter().any(|j| matches!(j, Job::Paths(p) if p.contains(&"written.md".to_owned())))));
    }
}
