//! `/usr/bin/shortcuts`, listed and run through the shell's own runner (`shell::run`).
//!
//! The runner already keeps the rules a child process needs — its own process group, always
//! drained, always reaped, killed with its group on ⌃C and when dropped, an environment that is
//! exactly the one given (`shell/run.rs`'s module docs). This module adds what is particular to
//! Shortcuts:
//!
//! - **argv only, by identifier.** `shortcuts run <UUID> --input-path <file>`: no shell, no name
//!   (`list.rs` says why the name never reaches the argv), and the identifier is refused here
//!   unless it is a UUID, so nothing the webview sends can become a flag.
//! - **A minimal environment** ([`minimal_env`]): `PATH`, and `HOME`, `USER`, `LOGNAME`, `TMPDIR`
//!   and `LANG` when Dibs has them. Measured 2026-10-28: `env -i /usr/bin/shortcuts list` works,
//!   so nothing more is needed — and nothing of Dibs's own process (a provider key, an AWS
//!   profile) reaches a shortcut.
//! - **Input through a file the user alone can read.** The text goes in a 0600 file, created with
//!   `O_EXCL | O_NOFOLLOW` inside a 0700 folder of its own, and the folder goes when the run does
//!   ([`Scratch`]'s `Drop`) — whether it finished, failed, was stopped or was dropped mid-way. Not
//!   stdin: `shortcuts run` reads its input from `--input-path` only. A process that exits never
//!   reaches that `Drop`, so quitting removes a live run's folder by name ([`RunTrack`],
//!   `Shortcuts::kill_all_now`), and each launch sweeps what a crash left ([`sweep_scratch`]) —
//!   sparing a folder a live run still holds its lock on.
//! - **No deadline on a run** (`deadline: None`): a shortcut can ask a question and wait for as
//!   long as the user takes to answer it. The user stops it ([`Control::kill`]); a timer would
//!   stop a shortcut that was working. The listing does have one ([`LIST_TIMEOUT`]), because
//!   nobody is waiting on a dialog there.
//! - **Bounded output.** What a shortcut prints is kept up to [`OUTPUT_CAP`] bytes, and what was
//!   past it is counted — a shortcut that outputs a whole PDF as text must not hold it in Dibs.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::shell::run::{Control, Event, Program, RunSpec, ShellExit, Stdin};

use super::list::{self, Listing};

/// Where the tool is. Never looked up on `PATH`: a `shortcuts` earlier on someone's `PATH` is not
/// Apple's.
pub const SHORTCUTS: &str = "/usr/bin/shortcuts";

/// How long a listing may take. The tool answered in 27 ms on this Mac; ten seconds is for a
/// Shortcuts daemon still starting after a login, and past it the old list stays in use.
pub const LIST_TIMEOUT: Duration = Duration::from_secs(10);

/// Bytes of a listing read. A library of [`list::MAX_SHORTCUTS`] names at their longest fits.
pub const LIST_CAP: usize = 2 * 1024 * 1024;

/// Bytes of a run's output kept: what the card shows and what ↵ pastes. The rest is counted.
pub const OUTPUT_CAP: usize = 512 * 1024;

/// Bytes of a failed run's error kept, for the line the card shows.
pub const ERROR_CAP: usize = 8 * 1024;

/// The longest input handed to a shortcut, in bytes: a clip's text included. Past it the run is
/// refused before anything starts, rather than given a cut-down input.
pub const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;

/// What went wrong, in the words the card shows.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum CliError {
    #[error("Shortcuts could not be started: {0}")]
    Start(String),
    #[error("Shortcuts did not list your shortcuts within {0} seconds.")]
    ListTimedOut(u64),
    #[error("Shortcuts could not list your shortcuts ({0}).")]
    ListFailed(String),
    #[error("That is not a shortcut identifier.")]
    BadIdentifier,
    #[error("The input is {0} bytes, more than a shortcut is given.")]
    InputTooLarge(usize),
    #[error("The input could not be written for the shortcut: {0}")]
    Scratch(String),
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// What it printed, escapes removed, at most [`OUTPUT_CAP`] bytes of it.
    pub text: String,
    /// Every byte it printed.
    pub total: u64,
    pub exit: ShellExit,
    /// The first line of what it said on stderr, for a failure.
    pub error: String,
}

impl Ran {
    /// More was printed than kept.
    pub fn truncated(&self) -> bool {
        self.total > self.text.len() as u64
    }
}

/// The tool, where it is, and what its children are given.
#[derive(Debug, Clone)]
pub struct Cli {
    pub binary: PathBuf,
    pub env: Vec<(OsString, OsString)>,
    /// Where each run's private folder is made.
    pub scratch_root: PathBuf,
    pub list_timeout: Duration,
    pub output_cap: usize,
}

impl Cli {
    /// Apple's tool, the process's own minimal environment, and the user's temporary folder.
    pub fn system() -> Self {
        Self {
            binary: PathBuf::from(SHORTCUTS),
            env: minimal_env(|key| std::env::var_os(key)),
            scratch_root: std::env::temp_dir(),
            list_timeout: LIST_TIMEOUT,
            output_cap: OUTPUT_CAP,
        }
    }

    /// `shortcuts list --show-identifiers`, read. Within [`Cli::list_timeout`] or not at all.
    pub async fn list(&self) -> Result<Listing, CliError> {
        let argv = vec![self.binary.clone().into_os_string(), "list".into(), "--show-identifiers".into()];
        // Not stripped: the parser reads bytes and takes out what cannot be drawn itself, and is
        // fuzzed on exactly what the tool printed.
        let spec = spec(self, argv, Some(self.list_timeout), LIST_CAP, false);
        let result = crate::shell::run::run(spec, Control::new(), |_| {})
            .await
            .map_err(|e| CliError::Start(e.to_string()))?;
        if result.exit.timed_out {
            return Err(CliError::ListTimedOut(self.list_timeout.as_secs()));
        }
        if !result.exit.success() {
            let said = crate::shell::output::first_line(&result.stderr.text(), 200);
            return Err(CliError::ListFailed(if said.is_empty() { format!("it stopped {}", result.exit.describe()) } else { said }));
        }
        Ok(list::parse(&result.stdout.bytes()))
    }

    /// Run the shortcut `id`, with `input` as its input when there is one, until it ends, is
    /// stopped through `control`, or `deadline` passes — `None` for no deadline.
    pub async fn run(
        &self,
        id: &str,
        input: Option<&str>,
        control: Arc<Control>,
        deadline: Option<Duration>,
    ) -> Result<Ran, CliError> {
        self.run_tracked(id, input, control, deadline, &RunTrack::default()).await
    }

    /// [`Self::run`], saying in `track` the process group and the folder while each exists.
    pub async fn run_tracked(
        &self,
        id: &str,
        input: Option<&str>,
        control: Arc<Control>,
        deadline: Option<Duration>,
        track: &RunTrack,
    ) -> Result<Ran, CliError> {
        if !list::is_identifier(id) {
            return Err(CliError::BadIdentifier);
        }
        if let Some(text) = input {
            if text.len() > MAX_INPUT_BYTES {
                return Err(CliError::InputTooLarge(text.len()));
            }
        }
        let mut argv = vec![self.binary.clone().into_os_string(), "run".into(), id.to_ascii_uppercase().into()];
        // Held until the run is over, whichever way it ends — the folder goes with it.
        let scratch = match input {
            Some(text) => {
                let scratch = Scratch::new(&self.scratch_root).map_err(|e| CliError::Scratch(e.to_string()))?;
                track.set_scratch(Some(scratch.dir().to_path_buf()));
                let path = scratch.write_input(text).map_err(|e| CliError::Scratch(e.to_string()))?;
                argv.push("--input-path".into());
                argv.push(path.into_os_string());
                Some(scratch)
            }
            None => None,
        };
        // Text, whatever the shortcut's last action made: the card shows text and ↵ pastes it.
        argv.push("--output-type".into());
        argv.push("public.utf8-plain-text".into());
        let spec = spec(self, argv, deadline, self.output_cap, true);
        let result = crate::shell::run::run(spec, control, |event| {
            if let Event::Started { pid } = event {
                track.pid.store(pid, Ordering::SeqCst);
            }
        })
        .await
        .map_err(|e| CliError::Start(e.to_string()));
        // Reaped: the number may be given to another process from here, so nothing may signal it.
        track.pid.store(0, Ordering::SeqCst);
        drop(scratch);
        track.set_scratch(None);
        let result = result?;
        // Only the head was kept (`spec`), so these are the first bytes it printed — decoded
        // without `HeadTail::text`'s "… omitted …" line, which is for a person reading a log and
        // would be pasted into a document here. A character the cut went through is dropped.
        let text = whole_characters(&result.stdout.bytes());
        Ok(Ran {
            text,
            total: result.stdout.total(),
            exit: result.exit,
            error: crate::shell::output::first_line(&result.stderr.text(), 300),
        })
    }
}

/// `bytes` as text, without a character cut off at the end.
fn whole_characters(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(e) if e.error_len().is_none() => String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// The environment a shortcut gets: a fixed `PATH`, and these five when Dibs has them.
pub fn minimal_env(get: impl Fn(&str) -> Option<OsString>) -> Vec<(OsString, OsString)> {
    let mut env = vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin:/usr/sbin:/sbin"))];
    for key in ["HOME", "USER", "LOGNAME", "TMPDIR", "LANG"] {
        if let Some(value) = get(key) {
            env.push((key.into(), value));
        }
    }
    env
}

/// What one run says as it goes, for whoever must end it without waiting for it — Dibs
/// quitting (`Shortcuts::kill_all_now`): its process group while it has one, and its folder while
/// it exists.
#[derive(Debug, Default)]
pub struct RunTrack {
    pid: AtomicU32,
    scratch: Mutex<Option<PathBuf>>,
}

impl RunTrack {
    /// The process group, while the process has not been reaped; `0` before and after.
    pub fn pid(&self) -> u32 {
        self.pid.load(Ordering::SeqCst)
    }

    /// The run's folder, while it exists.
    pub fn scratch(&self) -> Option<PathBuf> {
        self.scratch.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn set_scratch(&self, dir: Option<PathBuf>) {
        *self.scratch.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = dir;
    }
}

/// A run's private folder: 0700, made new for it, and gone when the run is. Locked (`flock`) for
/// as long as it lives, so a launch's sweep — by another copy of Dibs, say — never takes a live run's.
#[derive(Debug)]
pub struct Scratch {
    dir: PathBuf,
    /// The lock, held open. Dropped after the folder is removed.
    _lock: std::fs::File,
}

/// The lock file in a run's folder.
const LOCK_FILE: &str = ".lock";

/// What every run's folder is called before its id.
const SCRATCH_PREFIX: &str = "dibs-shortcut-";

/// The input file's name in its folder.
const INPUT_FILE: &str = "input.txt";

impl Scratch {
    /// A new folder under `root`. Fails rather than reuse one that is already there.
    pub fn new(root: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;
        let dir = root.join(format!("{SCRATCH_PREFIX}{}", uuid::Uuid::now_v7().simple()));
        // Not `recursive`: the folder must be made by this call, so one that exists — planted, or
        // left over — is an error rather than a folder someone else may also be able to read.
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join(LOCK_FILE));
        let lock = match lock {
            Ok(lock) => lock,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        // SAFETY: a valid descriptor, owned by `lock` for the whole call.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let e = std::io::Error::last_os_error();
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        Ok(Self { dir, _lock: lock })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `text`, in a new 0600 file in the folder. Never follows or replaces what is there.
    pub fn write_input(&self, text: &str) -> std::io::Result<PathBuf> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let path = self.dir.join(INPUT_FILE);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // The folder is this run's own — made new, 0700, under a name nobody else chose — so it
        // goes whole, whatever the shortcut may have written beside the input.
        if let Err(e) = std::fs::remove_dir_all(&self.dir) {
            tracing::warn!("shortcuts: a run's folder could not be removed: {e}");
        }
    }
}

/// Remove every run's folder left under `root` — by a crash, a force quit, or a quit that did not
/// wait for its runs — and say how many went.
///
/// Only what is plainly a run's: a folder (never a link to one) named `dibs-shortcut-` and the
/// 32 hex digits [`Scratch::new`] gives it, owned by this user — and **not one a live run still
/// locks**, which another copy of Dibs running beside this one may hold.
pub fn sweep_scratch(root: &Path) -> usize {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = std::fs::read_dir(root) else { return 0 };
    // SAFETY: no arguments, no failure.
    let me = unsafe { libc::getuid() };
    let mut swept = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.strip_prefix(SCRATCH_PREFIX)) else { continue };
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let dir = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&dir) else { continue };
        if !meta.is_dir() || meta.uid() != me || locked(&dir) {
            continue;
        }
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => swept += 1,
            Err(e) => tracing::warn!("shortcuts: a folder a run left behind could not be removed: {e}"),
        }
    }
    swept
}

/// Whether a live run holds `dir`'s lock.
fn locked(dir: &Path) -> bool {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    let Ok(lock) = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(dir.join(LOCK_FILE)) else {
        // No lock to hold: a folder from before locks, or one whose run never got that far.
        return false;
    };
    // SAFETY: a valid descriptor, owned by `lock` for the whole call. Released when it closes.
    unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) != 0 }
}

/// The spec both calls share; `strip` and the caps are the caller's.
fn spec(cli: &Cli, argv: Vec<OsString>, timeout: Option<Duration>, cap: usize, strip: bool) -> RunSpec {
    RunSpec {
        program: Program::Argv(argv),
        // A folder that always exists and holds nothing of the user's.
        cwd: PathBuf::from("/"),
        stdin: Stdin::Null,
        env: cli.env.clone(),
        timeout,
        head_cap: cap,
        tail_cap: 0,
        strip,
        // The tool's own children are its business; when `shortcuts` exits, the run is over.
        keep_background: false,
    }
}

#[async_trait::async_trait]
impl super::catalog::Lister for Cli {
    async fn list(&self) -> Result<Listing, CliError> {
        Cli::list(self).await
    }
}

#[async_trait::async_trait]
impl super::catalog::Runs for Cli {
    async fn run(&self, id: &str, input: Option<&str>, control: Arc<Control>, deadline: Option<Duration>, track: &RunTrack) -> Result<Ran, CliError> {
        Cli::run_tracked(self, id, input, control, deadline, track).await
    }

    fn scratch_root(&self) -> Option<PathBuf> {
        Some(self.scratch_root.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_environment_is_a_fixed_path_and_five_names_and_nothing_of_dibs_own() {
        let env = minimal_env(|key| match key {
            "HOME" => Some("/Users/a".into()),
            "USER" => Some("a".into()),
            "TMPDIR" => Some("/var/folders/x/T/".into()),
            "AWS_SECRET_ACCESS_KEY" | "ANTHROPIC_API_KEY" | "PATH" => Some("leaked".into()),
            _ => None,
        });
        let names: Vec<String> = env.iter().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["PATH", "HOME", "USER", "TMPDIR"]);
        let path = &env.iter().find(|(k, _)| k == "PATH").unwrap().1;
        assert_eq!(path, "/usr/bin:/bin:/usr/sbin:/sbin", "PATH is Dibs's choice, never the process's");
        assert!(env.iter().all(|(_, v)| v != "leaked"));
    }

    #[test]
    fn a_scratch_folder_is_private_its_input_is_private_and_both_go_when_it_does() {
        let root = tempfile::tempdir().unwrap();
        let scratch = Scratch::new(root.path()).unwrap();
        let dir = scratch.dir().to_path_buf();
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        let input = scratch.write_input("secret-ish text").unwrap();
        assert_eq!(std::fs::metadata(&input).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&input).unwrap(), "secret-ish text");
        drop(scratch);
        assert!(!dir.exists(), "the run's folder outlived it");
    }

    #[test]
    fn the_input_file_is_never_written_through_a_link_or_over_a_file_already_there() {
        let root = tempfile::tempdir().unwrap();
        let scratch = Scratch::new(root.path()).unwrap();
        let target = root.path().join("elsewhere");
        std::fs::write(&target, "untouched").unwrap();
        std::os::unix::fs::symlink(&target, scratch.dir().join("input.txt")).unwrap();
        assert!(scratch.write_input("x").is_err(), "the input was written through a link");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");

        // And a plain file already in its place is not replaced: `O_NOFOLLOW` alone would allow it.
        let other = Scratch::new(root.path()).unwrap();
        std::fs::write(other.dir().join("input.txt"), "already here").unwrap();
        assert!(other.write_input("x").is_err(), "the input replaced a file that was already there");
        assert_eq!(std::fs::read_to_string(other.dir().join("input.txt")).unwrap(), "already here");
    }

    #[test]
    fn a_sweep_takes_every_runs_folder_left_behind_and_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        // As a crash leaves one: the folder, its lock file with nobody holding it, and the text the
        // user handed the shortcut.
        let dir = root.path().join(format!("{SCRATCH_PREFIX}{}", uuid::Uuid::now_v7().simple()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(LOCK_FILE), "").unwrap();
        std::fs::write(dir.join(INPUT_FILE), "the clip's whole text").unwrap();
        let other = root.path().join("dibs-shortcut-not-ours");
        std::fs::create_dir(&other).unwrap();
        let file = root.path().join(format!("dibs-shortcut-{}", uuid::Uuid::now_v7().simple()));
        std::fs::write(&file, "a file, not a run's folder").unwrap();
        let theirs = root.path().join("com.apple.something");
        std::fs::create_dir(&theirs).unwrap();
        // And a live run's, from another copy of Dibs, whose lock is held.
        let live = Scratch::new(root.path()).unwrap();
        live.write_input("still being read").unwrap();
        assert_eq!(sweep_scratch(root.path()), 1);
        assert!(!dir.exists(), "a run's input outlived Dibs");
        assert!(other.exists() && file.exists() && theirs.exists(), "the sweep took something that was not a run's folder");
        assert!(live.dir().join("input.txt").exists(), "the sweep took a live run's input");
        drop(live);
    }

    #[test]
    fn two_runs_never_share_a_folder() {
        let root = tempfile::tempdir().unwrap();
        let a = Scratch::new(root.path()).unwrap();
        let b = Scratch::new(root.path()).unwrap();
        assert_ne!(a.dir(), b.dir());
    }

    #[tokio::test]
    async fn an_identifier_that_is_not_a_uuid_never_reaches_the_tool() {
        let cli = Cli { binary: PathBuf::from("/nonexistent/shortcuts"), ..Cli::system() };
        for id in ["--help", "-i", "Take a Break", "6BD27B46-3F85-4A42-B8B1-04781446C6A7 --input-path /etc/passwd", ""] {
            assert_eq!(cli.run(id, None, Control::new(), None).await, Err(CliError::BadIdentifier), "{id:?}");
        }
    }

    #[tokio::test]
    async fn an_input_past_the_bound_is_refused_before_anything_runs() {
        let cli = Cli { binary: PathBuf::from("/nonexistent/shortcuts"), ..Cli::system() };
        let big = "x".repeat(MAX_INPUT_BYTES + 1);
        assert_eq!(
            cli.run("6BD27B46-3F85-4A42-B8B1-04781446C6A7", Some(&big), Control::new(), None).await,
            Err(CliError::InputTooLarge(MAX_INPUT_BYTES + 1))
        );
    }
}
