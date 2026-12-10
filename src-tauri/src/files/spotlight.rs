//! Spotlight by name — `mdfind -name` — for `~ invoice` and `/invoice`, and the one rule that
//! makes it safe to ask on every keystroke: **the latest search wins**.
//!
//! Typing `~ invoice` asks Spotlight seven times, each as its own process, each allowed 1.5 s.
//! They used to run to their limit side by side, behind a field that had already moved on — a
//! slow index under a fast typist was a dozen `mdfind`s at once. Now each search, as it starts,
//! kills the process group of the one before it (`SIGKILL`, the group, so whatever `mdfind`
//! started goes too), and a search that was superseded returns nothing: its rows answer a
//! question the field no longer asks.
//!
//! Killing another search's group is safe only while that group's leader has not been reaped —
//! after that its number could be anyone's. So a search clears itself from [`Spotlight`]'s slot,
//! under the slot's lock, *before* it reaps its child, and a newer search only ever signals what
//! is in the slot.

use std::ffi::OsString;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How a search becomes a process: the real one is `mdfind`, a test's is a script.
pub type ArgvFn = Box<dyn Fn(&str, Option<&Path>) -> Vec<OsString> + Send + Sync>;

/// The search running now: which one, and its process group.
#[derive(Debug, Clone, Copy)]
struct Running {
    generation: u64,
    group: i32,
}

/// The one Spotlight the field asks.
pub struct Spotlight {
    argv: ArgvFn,
    generation: AtomicU64,
    running: Mutex<Option<Running>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn kill_group(group: i32) {
    // SAFETY: a plain signal to a process group this module made and has not yet reaped; no
    // memory is touched.
    unsafe {
        libc::kill(-group, libc::SIGKILL);
    }
}

impl Spotlight {
    /// `mdfind`, as `super::spotlight_argv` spells it.
    pub fn mdfind() -> Self {
        Self::with_argv(Box::new(super::spotlight_argv))
    }

    pub fn with_argv(argv: ArgvFn) -> Self {
        Self { argv, generation: AtomicU64::new(0), running: Mutex::new(None) }
    }

    /// The paths Spotlight has for `name`, at most `limit`, within `timeout` — or nothing, if a
    /// newer search started before this one finished.
    pub fn search(&self, name: &str, within: Option<&Path>, cwd: &Path, limit: usize, timeout: Duration) -> Vec<String> {
        let argv = (self.argv)(name, within);
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let lines = run(&argv, cwd, limit, timeout, Some((self, generation)));
        if self.generation.load(Ordering::SeqCst) == generation {
            lines
        } else {
            Vec::new()
        }
    }

    /// Take the slot: kill whatever search holds it, and hold it for `group`. Called with the
    /// child just spawned, so a newer search can never find this one missing from the slot.
    fn take_over(&self, generation: u64, group: i32) {
        let mut slot = lock(&self.running);
        if let Some(previous) = slot.take() {
            if previous.generation < generation {
                kill_group(previous.group);
            } else {
                // A newer search registered first (two threads racing): this one is the stale
                // one, and goes instead.
                kill_group(group);
                *slot = Some(previous);
                return;
            }
        }
        *slot = Some(Running { generation, group });
    }

    /// Leave the slot, if this search still holds it. Before the reap — see the module docs.
    fn leave(&self, generation: u64) {
        let mut slot = lock(&self.running);
        if slot.is_some_and(|r| r.generation == generation) {
            *slot = None;
        }
    }

    /// Whether a newer search has started.
    fn superseded(&self, generation: u64) -> bool {
        self.generation.load(Ordering::SeqCst) != generation
    }
}

/// How often a silent search looks up to see whether it has been superseded.
const POLL: Duration = Duration::from_millis(50);

/// Run `argv` — a program and its arguments, never a shell — and keep at most `limit` non-blank
/// lines of what it prints, for at most `timeout`. Nothing is inherited but `PATH` and `HOME`;
/// stdin is closed and stderr dropped. When the lines are in, the time is up or the output ends,
/// the process is killed and **reaped**, so a slow Spotlight leaves neither a zombie nor a
/// process running on behind a field that has moved on.
pub fn run_capped(argv: &[OsString], cwd: &Path, limit: usize, timeout: Duration) -> Vec<String> {
    run(argv, cwd, limit, timeout, None)
}

fn run(argv: &[OsString], cwd: &Path, limit: usize, timeout: Duration, owner: Option<(&Spotlight, u64)>) -> Vec<String> {
    use std::io::BufRead;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc::{self, RecvTimeoutError};

    let Some((program, args)) = argv.split_first() else {
        return Vec::new();
    };
    let spawned = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // A group of its own, so the kill below reaches anything it started too.
        .process_group(0)
        .spawn();
    let Ok(mut child) = spawned else {
        return Vec::new();
    };
    let group = i32::try_from(child.id()).ok();
    if let (Some((spot, generation)), Some(group)) = (owner, group) {
        spot.take_over(generation, group);
    }
    let (tx, rx) = mpsc::channel::<String>();
    let stdout = child.stdout.take();
    // A thread of its own for the pipe, so the deadline below is kept however the output comes.
    let reader = std::thread::spawn(move || {
        let Some(out) = stdout else { return };
        for line in std::io::BufReader::new(out).split(b'\n') {
            let Ok(line) = line else { break };
            if tx.send(String::from_utf8_lossy(&line).into_owned()).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let mut lines = Vec::new();
    while lines.len() < limit {
        if owner.is_some_and(|(spot, generation)| spot.superseded(generation)) {
            break;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match rx.recv_timeout(left.min(POLL)) {
            Ok(line) if line.trim().is_empty() => {}
            Ok(line) => lines.push(line),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    if let Some((spot, generation)) = owner {
        spot.leave(generation);
    }
    if let Some(group) = group {
        kill_group(group);
    }
    let _ = child.kill();
    let _ = child.wait();
    drop(rx);
    // Not joined: with the group gone the pipe closes and the reader ends by itself, and a
    // field waiting on it is the stall this function exists to prevent.
    drop(reader);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::Arc;

    fn mkfifo(path: &Path) {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "mkfifo");
    }

    /// "The latest search wins": typing `~ inv`, `~ invo`, `~ invoi` starts three searches, and the
    /// first two must not go on running behind a field that has moved on. Told without a clock: the
    /// first search's process forwards lines from a FIFO this test writes, so while it lives every
    /// write succeeds, and once it is killed the next write has no reader and fails (`EPIPE`).
    #[test]
    fn a_newer_search_kills_the_one_it_supersedes_and_the_old_one_returns_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let feed = dir.path().join("feed");
        mkfifo(&feed);
        let script = format!("exec cat '{}'", feed.display());
        let spot = Arc::new(Spotlight::with_argv(Box::new(move |name: &str, _| {
            if name == "first" {
                vec!["/bin/sh".into(), "-c".into(), script.clone().into()]
            } else {
                vec!["/bin/sh".into(), "-c".into(), "exit 0".into()]
            }
        })));

        let cwd = dir.path().to_path_buf();
        let first = {
            let spot = spot.clone();
            let cwd = cwd.clone();
            // No limit and an hour: only being superseded can end it early.
            std::thread::spawn(move || spot.search("first", None, &cwd, usize::MAX, Duration::from_secs(3600)))
        };
        // Blocks until the first search's `cat` has the FIFO open for reading — so it is running.
        let mut writer = std::fs::OpenOptions::new().write(true).open(&feed).unwrap();
        writer.write_all(b"/Users/me/invoice.pdf\n").unwrap();

        let second = spot.search("second", None, &cwd, usize::MAX, Duration::from_secs(3600));
        assert!(second.is_empty());

        let mut killed = false;
        for _ in 0..100_000 {
            match writer.write_all(b"/Users/me/later.pdf\n") {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {
                    killed = true;
                    break;
                }
                Err(e) => panic!("{e}"),
            }
        }
        drop(writer);
        let first = first.join().unwrap();
        assert!(killed, "the superseded search was still running after 100 000 more lines");
        assert!(first.is_empty(), "a superseded search's rows came back: {} of them", first.len());
    }

    #[test]
    fn the_latest_search_keeps_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        let spot = Spotlight::with_argv(Box::new(|name: &str, _| {
            vec!["/bin/sh".into(), "-c".into(), format!("printf '/a/{name}\\n/b/{name}\\n'").into()]
        }));
        assert_eq!(spot.search("x", None, dir.path(), 10, Duration::from_secs(30)), ["/a/x", "/b/x"]);
        assert_eq!(spot.search("y", None, dir.path(), 1, Duration::from_secs(30)), ["/a/y"]);
        // Nothing is left holding the slot once a search has ended.
        assert!(lock(&spot.running).is_none());
    }
}
