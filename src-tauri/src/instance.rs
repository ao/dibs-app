//! One copy of Dibs per login — and the one that runs is the build you asked for.
//!
//! ## Why single-instance alone would have made the reported bug worse
//!
//! The incident (round 7, spec repo): a copy launched at 03:59 was still running at 13:43
//! from a build that predated three fixes. `open` on a *replaced* bundle started a second
//! process, global hotkeys are first-come-first-served, so the old process kept the chord and
//! every press for six and a half hours reached code that no longer existed on disk. `TKT-044`
//! is the same thing caught with `ps`.
//!
//! `tauri-plugin-single-instance` stops the second process from running a second capture loop
//! against the same SQLite file — which is the data-loss half. But it does that by making the
//! second launch exit and telling the *first*. Wired naively, the stale process now wins every
//! time and the new build never runs at all: the same symptom with the one remaining clue (a
//! second pid in `ps`) removed.
//!
//! So the running process decides, in [`decide`], what the launch it was told about actually
//! asked for:
//!
//! | the launch was for | verdict |
//! |---|---|
//! | the very file this process is running (same inode, size and mtime — even if moved) | [`Verdict::Current`]: show the hub |
//! | a file that has **replaced** this one at the same path | [`Verdict::HandOver`]: relaunch into it |
//! | **another copy** of Dibs at another path, at least as new as this one | [`Verdict::HandOver`]: relaunch into it |
//! | another copy that is **older** than this one | [`Verdict::KeepNewer`]: keep running, say so, offer *Switch anyway* |
//! | any of those, but a bare executable rather than an `.app` | [`Verdict::CannotHandOver`]: keep running, show the hub, log the remedy |
//!
//! ## Why relaunch rather than a "Restart" banner
//!
//! The trigger is the user launching Dibs. That *is* the instruction: they asked for the
//! build on disk, so starting it fulfils the request instead of asking them to make it twice.
//! A banner would leave the stale process holding the chord until someone noticed it — and
//! the incident is precisely nine hours of nobody noticing, with the user actively looking.
//!
//! ## …except for an older copy
//!
//! The instruction is ambiguous when the copy launched is *older*. This machine has about
//! nine worktree bundles that Spotlight indexes, six registered copies and a DMG on the
//! Desktop; picking the wrong "Dibs" from Spotlight is easy and is not a request for an old
//! build. And an older build runs blind against a newer database — after an undo stream lands,
//! for one, it would show deleted clips as live. So an older copy does not take over silently:
//! this build keeps running, the hub says which copy was opened, and *Switch anyway* hands over
//! if that really was the intent ([`switch_anyway`]).
//!
//! **Older is the executable's modification time,** not the build identity. `build_label`'s
//! number is per target directory (`build.rs` `number_dir`), so two worktrees count
//! independently and their numbers say nothing about each other; `DIBS_BUILT_AT` is compiled
//! *into* the other binary, where reading it would mean executing or scanning 27 MB of someone
//! else's code; `Info.plist` carries the constant `0.1.0`. The mtime is written by the linker
//! and `codesign` when the build is made, Finder copies and DMG mounts preserve it, and it is
//! already in the [`Fingerprint`] this module takes. Its known failure — a `cp -R` without `-p`
//! makes an old copy look new — degrades to the behaviour before this check, a handover.
//!
//! ## Why the relaunch is not `AppHandle::restart`
//!
//! Read from tauri 2.11.5 (`app.rs:588-625`, `app.rs:1431-1436`, `process.rs:74-131`).
//! `restart` spawns *our own* binary, directly, as our child, and exits — it cannot start a
//! different bundle at all, which is most of what this module needs. Even for a restart in
//! place it is the wrong tool:
//!
//! - **On the main thread** it runs `cleanup_before_exit` and spawns the child before the
//!   single-instance plugin has removed its socket (that happens on `RunEvent::Exit`), while our
//!   listener is still alive. A child that connects in that window hands its launch to us and
//!   exits, and then we exit: **no copy running at all**. Off the main thread it spawns only after
//!   `RunEvent::Exit`, so the socket is gone and that race does not happen — the hazard is
//!   which thread happens to call it.
//! - Either way it stops no capture and passes no baseline (a copy made in the gap is lost),
//!   has no once-only guard, no fallback if the child fails, and re-passes our own argv.
//!
//! So [`hand_over`] is **the only way Dibs restarts itself** — for a newer build, for
//! *Switch anyway*, and for an updater. It spawns a small waiter ([`waiter_command`]) that waits
//! for our pid to be gone and only then asks LaunchServices for the successor — LaunchServices
//! rather than a direct spawn, because that is how the user launched it and it makes the
//! successor its own app rather than our child.
//!
//! ## A successor that never starts
//!
//! Stopping capture and exiting is irreversible from here, and a successor can fail: a build
//! that panics in `setup`, a bundle deleted in the second between launch and handover, a
//! Gatekeeper refusal. Fire-and-forget would then leave **no copy running at all, silently** — the
//! one outcome a clipboard manager must not have. So the handover is a handshake:
//!
//! 1. The successor is started with `--dibs-ready=<file>`. Once its capture loop is running
//!    ([`started`]), it puts the ready file in place, whole, with its pid in it.
//! 2. The waiter gives it [`READY_TIMEOUT`], and then [`GRACE`] more to be sure the pid in the
//!    report is still alive and is that bundle's — a build that reported and crashed counts as one
//!    that did not start, and a reused pid as no report.
//! 3. A successor still running without a report is stuck (or slower than the timeout): every
//!    launch after that, the fallback's included, would be handed to it and exit. So it is asked
//!    to quit (SIGTERM, never SIGKILL — the run.sh rule), and if it will not, the alert names its
//!    pid instead of giving advice that cannot work. Only this user's processes, at that exact
//!    path, are ever asked. A successor stopped here may be **mid-migration** — SIGTERM ends it
//!    without a destructor — which is why each migration must run in one transaction.
//! 4. Then, when there is a build to come back to — this one's bundle, still on disk exactly as
//!    it started ([`fallback_bundle`]), or one the caller moved aside ([`HandOverRequest`]), or
//!    the successor once more when the caller names it as its own fallback — the waiter
//!    starts *it* with `--dibs-handover-failed=<successor>`, and the hub says which build did
//!    not start and where the log is (not for a second try of itself, which has no other build to
//!    name). The fallback has its own report file, so a slow
//!    successor's late report is credited to the successor, and accepted, never to the fallback;
//!    and the fallback's launch, if it reaches a slow successor, is recognised as the waiter's
//!    ([`is_waiters_fallback`]) rather than mistaken for the user opening an older copy.
//! 5. With nothing to come back to it puts up an `osascript` alert worded for the case
//!    ([`alerts`]): never "open Dibs again" when the build that failed is the one on disk.
//!
//! Not covered by the handshake: a successor that reports and then *hangs* — it is alive, so it
//! passes. The user's next launch finds it out instead: it asks the running copy to answer, gets
//! nothing, and names the pid to quit ("A running copy that does not answer", below).
//!
//! Everything the waiter prints, and `open`'s own complaints, are appended to the log.
//!
//! ## What must never happen on the way out
//!
//! A handover leaves through `app.exit(0)` — the same `RunEvent::Exit` as any quit. So
//! **quit-time clearing (`clipboard.clearHistoryOnQuit`, DIBS-115) runs on `RunEvent::Exit` only
//! when [`is_handing_over`] is false** (`lib.rs::on_exit`), and on the user's Quit doors
//! (`ipc::commands::quit_by_user`), and never in a `Drop`: unguarded it would delete the
//! history this build is handing to its successor. `tests/architecture.rs` holds the guard's
//! place, before the erase.
//!
//! ## One login, not one machine
//!
//! The plugin's socket is `/tmp/<identifier>_si.sock` — one path for the whole machine, created
//! with the umask's permissions. A second macOS user's copy cannot connect to the first user's
//! socket, so the plugin lets it run normally, unguarded: two users each get one copy, against
//! their own databases, and neither is protected from running twice within their own login
//! while the other user's socket holds the path. Accepted, because the app's data is per user and
//! a second concurrent GUI login is rare; fixing it means a per-user socket the plugin does not
//! offer.
//!
//! ## A running copy that does not answer
//!
//! The plugin's handshake is one way: a second launch connects, writes its argv and exits 0,
//! whether or not anything reads it. So a first copy whose main thread is hung (the
//! `run_on_main_thread` in [`show_hub`] never runs), or whose runtime is wedged (the connection
//! waits in the listen queue, never accepted), swallowed every launch: the user opened Dibs,
//! nothing appeared, and the one process that could have said why had already exited.
//!
//! So before the plugin runs, a launch asks the running copy to answer ([`ask_running_copy`]): it
//! sends `--dibs-answer=<file>` down the same socket, and the running copy creates that file
//! **from its main thread** ([`answer_from_the_main_thread`]) — the thread the real launch, sent
//! straight after, needs. An acknowledgement of the app's own rather than anything the plugin offers,
//! because the plugin offers none.
//!
//! **Busy is not stuck, and gone is neither.** Dibs's own sync commands run on the main thread —
//! erasing the history, the quit that erases it first — so a copy can be silent for seconds and
//! fine. While it is silent the launch keeps looking: a copy that has gone (its process ended, or
//! its socket did) means the plugin will find no one, and this launch becomes the copy that runs;
//! one that answers late is answered. Only after [`ASK_TIMING`]'s `stuck_after` does it put up an
//! alert naming the pid ([`stuck_copy_alert`]) — and even then it **forwards the launch**, so a
//! copy that recovers still shows its hub. Nothing here exits in the plugin's place.
//!
//! **A copy that is quitting says so**: the quit doors rewrite its marker as `quitting <pid>`
//! ([`begin_quitting`]) before the erase-on-quit work starts. A launch that finds that waits for
//! the copy to be gone and then goes ahead, instead of handing its launch to a process on its way
//! out — which left no copy running at all.
//!
//! **Only a copy that has said it answers is asked.** [`started`] writes the running copy's pid to
//! a marker ([`answering_marker`]) once capture is running, and removes it on the way out. With no
//! marker — a build from before this, or a copy still in `setup` — the launch goes ahead exactly
//! as before. Asking an older build would be worse than not asking: it takes the question for a
//! launch and never answers. And a marker is only believed about the process actually listening:
//! the socket's peer pid (`LOCAL_PEERPID`) must be the marker's, because a marker outlives a crash,
//! a `SIGTERM` and the exit watchdog, and its pid can be reused by an unrelated process.
//!
//! ## Why a copy made during the relaunch is not lost
//!
//! The poller deliberately ignores whatever is on the pasteboard at launch (`poller::start`
//! takes its baseline then), which is right for a cold start and wrong for a handover: a copy
//! made in the second it takes the successor to start would be skipped. So the predecessor
//! stops its poller — waiting for an in-flight capture to *finish*, never killing it — and
//! passes the last pasteboard state it processed as `--dibs-handoff=<changeCount>`. The
//! successor starts from that baseline instead of "now", and captures the newest copy made in
//! the gap on its first tick. A capture still running at the deadline is handed over as
//! [`CAPTURE_WHAT_IS_THERE`] rather than lost ([`wait_for_stop`]).
//!
//! ## Why a bare executable is never relaunched into
//!
//! A bare `target/debug/dibs` is almost always `tauri dev`'s child, and `tauri dev` exits when
//! its child does — taking the Vite server with it. Relaunching into that binary would give a
//! webview pointed at a dead dev server, after this process had already given up capture. So
//! that case keeps the running build, shows its hub, and says at `warn` what to do instead.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// The flag a predecessor passes to its successor: `--dibs-handoff=<changeCount>`.
///
/// Present means "you were started by a copy of Dibs that handed over to you". The value is the last
/// pasteboard `changeCount` the predecessor processed, and may be empty when it could not say.
pub const HANDOFF_FLAG: &str = "--dibs-handoff=";

/// `--dibs-ready=<file>`: create this file once capture is running, so the waiter knows the
/// handover worked. See [`started`].
pub const READY_FLAG: &str = "--dibs-ready=";

/// `--dibs-handover-failed=<bundle>`: the waiter started this build again because `<bundle>`
/// never reported capturing. The hub says so.
pub const HANDOVER_FAILED_FLAG: &str = "--dibs-handover-failed=";

/// A handover baseline that makes the successor capture whatever is on the pasteboard on its
/// first tick.
///
/// Sent when the predecessor's last capture was still running at the deadline. That capture may
/// never land — blobs are written before the row, and the process is about to exit — and an
/// ordinary baseline would make the successor ignore the pasteboard, so the copy would be in
/// neither process. Recording it twice costs a copy count, which dedupe absorbs; losing it is
/// the one thing a clipboard manager must not do. Zero works because `changeCount` only rises
/// and a pasteboard anyone has copied to is past it (`poller::initial_baseline` accepts it).
pub const CAPTURE_WHAT_IS_THERE: u64 = 0;

/// Enough of a file's identity to tell *the same file* from *a file that replaced it*.
///
/// Not a hash: hashing a 27 MB executable on every launch to answer a question `stat` answers
/// is cost for nothing. A rebuild, a re-sign (`codesign --force` rewrites the file) or a
/// Finder replace changes the inode or the mtime; a move within a volume changes neither,
/// which is what lets a moved bundle still count as the same build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    pub dev: u64,
    pub ino: u64,
    pub len: u64,
    pub mtime: i64,
    pub mtime_nsec: i64,
}

impl Fingerprint {
    /// `None` when the file cannot be read, which every caller treats as "cannot tell".
    #[cfg(unix)]
    pub fn of(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        })
    }

    #[cfg(not(unix))]
    pub fn of(_path: &Path) -> Option<Self> {
        None
    }

    /// Built before `other`, judged by modification time. See the module docs for why mtime.
    pub fn is_older_than(&self, other: &Fingerprint) -> bool {
        (self.mtime, self.mtime_nsec) < (other.mtime, other.mtime_nsec)
    }
}

/// What this process is running, captured once at startup — before anything can replace it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningBuild {
    /// Canonical, so a symlinked `target/` and its real path compare equal.
    pub exe: PathBuf,
    pub fingerprint: Option<Fingerprint>,
}

impl RunningBuild {
    /// Read `current_exe` and stat it. Call this first thing in `run()`.
    pub fn capture() -> Self {
        let exe = std::env::current_exe()
            .map(|path| canonical(&path))
            .unwrap_or_default();
        let fingerprint = Fingerprint::of(&exe);
        Self { exe, fingerprint }
    }
}

/// Why the launch was for a different build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Something rebuilt or reinstalled the file this process was started from.
    ReplacedOnDisk,
    /// A copy of Dibs at another path was launched.
    AnotherCopy,
}

impl Why {
    fn says(self) -> &'static str {
        match self {
            Why::ReplacedOnDisk => "the executable this process was started from has been replaced on disk",
            Why::AnotherCopy => "a different copy of Dibs was launched",
        }
    }
}

/// What the running process does about a launch it was told about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The launch was for this very build: bring the hub forward, because the user opened
    /// Dibs and it should appear.
    Current,
    /// The launch was for a different build in an `.app` bundle: relaunch into it.
    HandOver { bundle: PathBuf, why: Why },
    /// The launch was for a different build that is a bare executable. Keep this one.
    CannotHandOver { requested: PathBuf, why: Why },
    /// The launch was for another copy that is older than this build: keep this one, say so,
    /// and offer to switch anyway.
    KeepNewer { bundle: PathBuf },
}

/// The judgement, with every fact already read.
///
/// `requested` is the canonical path of the executable the launch was for and `on_disk` is
/// what is at that path *now*. Pure, so every row of the module table is a test.
pub fn decide(running: &RunningBuild, requested: &Path, on_disk: Option<Fingerprint>) -> Verdict {
    // Nothing launchable there now — the file went away between the launch and this check.
    // There is nothing better to run than what is running, so keep it.
    let Some(on_disk) = on_disk else {
        return Verdict::Current;
    };

    // The same file, whatever path it was reached by. Compared on the fingerprint rather than
    // the path, because a bundle moved from ~/Downloads to /Applications while running keeps
    // its inode and is still exactly this build.
    if running.fingerprint == Some(on_disk) {
        return Verdict::Current;
    }

    let why = if requested == running.exe {
        // The same path with a different file. Only claimed when this process actually knew
        // its own fingerprint: without it, "different" cannot be told from "unknown", and a
        // relaunch on a guess would trade a working build for a restart nobody asked for.
        if running.fingerprint.is_none() {
            return Verdict::Current;
        }
        Why::ReplacedOnDisk
    } else {
        Why::AnotherCopy
    };

    // Only another copy can be "older" in a way that matters: a file that replaced ours at our
    // own path is what is installed now, and the build this process runs no longer exists on
    // disk to be kept.
    let older = why == Why::AnotherCopy
        && running
            .fingerprint
            .is_some_and(|ours| on_disk.is_older_than(&ours));

    match bundle_of(requested) {
        Some(bundle) if older => Verdict::KeepNewer { bundle },
        Some(bundle) => Verdict::HandOver { bundle, why },
        None => Verdict::CannotHandOver {
            requested: requested.to_path_buf(),
            why,
        },
    }
}

/// `…/Name.app/Contents/MacOS/exe` → `…/Name.app`, or `None` for anything that is not the
/// executable of an app bundle.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    let contents = macos_dir.parent()?;
    let bundle = contents.parent()?;
    let named = |path: &Path, name: &str| {
        matches!(path.components().next_back(), Some(Component::Normal(n)) if n == name)
    };
    let is_app = bundle
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
    (named(macos_dir, "MacOS") && named(contents, "Contents") && is_app).then(|| bundle.to_path_buf())
}

/// The executable a second launch was for, from the argv and cwd it sent.
///
/// `argv[0]` is absolute when LaunchServices or a LaunchAgent starts the app, relative when a
/// shell does (`./dibs`), and a bare name when it was found on `PATH` — which cannot be
/// resolved honestly from here, so that is `None` and the caller checks its own path instead.
pub fn requested_exe(argv: &[String], cwd: &str) -> Option<PathBuf> {
    let first = argv.first().map(String::as_str).filter(|a| !a.is_empty())?;
    let path = Path::new(first);
    if path.is_absolute() {
        return Some(path.to_path_buf());
    }
    if !first.contains('/') {
        return None;
    }
    let cwd = Path::new(cwd);
    cwd.is_absolute().then(|| cwd.join(path))
}

/// What the waiter brings back when the successor never reports capturing: this build's own
/// bundle, if it is still on disk exactly as this process started from it.
///
/// `None` when there is nothing to come back to — the successor replaced this build at its own
/// path, the file changed or vanished, this process never knew its fingerprint, it is a bare
/// executable with no bundle to open, or the successor *is* this bundle (bringing back the
/// thing that just failed to start would only fail again).
pub fn fallback_bundle(
    running: &RunningBuild,
    now: Option<Fingerprint>,
    successor: &Path,
) -> Option<PathBuf> {
    let own = bundle_of(&running.exe)?;
    let unchanged = running.fingerprint.is_some() && now == running.fingerprint;
    (unchanged && own != successor).then_some(own)
}

/// The value of `flag` in this process's own argv, skipping `argv[0]` (a path, never a flag).
fn flag_value<I: IntoIterator<Item = String>>(args: I, flag: &str) -> Option<String> {
    args.into_iter()
        .skip(1)
        .find_map(|arg| arg.strip_prefix(flag).map(str::to_string))
}

/// What a predecessor handed over, read from this process's own argv.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handoff {
    /// The last pasteboard `changeCount` the predecessor processed, if it could say.
    pub baseline: Option<u64>,
}

/// `Some` when this process was started by a predecessor handing over.
pub fn handoff_from_args<I: IntoIterator<Item = String>>(args: I) -> Option<Handoff> {
    flag_value(args, HANDOFF_FLAG).map(|value| Handoff {
        baseline: value.trim().parse().ok(),
    })
}

/// The bundle a failed handover was for, when the waiter started this build again.
pub fn handover_failed_from_args<I: IntoIterator<Item = String>>(args: I) -> Option<String> {
    flag_value(args, HANDOVER_FAILED_FLAG).filter(|bundle| !bundle.is_empty())
}

/// Whether [`started`] should draw the hub for this launch: whenever a predecessor handed over to
/// it, an update's included. The user asked for this build — opened it, chose *Switch anyway*, or
/// asked for the update — so the hub appears, and its footer names the build that answered.
pub fn show_hub_in_started(args: &[String]) -> bool {
    handoff_from_args(args.iter().cloned()).is_some()
}

/// The file to create once capture is running — only ever one this module names.
///
/// The path arrives in argv, which anyone can write, and creating a file is a side effect. So
/// it must be absolute and named like [`ready_file_for`]'s output; anything else is ignored.
/// (It is created with `create_new`, too, so even a matching name never truncates a file.)
pub fn ready_file_from_args<I: IntoIterator<Item = String>>(args: I) -> Option<PathBuf> {
    let path = PathBuf::from(flag_value(args, READY_FLAG)?);
    let named_by_us = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("dibs-handover-") && name.ends_with(".ready"));
    (path.is_absolute() && named_by_us).then_some(path)
}

/// The ready file for one handover: per process and per attempt, in this user's temp dir.
pub fn ready_file_for(dir: &Path, pid: u32, attempt: u128) -> PathBuf {
    dir.join(format!("dibs-handover-{pid}-{attempt}.ready"))
}

/// How long the waiter gives a successor to report that it is capturing.
///
/// A cold start is well under two seconds; the store's launch path skips its integrity check
/// on a large database rather than run it (`store/recovery.rs`). Twenty is generous enough that
/// only a successor that is not coming misses it.
pub const READY_TIMEOUT: Duration = Duration::from_secs(20);

/// How much longer than [`READY_TIMEOUT`] the waiter gives a successor that has said it is copying
/// its history aside before migrating it ([`report_opening`]), for as long as that process is
/// alive and running from the bundle.
///
/// The copy is `VACUUM INTO` (`store::migrations::back_up_before_migrating`), which runs inside
/// `setup` before capture starts, so before the ready report — and on a history of a gigabyte or
/// more it alone outlasts twenty seconds. Without a word the waiter took the successor for stuck,
/// SIGTERMed it mid-copy and brought the previous build back, at every update. Bounded, so a
/// successor that hangs while it opens is still found out; ten minutes is several times the copy
/// of the 10 GB histories this class of app is reported to grow.
pub const OPENING_TIMEOUT: Duration = Duration::from_secs(600);

/// Beside the ready file, while the successor copies its history aside: `<ready>.opening`, holding
/// its pid.
pub const OPENING_SUFFIX: &str = ".opening";

/// How long the waiter waits for this process to be gone before giving up on the handover.
///
/// Well past [`EXIT_WATCHDOG`], which ends the process itself; a process still here after that
/// is stuck in the kernel, and starting a successor beside it would be two copies of Dibs.
pub const PREDECESSOR_EXIT_DEADLINE: Duration = Duration::from_secs(30);

/// The waiter's short waits:
///
/// - a successor that reported capturing must still be alive this much later, because one
///   that wrote its report and then crashed would otherwise leave nothing running and no alert;
/// - a successor that never reported, asked to quit, gets this long to go;
/// - with nothing to bring back, a late report gets this one last chance before the alert.
pub const GRACE: Duration = Duration::from_secs(5);

/// Why a handover is happening. It decides what the alert tells the user will work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// A different build was launched while this one ran.
    Relaunch,
    /// *Switch anyway*, to an older copy.
    Switch,
    /// An update installed a new version.
    Update,
}

/// What a caller asks [`hand_over`] for.
#[derive(Debug, Clone, Copy)]
pub struct HandOverRequest<'a> {
    pub successor: &'a Path,
    pub purpose: Purpose,
    /// What the waiter starts again if the successor never reports capturing. `None` means
    /// this build's own bundle, when it is still on disk exactly as it started from it
    /// ([`fallback_bundle`]) — which an in-place update has just destroyed. So an updater moves
    /// the old bundle aside before installing and passes that copy here. The successor itself
    /// means "start it once more" ([`chosen_fallback`]).
    pub fallback: Option<&'a Path>,
    /// For the log.
    pub reason: &'a str,
}

/// A bundle `open` may be given: an absolute path to an `.app`.
///
/// The path came from another process's argv, or from an updater. Absolute means it begins
/// with `/`, so `open` can never read it as one of its options (`-a`, `-n`, …); the `-` check
/// states that rather than leaving it to be inferred. `.app` keeps `open` from being pointed at
/// a document or a folder, which it would cheerfully open in Finder instead.
pub fn check_bundle(path: &Path) -> Result<(), String> {
    let starts_with_dash = path.as_os_str().as_encoded_bytes().first() == Some(&b'-');
    if !path.is_absolute() || starts_with_dash {
        return Err(format!("{} is not an absolute path", path.display()));
    }
    if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("app")) {
        return Err(format!("{} is not an .app bundle", path.display()));
    }
    Ok(())
}

/// The fallback for one handover: the caller's if it named one, else this build's own
/// ([`fallback_bundle`]), but never as the successor — an in-place rebuild that failed to start
/// would only fail again.
///
/// The caller's is kept even when it is the successor: a caller names the successor when it has
/// no other build to come back to, and starting it once more is then the only one there is.
/// Dropping it left such a caller with no fallback at all (review M2).
pub fn chosen_fallback(explicit: Option<&Path>, own: Option<PathBuf>, successor: &Path) -> Option<PathBuf> {
    explicit
        .map(Path::to_path_buf)
        .or_else(|| own.filter(|own| own != successor))
}

/// Whether this launch is the waiter's second try of the very bundle that did not start
/// (`failed`, from `--dibs-handover-failed`, canonical as `hand_over` made it): a caller named
/// the successor as its own fallback ([`chosen_fallback`]). `exe`: this process's
/// executable, as `current_exe` gives it, whose bundle is compared canonical.
pub fn is_second_try(failed: &Path, exe: Option<&Path>) -> bool {
    let Some(bundle) = exe.and_then(bundle_of) else {
        return false;
    };
    let own = std::fs::canonicalize(&bundle).unwrap_or_else(|_| bundle.clone());
    if own == failed {
        return true;
    }
    let translocation = bundle
        .parent()
        .filter(|d| d.file_name().is_some_and(|name| name == "d"))
        .and_then(Path::parent)
        .and_then(Path::parent)
        .is_some_and(|root| root.file_name().is_some_and(|name| name == "AppTranslocation"));
    translocation && bundle.file_name() == failed.file_name()
}

/// A launch the handover's own waiter made — the previous build started again because this one
/// had not reported capturing in time — rather than one the user made.
///
/// It reaches a successor that was merely slow: the waiter's fallback finds this build's socket
/// and hands its argv here. Treated as a user's launch it would read as "an older copy was
/// opened" (a false banner) or as a newer build to hand over to; it is neither.
pub fn is_waiters_fallback(argv: &[String]) -> bool {
    handover_failed_from_args(argv.iter().cloned()).is_some()
}

/// What the waiter puts on screen when no copy of Dibs is left to say it. Written here rather than in
/// the script, so the words are tested and the script only shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alerts {
    /// The predecessor did not quit, so nothing was started.
    pub never_quit: String,
    /// The successor did not start, and there was nothing to bring back.
    pub nothing_to_return_to: String,
    /// The successor did not start, and neither did the build brought back.
    pub neither_started: String,
    /// Either side of the pid of a successor that hung and would not quit.
    pub stuck_head: String,
    pub stuck_tail: String,
}

/// The alerts for one handover, worded for what will actually work. "Open Dibs again" is
/// never the advice when the build that failed is the one on disk — after an in-place rebuild
/// or update it is the only one there, and opening it would fail the same way. Except once: a
/// successor that is its own fallback, stuck before the waiter could make its second try
/// ([`chosen_fallback`]), is told to open it again, and what to do if it sticks again.
pub fn alerts(
    purpose: Purpose,
    predecessor: u32,
    successor: &Path,
    fallback: Option<&Path>,
    log: Option<&Path>,
) -> Alerts {
    let log = log.map_or_else(String::new, |log| format!(" The log is at {}.", log.display()));
    let s = successor.display();
    // For an update, not "install Dibs again": the latest release *is* the update that did not
    // start. The version to go back to is the one composing this alert — the predecessor's own —
    // named, with install.sh's documented `DIBS_VERSION` setting (docs/distribution.md).
    let remedy = match purpose {
        Purpose::Update => {
            let running = env!("CARGO_PKG_VERSION");
            format!(
                "Installing the latest release again would install the same update. Reinstall Dibs {running} — the install command in Dibs's README, with DIBS_VERSION={running} — or wait for a release that fixes the update."
            )
        }
        Purpose::Relaunch | Purpose::Switch => {
            "Opening it again would fail the same way: install a copy of Dibs that works, then open that.".to_string()
        }
    };
    let nothing_to_return_to = match purpose {
        Purpose::Update => format!(
            "The update to Dibs at {s} did not start, and the version before it is no longer on disk. {remedy}{log}"
        ),
        Purpose::Relaunch | Purpose::Switch => format!(
            "{s} did not start, and the build it was replacing is no longer on disk. {remedy}{log}"
        ),
    };
    // A successor named as its own fallback is the same build, started once more
    // ([`chosen_fallback`]). "The build it was replacing" would name it twice.
    let once_more = fallback == Some(successor);
    let neither_started = match (purpose, fallback) {
        (_, Some(_)) if once_more => format!("{s} did not start, nor when it was started once more. {remedy}{log}"),
        (Purpose::Update, Some(f)) => format!(
            "Neither the update at {s} nor the version before it, at {}, started. {remedy}{log}",
            f.display()
        ),
        (_, Some(f)) => format!(
            "Neither {s} nor the build it was replacing, {}, started. {remedy}{log}",
            f.display()
        ),
        (_, None) => nothing_to_return_to.clone(),
    };
    let after_quitting = match fallback {
        None => format!(" {remedy}"),
        Some(f) if once_more => format!(
            " Then open {} again. If it stops responding again, install a copy of Dibs that works, then open that.",
            f.display()
        ),
        Some(f) => format!(" Then open {} to go back to the build before it.", f.display()),
    };
    Alerts {
        never_quit: format!(
            "The previous copy of Dibs (process {predecessor}) did not quit, so {s} was not started. Quit it in Activity Monitor, then open Dibs again.{log}"
        ),
        nothing_to_return_to,
        neither_started,
        stuck_head: format!("{s} stopped responding while it was starting, and did not quit when asked (process "),
        stuck_tail: format!("). Quit it in Activity Monitor.{after_quitting}{log}"),
    }
}

/// The programs the waiter runs. Arguments too, so tests can substitute fakes.
#[derive(Debug, Clone, Copy)]
pub struct WaiterTools<'a> {
    pub open: &'a str,
    pub osascript: &'a str,
}

/// The real ones, by absolute path so `PATH` cannot change what runs.
pub const SYSTEM_TOOLS: WaiterTools<'static> = WaiterTools {
    open: "/usr/bin/open",
    osascript: "/usr/bin/osascript",
};

/// Everything one handover's waiter needs to know.
#[derive(Debug, Clone, Copy)]
pub struct WaiterPlan<'a> {
    /// This process: the successor starts only once it is gone.
    pub predecessor: u32,
    /// The bundle to start. Canonical, because the waiter finds a stuck one by this path.
    pub successor: &'a Path,
    /// The file the successor creates, with its pid in it, once it is capturing.
    pub ready_file: &'a Path,
    /// What to start again if the successor never reports ([`chosen_fallback`]).
    pub fallback: Option<&'a Path>,
    /// The fallback's own report file. One per attempt: a slow successor's late report must
    /// never be taken for the fallback's, nor the other way round.
    pub fallback_ready_file: &'a Path,
    pub ready_timeout: Duration,
    /// [`OPENING_TIMEOUT`].
    pub opening_timeout: Duration,
    pub exit_deadline: Duration,
    pub grace: Duration,
    pub alerts: &'a Alerts,
}

/// The waiter. **A constant: every input is a positional argument**, never text in the script —
/// the successor's path came from another process's argv, and a quote in it must stay a quote
/// in a filename. `$1`…`${16}`: predecessor pid, successor, report files, fallback, timeouts,
/// tools and alerts. The baseline arrives on stdin, so the waiter can be spawned before capture
/// is stopped.
const WAITER_SCRIPT: &str = r#"pid=$1 successor=$2 ready=$3 fallback=$4 fallback_ready=$5 ready_secs=$6 exit_secs=$7 grace_secs=$8 open=$9
osascript=${10} never_quit=${11} nothing_to_return_to=${12} neither_started=${13} stuck_head=${14} stuck_tail=${15}
opening_secs=${16}
IFS= read -r baseline
say() { printf '%s  INFO dibs-handover: %s\n' "$(/bin/date -u +%Y-%m-%dT%H:%M:%SZ)" "$*" >&2; }
# Deadlines are wall-clock, not a count of sleeps: on a loaded machine each tick's forks take
# longer than the sleep, and twenty seconds of ticks became a minute. `date +%s` has one-second
# steps, so a deadline is `secs + 1` away and never comes early.
deadline() { echo $(( $(/bin/date +%s) + $1 + 1 )); }
passed() { [ "$(/bin/date +%s)" -ge "$1" ]; }
alert() { "$osascript" -e 'on run argv' -e 'display alert (item 1 of argv) message (item 2 of argv) as critical' -e 'end run' "Dibs did not restart" "$1" >/dev/null 2>&1; }
# Alive and not a zombie. `ps -o state=`, not `kill -0`: a zombie holds no socket, no chord and
# no database, and `kill -0` succeeds on one, so a loop built on it can wait for ever (run.sh's
# wait_for_exit says the same).
alive() { case "$(/bin/ps -o state= -p "$1" 2>/dev/null | /usr/bin/tr -d ' ')" in ''|Z*) return 1 ;; esac; }
# This user's live processes running from a bundle's executable directory — the only ones the
# waiter may ask to quit. This user's, by real uid (POSIX `-U`, as `ps -x` is on macOS): with
# `-A`, a second user's copy running from a shared /Applications matched too, the kill failed
# with EPERM, and the alert named someone else's pid and started no fallback.
running_from() {
  /bin/ps -U "$(/usr/bin/id -u)" -o pid=,state=,args= 2>/dev/null | while read -r p s a; do
    case "$s" in Z*) continue ;; esac
    case "$a" in "$1/Contents/MacOS/"*) printf '%s ' "$p" ;; esac
  done
}
# runs_from <bundle> <command line>: at the bundle's own path, or where Gatekeeper's App
# Translocation runs a quarantined copy of it (…/AppTranslocation/<id>/d/<name>.app) — which is
# what opening a new copy straight from its downloaded DMG does, and that build is healthy.
runs_from() {
  case "$2" in
    "$1/Contents/MacOS/"*) return 0 ;;
    */AppTranslocation/*/"${1##*/}/Contents/MacOS/"*) return 0 ;;
  esac
  return 1
}
# confirm <file> <bundle>: the report is a pid, and it counts only if that process is still
# alive after the grace period — one that reported and then crashed would otherwise leave
# nothing running and no alert — and is that bundle's, so a reused pid is not mistaken for it. Reports
# are written whole (report_ready links a finished file into place), so an empty one is not a
# report in progress; it is not a report.
confirm() {
  rpid=$(/usr/bin/tr -cd '0-9' 2>/dev/null < "$1")
  /bin/rm -f "$1" "$1.opening"
  if [ -z "$rpid" ]; then say "$2 left an empty report"; return 1; fi
  /bin/sleep "$grace_secs"
  if ! alive "$rpid"; then say "$2 reported capturing, then exited (pid $rpid)"; return 1; fi
  if ! runs_from "$2" "$(/bin/ps -o args= -p "$rpid" 2>/dev/null)"; then
    say "$2 reported capturing as pid $rpid, which is not running from it"
    return 1
  fi
  say "$2 is capturing (pid $rpid)"
  return 0
}
# launch <bundle> <its ready file> <extra flag or empty> <the successor's file, whose late
# report also counts, or empty>: start it, then wait for a report.
launch() {
  /bin/rm -f "$2" "$2.opening"
  if [ -n "$3" ]; then
    "$open" -n "$1" --args "--dibs-handoff=$baseline" "--dibs-ready=$2" "$3" || { say "open could not start $1"; return 1; }
  else
    "$open" -n "$1" --args "--dibs-handoff=$baseline" "--dibs-ready=$2" || { say "open could not start $1"; return 1; }
  fi
  by=$(deadline "$ready_secs") opening=""
  while :; do
    if [ -e "$2" ]; then confirm "$2" "$1"; return; fi
    if [ -n "$4" ] && [ -e "$4" ] && confirm "$4" "$successor"; then return 0; fi
    # A build copying its history aside before it migrates it says so, and is given longer — once,
    # and only while that process is alive and running from the bundle (OPENING_TIMEOUT).
    if [ -z "$opening" ] && [ -e "$2.opening" ]; then
      opening=$(/usr/bin/tr -cd '0-9' 2>/dev/null < "$2.opening")
      if [ -n "$opening" ] && alive "$opening" && runs_from "$1" "$(/bin/ps -o args= -p "$opening" 2>/dev/null)"; then
        say "$1 is copying its history aside before upgrading it (pid $opening); waiting up to ${opening_secs}s more"
        by=$(deadline "$opening_secs")
      else
        opening=none
      fi
    fi
    if [ -n "$opening" ] && [ "$opening" != none ] && ! alive "$opening"; then
      say "$1 exited while copying its history aside (pid $opening)"
      break
    fi
    passed "$by" && break
    /bin/sleep 0.1
  done
  say "$1 did not report capturing within ${ready_secs}s"
  return 1
}
# Stop every unreported process at the exact bundle path before another launch.
stop_unreported() {
  stuck=$(running_from "$1")
  [ -z "$stuck" ] && return 0
  say "$1 is still running without having reported (pid ${stuck% }); asking it to quit"
  kill -TERM $stuck 2>/dev/null
  by=$(deadline "$grace_secs")
  while :; do
    still=""
    for p in $stuck; do alive "$p" && still="$still $p"; done
    [ -z "$still" ] && return 0
    if passed "$by"; then
      say "$1 did not quit (pid$still)"
      alert "$stuck_head${still# }$stuck_tail"
      return 1
    fi
    /bin/sleep 0.1
  done
}

# 1. Wait until the predecessor is gone.
by=$(deadline "$exit_secs")
while alive "$pid"; do
  if passed "$by"; then
    say "the previous copy (pid $pid) is still running after ${exit_secs}s; not starting $successor"
    alert "$never_quit"
    exit 1
  fi
  /bin/sleep 0.05
done

# 2. The successor.
launch "$successor" "$ready" "" "" && exit 0

# 3. A successor still running without a report is stuck, or slower than the timeout. Every
# later open would be handed to it and exit, so it must be gone first.
stop_unreported "$successor" || exit 1

# 4. Bring back the build that handed over, if there is one. A late report from the successor
# still counts while it starts: one not found above may yet come up.
if [ -n "$fallback" ]; then
  say "starting $fallback again"
  launch "$fallback" "$fallback_ready" "--dibs-handover-failed=$successor" "$ready" && exit 0
  alert "$neither_started"
  exit 1
fi

# 5. Nothing to bring back. One last chance for a late report, then say it on the screen,
#    because no copy is left running to.
by=$(deadline "$grace_secs")
until passed "$by"; do
  if [ -e "$ready" ] && confirm "$ready" "$successor"; then exit 0; fi
  /bin/sleep 0.1
done
say "no copy of Dibs is running"
alert "$nothing_to_return_to"
exit 1
"#;

/// The program and arguments for one handover's waiter. See [`WAITER_SCRIPT`].
///
/// `-n` on every `open`, because without it `open` may simply re-activate a bundle
/// LaunchServices still thinks is running; the predecessor is gone by the time it runs, so `-n`
/// cannot make two.
pub fn waiter_command(plan: &WaiterPlan<'_>, tools: &WaiterTools<'_>) -> (&'static str, Vec<OsString>) {
    let secs = |d: Duration| OsString::from(d.as_secs().max(1).to_string());
    let alerts = plan.alerts;
    (
        "/bin/sh",
        vec![
            OsString::from("-c"),
            OsString::from(WAITER_SCRIPT),
            OsString::from("dibs-handover"),
            OsString::from(plan.predecessor.to_string()),
            plan.successor.as_os_str().to_os_string(),
            plan.ready_file.as_os_str().to_os_string(),
            plan.fallback.map_or_else(OsString::new, |p| p.as_os_str().to_os_string()),
            plan.fallback_ready_file.as_os_str().to_os_string(),
            secs(plan.ready_timeout),
            secs(plan.exit_deadline),
            secs(plan.grace),
            OsString::from(tools.open),
            OsString::from(tools.osascript),
            OsString::from(&alerts.never_quit),
            OsString::from(&alerts.nothing_to_return_to),
            OsString::from(&alerts.neither_started),
            OsString::from(&alerts.stuck_head),
            OsString::from(&alerts.stuck_tail),
            secs(plan.opening_timeout),
        ],
    )
}

/// Start a waiter: stdin piped for the baseline, its stderr — its own lines and `open`'s
/// complaints — appended to the log, in a process group of its own so that nothing aimed at
/// ours (a terminal's ^C under `run.sh dev`) takes the successor's launcher down with us.
pub fn spawn_waiter(
    plan: &WaiterPlan<'_>,
    tools: &WaiterTools<'_>,
    log_file: Option<&Path>,
) -> std::io::Result<std::process::Child> {
    use std::process::{Command, Stdio};
    let (program, args) = waiter_command(plan, tools);
    let stderr = log_file
        .and_then(|path| std::fs::OpenOptions::new().append(true).open(path).ok())
        .map_or_else(Stdio::null, Stdio::from);
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(stderr);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    command.spawn()
}

/// Answer a handover-ready request delivered to an already-running single instance.
///
/// `open -n` can lose its startup race to an ordinary launch. The plugin forwards the waiter's
/// argv to that healthy process, so it must report its own pid just as startup would; otherwise
/// the waiter classifies it as unreported and sends SIGTERM.
fn report_forwarded_ready(argv: &[String]) -> bool {
    let Some(path) = ready_file_from_args(argv.iter().cloned()) else {
        return false;
    };
    let mut readiness = FORWARDED_READINESS.lock().unwrap_or_else(PoisonError::into_inner);
    match readiness.phase {
        CaptureReadiness::Starting => {
            if !readiness.pending.contains(&path) {
                readiness.pending.push(path);
            }
            tracing::info!("a handover ready request arrived before capture started; it will be answered once capture is ready");
        }
        CaptureReadiness::Ready => match report_ready(&path, std::process::id()) {
            Ok(()) => tracing::info!("a handover ready request reached the already-running successor; reported capturing"),
            Err(error) => tracing::warn!("the already-running successor could not report handover readiness: {error}"),
        },
        CaptureReadiness::Departing => {
            tracing::info!("a handover ready request reached a process that is departing; it was not answered");
        }
    }
    true
}

/// Mark capture ready and answer every waiter request that the single-instance callback consumed
/// during setup. The transition and reports hold one lock, so quit cannot begin between a stale
/// readiness sample and a ready-file write.
fn finish_forwarded_readiness() {
    let mut readiness = FORWARDED_READINESS.lock().unwrap_or_else(PoisonError::into_inner);
    if readiness.phase != CaptureReadiness::Starting {
        return;
    }
    readiness.phase = CaptureReadiness::Ready;
    let pending = std::mem::take(&mut readiness.pending);
    for path in pending {
        match report_ready(&path, std::process::id()) {
            Ok(()) => tracing::info!("answered a handover ready request retained during setup"),
            Err(error) => tracing::warn!(
                "could not answer a handover ready request retained during setup: {error}"
            ),
        }
    }
}

/// A process that is handing over or quitting must not answer setup-era requests later.
fn clear_forwarded_readiness() {
    let mut readiness = FORWARDED_READINESS.lock().unwrap_or_else(PoisonError::into_inner);
    readiness.phase = CaptureReadiness::Departing;
    readiness.pending.clear();
}

fn handle_forwarded_handover(argv: &[String]) -> bool {
    if is_waiters_fallback(argv) {
        tracing::info!(
            "the handover's waiter started the previous build again because this one was slow to report capturing; that launch is handed here and exits, and this build keeps running"
        );
        return true;
    }
    report_forwarded_ready(argv)
}

/// Report capturing: put the ready file in place with this process's pid in it — the waiter
/// checks that pid is alive, and is this bundle's, a moment later.
///
/// Written whole under another name, then **linked** into place. Creating the file and then
/// writing the pid let the waiter see it empty in between, which skipped the crash check; a
/// link appears complete or not at all. A link rather than a rename, because a rename replaces
/// a file already at the path and a link refuses to.
pub fn report_ready(path: &Path, pid: u32) -> std::io::Result<()> {
    let mut staging = path.as_os_str().to_os_string();
    staging.push(format!(".{pid}.tmp"));
    let staging = PathBuf::from(staging);
    std::fs::write(&staging, pid.to_string())?;
    let linked = std::fs::hard_link(&staging, path);
    let _ = std::fs::remove_file(&staging);
    match linked {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

/// Before the history is opened, when this launch is a handover's successor and opening it will
/// migrate it: say so beside the ready file ([`OPENING_SUFFIX`]), so the waiter gives the copy taken
/// before the migration [`OPENING_TIMEOUT`] rather than [`READY_TIMEOUT`]. Nothing on any other
/// launch, and never fatal: without it the waiter is as patient as it always was.
pub fn report_opening_if_migrating(db: &Path) {
    if ready_file_from_args(std::env::args()).is_none() || !crate::store::migrations::will_migrate(db) {
        return;
    }
    report_opening();
}

/// Before a step on the way to capturing that can take a while — the history copied aside before
/// a migration — say so beside the ready file, so the waiter gives this launch [`OPENING_TIMEOUT`].
/// Nothing when no waiter is waiting.
pub fn report_opening() {
    let Some(ready) = ready_file_from_args(std::env::args()) else {
        return;
    };
    let mut opening = ready.into_os_string();
    opening.push(OPENING_SUFFIX);
    match report_ready(Path::new(&opening), std::process::id()) {
        Ok(()) => tracing::info!("told the previous copy that the history is being copied aside before an upgrade"),
        Err(e) => tracing::warn!("could not tell the previous copy the history is being upgraded: {e}"),
    }
}

/// How long the predecessor waits for an in-flight capture to finish before handing over.
///
/// A capture is a SQLite insert and perhaps a thumbnail; it is milliseconds. Two seconds is
/// generous enough that only a wedged capture misses it — and one that does is handed over as
/// [`CAPTURE_WHAT_IS_THERE`], so the successor records what the predecessor may not have.
pub const CAPTURE_STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// How long `app.exit` gets before the process ends itself.
///
/// The waiter starts the successor only when this pid is gone, so a shutdown that hung — a
/// busy main thread, a webview that will not close — would otherwise leave the user with a
/// process that has already stopped capturing and never leaves.
pub const EXIT_WATCHDOG: Duration = Duration::from_secs(5);

/// Stop the poller, wait for it, and return the baseline to hand over.
///
/// The last state it processed when it stopped in time; [`CAPTURE_WHAT_IS_THERE`] when a capture
/// was still running at `timeout`, because that capture may never land and an ordinary baseline
/// would make the successor skip the pasteboard too.
pub fn wait_for_stop(poller: &crate::capture::poller::PollerHandle, timeout: Duration) -> u64 {
    poller.stop();
    let deadline = std::time::Instant::now() + timeout;
    while !poller.has_finished() {
        if std::time::Instant::now() >= deadline {
            tracing::warn!(
                "capture did not stop within {timeout:?}; the successor will capture what is on the pasteboard"
            );
            return CAPTURE_WHAT_IS_THERE;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    poller.last_change_count()
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

// ── A running copy that does not answer (module docs) ────────────────────────────────────

/// `--dibs-answer=<file>`: "create this file from your main thread". A launch's question to the
/// running copy, never a launch — [`plugin`]'s callback answers it and does nothing else.
pub const ANSWER_FLAG: &str = "--dibs-answer=";

/// How a launch waits on the running copy ([`ask_running_copy`]). A parameter so the tests wait
/// milliseconds rather than the real seconds.
#[derive(Debug, Clone, Copy)]
pub struct AskTiming {
    /// How long a copy may be silent — or keep quitting — before the launch says it is stuck.
    pub stuck_after: Duration,
    /// How often the launch looks again whether a silent or quitting copy is still there.
    pub recheck: Duration,
}

/// Fifteen seconds before calling a copy stuck: an answer is a socket accept and one turn of the
/// main run loop — milliseconds — but Dibs's own sync commands run on the main thread, and
/// erasing a large history there (or quitting with "Clear history when Dibs quits" on, which
/// settles capture for up to two seconds first) can keep it busy for several.
pub const ASK_TIMING: AskTiming = AskTiming {
    stuck_after: Duration::from_secs(15),
    recheck: Duration::from_millis(250),
};

/// How often the launch looks for the answer.
const ANSWER_POLL: Duration = Duration::from_millis(20);

/// The single-instance plugin's socket for `identifier`.
///
/// Mirrors tauri-plugin-single-instance 2.4.5 (`src/platform_impl/macos.rs`, `socket_path`, with
/// its `semver` feature off, as here): `.` and `-` become `_`, under `/tmp`. Pinned by a test; if
/// the plugin ever moves it, [`ask_running_copy`] finds nothing to connect to and every launch goes
/// ahead as it did before this existed — unprotected, not broken.
pub fn socket_path(identifier: &str) -> PathBuf {
    PathBuf::from(format!("/tmp/{}_si.sock", identifier.replace(['.', '-'], "_")))
}

/// The marker a running copy that answers keeps: its pid, in this user's temp dir.
pub fn answering_marker(dir: &Path, identifier: &str) -> PathBuf {
    dir.join(format!("dibs-{identifier}.answers"))
}

/// The file one launch asks the running copy to create: per process and per attempt.
pub fn answer_file_for(dir: &Path, pid: u32, attempt: u128) -> PathBuf {
    dir.join(format!("dibs-answer-{pid}-{attempt}.answer"))
}

/// The file a launch asked this copy to create — only ever one [`answer_file_for`] names.
///
/// The path arrives over a socket any process of this user can write to, and creating a file is a
/// side effect, so it is held to [`ready_file_from_args`]'s rule: absolute, named by us, and
/// created with `create_new` ([`write_answer`]), so it never truncates anything.
pub fn answer_file_from_args<I: IntoIterator<Item = String>>(args: I) -> Option<PathBuf> {
    let path = PathBuf::from(flag_value(args, ANSWER_FLAG)?);
    let named_by_us = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("dibs-answer-") && name.ends_with(".answer"));
    (path.is_absolute() && named_by_us).then_some(path)
}

/// Answer: create the file. Nothing is written into it — that it exists is the answer.
pub fn write_answer(path: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map(|_| ())
}

/// What a running copy's marker says: its pid, and whether it is on its way out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marker {
    pub pid: u32,
    /// Written by [`begin_quitting`]: a launch waits for this copy to be gone rather than ask it.
    pub quitting: bool,
}

/// Put the marker in place, whole: written under another name, then renamed over any stale one.
/// `<pid>` for a copy that answers, `quitting <pid>` for one on its way out.
pub fn write_marker(path: &Path, marker: Marker) -> std::io::Result<()> {
    let mut staging = path.as_os_str().to_os_string();
    staging.push(format!(".{}.tmp", marker.pid));
    let staging = PathBuf::from(staging);
    let text = if marker.quitting {
        format!("quitting {}", marker.pid)
    } else {
        marker.pid.to_string()
    };
    std::fs::write(&staging, text)?;
    std::fs::rename(&staging, path)
}

/// The marker at `path`, if there is one and it reads as one.
pub fn read_marker(path: &Path) -> Option<Marker> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim();
    let (quitting, pid) = match text.strip_prefix("quitting ") {
        Some(pid) => (true, pid),
        None => (false, text),
    };
    Some(Marker {
        pid: pid.trim().parse().ok()?,
        quitting,
    })
}

/// What asking the running copy found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunningCopy {
    /// Nothing to wait for — no copy has said it answers (none running, an older build, one still
    /// starting), its marker is not about the process listening, or the copy is gone or went while
    /// the launch waited. The launch goes ahead as before, and the plugin decides.
    Unasked,
    Answered,
    /// It said it answers, it is there, and it has not answered (or finished quitting) within
    /// `stuck_after`.
    Silent { pid: u32 },
}

/// The bytes the plugin's own notify sends — `cwd`, a double NUL, then argv joined by NUL — so
/// the running copy's listener reads a question exactly as it reads a launch.
pub fn plugin_message(cwd: &str, argv: &[String]) -> String {
    format!("{cwd}\0\0{}", argv.join("\0"))
}

/// Ask the running copy, through its single-instance socket, to answer (module docs).
///
/// `marker` is the running copy's [`answering_marker`]; `answer` the file to ask for;
/// `is_running` whether a pid is a live, not-yet-reaped process (injected, so a test can name
/// one). Blocks for as long as the copy is silent and there, up to `timing.stuck_after`.
#[cfg(unix)]
pub fn ask_running_copy(
    socket: &Path,
    marker: &Path,
    answer: &Path,
    timing: AskTiming,
    is_running: impl Fn(u32) -> bool,
) -> RunningCopy {
    use std::os::unix::net::UnixStream;
    use std::time::Instant;

    let gone = |pid: u32| !is_running(pid) || !socket.exists();
    let Some(mut found) = read_marker(marker) else {
        return RunningCopy::Unasked;
    };
    if gone(found.pid) {
        return RunningCopy::Unasked;
    }
    let started = Instant::now();

    // On its way out: not asked — waited out. Once it is gone the plugin finds no one, and this
    // launch is the copy that runs. A quit that was refused turns the marker back, and then it
    // is asked like any other.
    while found.quitting {
        if started.elapsed() >= timing.stuck_after {
            return RunningCopy::Silent { pid: found.pid };
        }
        std::thread::sleep(timing.recheck);
        match read_marker(marker) {
            Some(now) if !gone(now.pid) => found = now,
            _ => return RunningCopy::Unasked,
        }
    }

    let Ok(mut stream) = UnixStream::connect(socket) else {
        // Nothing listening: the copy the marker names is gone, and the plugin will find so too.
        return RunningCopy::Unasked;
    };
    // The marker is only believed about the process that is listening. Closed unasked, the
    // listener reads an empty launch, which shows its hub — what the real launch, forwarded
    // next, does anyway.
    let peer = peer_pid(&stream);
    if peer != Some(found.pid) {
        tracing::info!(
            "the answering marker names process {}, but the socket's peer is {peer:?}; not asking",
            found.pid
        );
        return RunningCopy::Unasked;
    }
    let argv = [
        std::env::current_exe()
            .map(|exe| exe.display().to_string())
            .unwrap_or_else(|_| "dibs".to_owned()),
        format!("{ANSWER_FLAG}{}", answer.display()),
    ];
    let _ = stream.set_write_timeout(Some(timing.stuck_after));
    if stream.write_all(plugin_message("/", &argv).as_bytes()).is_err() {
        return RunningCopy::Unasked;
    }
    // Closing is what ends the message: the listener reads to end of stream.
    drop(stream);

    let mut rechecked = Instant::now();
    loop {
        if answer.exists() {
            let _ = std::fs::remove_file(answer);
            return RunningCopy::Answered;
        }
        if started.elapsed() >= timing.stuck_after {
            return RunningCopy::Silent { pid: found.pid };
        }
        if rechecked.elapsed() >= timing.recheck {
            if gone(found.pid) {
                return RunningCopy::Unasked;
            }
            rechecked = Instant::now();
        }
        std::thread::sleep(ANSWER_POLL);
    }
}

/// The pid of the process at the other end of a Unix socket — for a connection the listener has
/// not accepted yet, the one that is listening. `LOCAL_PEERPID` on macOS, `SO_PEERCRED` on Linux.
#[cfg(unix)]
pub fn peer_pid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let fd = stream.as_raw_fd();
    #[cfg(target_os = "macos")]
    {
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        // SAFETY: `pid` and `len` are valid for the call to fill, and sized for the option.
        let got = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&mut pid as *mut libc::pid_t).cast(),
                &mut len,
            )
        };
        (got == 0).then(|| u32::try_from(pid).ok()).flatten()
    }
    #[cfg(target_os = "linux")]
    {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `cred` and `len` are valid for the call to fill, and sized for the option.
        let got = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            )
        };
        (got == 0).then(|| u32::try_from(cred.pid).ok()).flatten()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = fd;
        None
    }
}

/// What the alert says when the running copy did not answer. Names the pid, because "Dibs is
/// not responding" with no way to find which process is advice nobody can follow — Dibs has no
/// Dock icon, and is not in the Force Quit window.
///
/// It does not tell the user to force anything: the launch has been passed on, and a copy that is
/// only busy will answer it — a force-quit in the middle of erasing the history is the one thing
/// that could make that worse.
pub fn stuck_copy_alert(pid: u32, waited: Duration, log: Option<&Path>) -> String {
    let log = log.map_or_else(String::new, |log| format!(" The log is at {}.", log.display()));
    format!(
        "Dibs is already running (process {pid}) but has not answered for {} seconds. This \
         launch has been passed to it, and it will open if it recovers. If nothing appears, \
         quit process {pid} in Activity Monitor, then open Dibs again.{log}",
        waited.as_secs()
    )
}

/// The identifier this build is configured with, which the plugin names its socket after.
///
/// Read from the same `tauri.conf.json` the build's config comes from, at compile time, because
/// the question has to be asked before the Tauri app — and its `config()` — exists. A test holds
/// the release overlay to not overriding it.
pub fn config_identifier() -> Option<String> {
    let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).ok()?;
    config.get("identifier")?.as_str().map(str::to_owned)
}

/// Whether `pid` is a running process — alive and not a zombie.
///
/// Not `kill(pid, 0)`, for the waiter's reason above: it succeeds on a zombie, which holds no
/// socket and no history, so a launch built on it waits out a copy that has already died.
#[cfg(target_os = "macos")]
pub fn process_is_running(pid: u32) -> bool {
    process_owner(pid).is_some()
}

/// The user (`pbi_uid`) of `pid` if it is a running process — alive and not a zombie, as
/// [`process_is_running`] means it — or `None`. The one `PROC_PIDTBSDINFO` read: the bridge from
/// 0.5.0 keeps only this user's processes by it (`bridge_0_5_0::running_processes`).
#[cfg(target_os = "macos")]
pub(crate) fn process_owner(pid: u32) -> Option<u32> {
    let pid = libc::c_int::try_from(pid).ok().filter(|&pid| pid > 0)?;
    // SAFETY: an all-zero `proc_bsdinfo` is a valid value for the call to overwrite.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is `size` bytes, as `PROC_PIDTBSDINFO` asks.
    let got = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    (got == size && info.pbi_status != libc::SZOMB).then_some(info.pbi_uid)
}

/// [`process_is_running`] where `/proc` says it: the state after the command name's `)`.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn process_is_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            stat.rsplit_once(')')
                .map(|(_, rest)| !rest.trim_start().starts_with('Z'))
        })
        .unwrap_or(false)
}

// ── The effectful shell ──────────────────────────────────────────────────────────────────
//
// Everything below reads a fact, hands it to a function above, and does what it says.

use crate::capture::poller::PollerHandle;
use crate::contracts::SurfaceId;
use crate::ipc::commands::AppState;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use tauri::{AppHandle, Manager};

/// Which build is running, when it is not the one the user last asked for — carried to a
/// banner in the hub (`InstanceNoticeBanner.tsx`), the `HotkeyConflict` pattern (AGENTS.md
/// §1.1: a failure the user can act on reaches the screen, not the log).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct InstanceNotice {
    pub kind: InstanceNoticeKind,
    /// The other build's bundle path: the one that failed to start, or the older copy opened.
    pub other: String,
    /// This build's log file, or empty when it has none — then the banner offers no reveal.
    pub log_path: String,
    /// Set when the build that came back is the previous version, running from the copy an
    /// update moved aside (`updates::is_previous_version_copy`), to that version: the failed
    /// successor is the update, which is now what Applications holds, and the fix is to reinstall
    /// *this* version — so the banner names it.
    pub previous_version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum InstanceNoticeKind {
    /// This build handed over to `other`, which never reported capturing, so the waiter started
    /// this one again.
    HandoverFailed,
    /// `other`, an older copy, was opened; this newer build kept running.
    OlderCopyKept,
}

struct Pending {
    notice: InstanceNotice,
    /// What *Switch anyway* hands over to. Rust-only: the webview never names a path to launch.
    switch_to: Option<PathBuf>,
}

/// Set by the first handover and never cleared once one is under way.
///
/// Two launches close together — a double-click, or a launch and a reopen — would otherwise
/// each spawn a waiter, and two waiters watching one pid start two successors at the same
/// instant: both find no singleton yet, both claim it, and the user has the two copies this
/// module exists to prevent.
static HANDING_OVER: AtomicBool = AtomicBool::new(false);

/// Capture readiness and forwarded ready-file requests share one lock. A separate atomic let the
/// plugin retain a stale `ready` sample while quit changed the queue, so a departing process could
/// still claim it was the successor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CaptureReadiness {
    Starting,
    Ready,
    Departing,
}

struct ForwardedReadiness {
    phase: CaptureReadiness,
    pending: Vec<PathBuf>,
}

static FORWARDED_READINESS: Mutex<ForwardedReadiness> = Mutex::new(ForwardedReadiness {
    phase: CaptureReadiness::Starting,
    pending: Vec::new(),
});

/// The build this process runs, for [`fallback_bundle`]. Set by [`plugin`].
static RUNNING: OnceLock<RunningBuild> = OnceLock::new();

static NOTICE: Mutex<Option<Pending>> = Mutex::new(None);

/// Whether this process has begun handing over to a successor. Anything that would restart,
/// quit or relaunch Dibs checks this first — and should be calling [`hand_over`] instead.
pub fn is_handing_over() -> bool {
    HANDING_OVER.load(Ordering::SeqCst)
}

/// The notice the hub should show, if any.
pub fn notice() -> Option<InstanceNotice> {
    NOTICE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|pending| pending.notice.clone())
}

/// Take the notice down.
pub fn dismiss_notice() {
    NOTICE.lock().unwrap_or_else(PoisonError::into_inner).take();
}

fn set_notice(kind: InstanceNoticeKind, other: String, switch_to: Option<PathBuf>, previous_version: Option<String>) {
    let log_path = crate::diagnostics::live_log()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    *NOTICE.lock().unwrap_or_else(PoisonError::into_inner) = Some(Pending {
        notice: InstanceNotice {
            kind,
            other,
            log_path,
            previous_version,
        },
        switch_to,
    });
}

/// *Switch anyway*: hand over to the older copy the notice names.
pub fn switch_anyway(app: &AppHandle) -> Result<(), String> {
    let target = NOTICE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|pending| pending.switch_to.clone())
        .ok_or_else(|| "there is no other build to switch to".to_string())?;
    hand_over(
        app,
        HandOverRequest {
            successor: &target,
            purpose: Purpose::Switch,
            fallback: None,
            reason: "switching to the older copy, as asked",
        },
    )
    .map_err(|e| e.to_string())?;
    dismiss_notice();
    Ok(())
}

/// The single-instance plugin, wired to [`decide`]. Register it **first** — the plugin's own
/// README: plugins initialise in registration order, and a second instance must exit before
/// any other plugin has done work on its behalf.
pub fn plugin(running: RunningBuild) -> tauri::plugin::TauriPlugin<tauri::Wry> {
    let _ = RUNNING.set(running.clone());
    say_so_if_the_running_copy_is_stuck();
    tauri_plugin_single_instance::init(move |app, argv, cwd| {
        if let Some(answer) = answer_file_from_args(argv.iter().cloned()) {
            // A launch asking whether this copy is alive — not a launch. Answered and nothing more.
            answer_from_the_main_thread(app, answer);
            return;
        }
        if handle_forwarded_handover(&argv) {
            return;
        }
        let requested = requested_exe(&argv, &cwd)
            .map(|path| canonical(&path))
            .unwrap_or_else(|| running.exe.clone());
        act(app, &running, &requested, "a second launch");
    })
}

/// `RunEvent::Reopen`: LaunchServices re-opening the running app instead of starting another.
///
/// This is the other thing `open` does — when it still recognises the running process as the
/// app at that path, it sends a reopen rather than starting a process — so it is the same
/// question asked about our own path.
pub fn on_run_event(app: &AppHandle, event: &tauri::RunEvent, running: &RunningBuild) {
    if let tauri::RunEvent::Exit = event {
        stop_answering();
    }
    #[cfg(target_os = "macos")]
    if let tauri::RunEvent::Reopen { .. } = event {
        act(app, running, &running.exe, "a reopen");
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, event, running);
}

/// Before the plugin sees this launch: if a running copy has said it answers and stays silent, say
/// so on screen — then return, so the plugin forwards the launch to it all the same (module docs,
/// "A running copy that does not answer").
fn say_so_if_the_running_copy_is_stuck() {
    #[cfg(unix)]
    {
        let Some(identifier) = config_identifier() else {
            return;
        };
        let dir = std::env::temp_dir();
        let attempt = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let answer = answer_file_for(&dir, std::process::id(), attempt);
        let asked = ask_running_copy(
            &socket_path(&identifier),
            &answering_marker(&dir, &identifier),
            &answer,
            ASK_TIMING,
            process_is_running,
        );
        if let RunningCopy::Silent { pid } = asked {
            let message =
                stuck_copy_alert(pid, ASK_TIMING.stuck_after, crate::diagnostics::live_log());
            tracing::error!("{message}");
            show_alert("Dibs is not responding", &message);
        }
    }
}

/// A critical alert from a process that has no window yet — `osascript`, as the waiter's are, with
/// the text passed as arguments rather than spliced into the script. Started and not waited for:
/// this launch goes on to the plugin, which forwards it and exits, and the alert stays up.
fn show_alert(title: &str, message: &str) {
    let shown = std::process::Command::new(SYSTEM_TOOLS.osascript)
        .args([
            "-e",
            "on run argv",
            "-e",
            "display alert (item 1 of argv) message (item 2 of argv) as critical",
            "-e",
            "end run",
            title,
            message,
        ])
        .spawn();
    if let Err(e) = shown {
        tracing::warn!("could not show the alert ({e}); it said: {message}");
    }
}

/// Answer a launch's question from the main thread — the thread it is really asking about.
fn answer_from_the_main_thread(app: &AppHandle, answer: PathBuf) {
    let queued = app.run_on_main_thread(move || {
        if let Err(e) = write_answer(&answer) {
            tracing::warn!("could not answer a launch at {}: {e}", answer.display());
        }
    });
    if let Err(e) = queued {
        tracing::warn!("could not answer a launch: {e}");
    }
}

/// From here on, this copy answers launches that ask — once capture runs (`started`), and again
/// after a quit that was refused (`ipc::commands::quit_by_user`).
pub fn start_answering() {
    set_marker(false);
}

/// A user-requested quit was refused after capture resumed. Reopen forwarded readiness as well as
/// the launch marker; otherwise later handovers wait forever on a healthy process.
pub fn resume_answering_after_refused_quit() {
    {
        let mut readiness = FORWARDED_READINESS.lock().unwrap_or_else(PoisonError::into_inner);
        if readiness.phase == CaptureReadiness::Departing {
            readiness.phase = CaptureReadiness::Ready;
        }
    }
    set_marker(false);
}

/// This copy is quitting: a launch from now on waits for it to be gone, then starts, rather than
/// hand its launch to a process on its way out. Called first thing by the user's quit doors
/// (`ipc::commands::quit_by_user`), before any erase-on-quit work.
pub fn begin_quitting() {
    clear_forwarded_readiness();
    set_marker(true);
}

fn set_marker(quitting: bool) {
    let Some(identifier) = config_identifier() else {
        return;
    };
    let marker = answering_marker(&std::env::temp_dir(), &identifier);
    let ours = Marker {
        pid: std::process::id(),
        quitting,
    };
    if let Err(e) = write_marker(&marker, ours) {
        tracing::warn!(
            "could not write {} ({e}); a launch cannot tell whether this copy is responding",
            marker.display()
        );
    }
}

/// On the way out: take the marker away, if it is still this copy's.
fn stop_answering() {
    let Some(identifier) = config_identifier() else {
        return;
    };
    let marker = answering_marker(&std::env::temp_dir(), &identifier);
    if read_marker(&marker).is_some_and(|marker| marker.pid == std::process::id()) {
        let _ = std::fs::remove_file(&marker);
    }
}

fn act(app: &AppHandle, running: &RunningBuild, requested: &Path, trigger: &str) {
    match decide(running, requested, Fingerprint::of(requested)) {
        Verdict::Current => {
            tracing::info!("{trigger} asked for the running build — showing the hub");
            show_hub(app);
        }
        Verdict::HandOver { bundle, why } => {
            let reason = format!("{trigger}: {}", why.says());
            let request = HandOverRequest {
                successor: &bundle,
                purpose: Purpose::Relaunch,
                fallback: None,
                reason: &reason,
            };
            match hand_over(app, request) {
                Ok(()) => {}
                Err(HandOverError::AlreadyUnderWay) => {
                    tracing::info!("{trigger} arrived during a handover; the successor will answer it");
                }
                Err(e) => {
                    tracing::error!("{reason}, but this build keeps running: {e}");
                    show_hub(app);
                }
            }
        }
        Verdict::KeepNewer { bundle } => {
            tracing::info!(
                "{trigger}: an older copy of Dibs ({}) was opened; this newer build keeps running",
                bundle.display()
            );
            // Before the hub is shown: showing it is what makes the banner fetch the notice.
            set_notice(InstanceNoticeKind::OlderCopyKept, bundle.display().to_string(), Some(bundle), None);
            show_hub(app);
        }
        Verdict::CannotHandOver { requested, why } => {
            tracing::warn!(
                "{trigger}: {} ({}), but it is not an app bundle, so this build keeps running. \
                 Quit Dibs from the menu bar and start it again to run that one",
                why.says(),
                requested.display()
            );
            show_hub(app);
        }
    }
}

/// Bring the hub forward, the way the hotkey does.
pub fn show_hub(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        // A launch that arrives while this process is still in `setup`. It is already coming up.
        tracing::info!("the hub is not built yet; nothing to show");
        return;
    };
    let panels = state.panels.clone();
    let settings = state.settings.clone();
    let handle = app.clone();
    let shown = app.run_on_main_thread(move || {
        if panels.show(SurfaceId::Clipboard, crate::surfaces::position_from_settings(&settings)) {
            crate::ipc::events::emit_surface_shown(&handle, SurfaceId::Clipboard.label(), None);
        }
    });
    if let Err(e) = shown {
        tracing::warn!("could not show the hub: {e}");
    }
}

/// Why [`hand_over`] did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandOverError {
    /// Another handover is already under way; its successor will answer.
    AlreadyUnderWay,
    /// The successor or the fallback is not a bundle `open` may be given ([`check_bundle`]), or
    /// is not there. Nothing was stopped.
    NotABundle(String),
    /// The waiter could not be started. Nothing was stopped: this build keeps running.
    CouldNotStart(String),
}

impl std::fmt::Display for HandOverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HandOverError::AlreadyUnderWay => f.write_str("a handover is already under way"),
            HandOverError::NotABundle(why) => f.write_str(why),
            HandOverError::CouldNotStart(why) => write!(f, "could not start the successor's launcher: {why}"),
        }
    }
}

/// Quit this copy and start a successor in its place. **The only way Dibs restarts itself.**
///
/// A newer build, *Switch anyway* and an updater all come through here, because it is the one
/// path that holds the once-only flag ([`is_handing_over`]), stops capture and passes the
/// baseline, starts the successor through LaunchServices with `-n` only once this process is
/// gone, and — if the successor never reports capturing, or reports and dies, or hangs — brings
/// a working build back or says so on screen. A hand-rolled `open` has none of that, and
/// `AppHandle::restart` has the race in the module docs.
///
/// An updater that replaces this bundle in place must move the old one aside first and pass it
/// as [`HandOverRequest::fallback`], with [`Purpose::Update`]: otherwise there is nothing to come
/// back to, and the alert can only tell the user to reinstall.
///
/// Returns once the waiter is running; the rest (stopping capture, exiting) happens on a thread
/// of its own. `Err` means nothing was stopped and this build keeps running.
pub fn hand_over(app: &AppHandle, request: HandOverRequest<'_>) -> Result<(), HandOverError> {
    // Canonical, because the waiter finds a successor that hangs by the path it runs from.
    let successor = canonical(request.successor);
    let explicit_fallback = request.fallback.map(canonical);
    for bundle in std::iter::once(&successor).chain(explicit_fallback.as_ref()) {
        check_bundle(bundle).map_err(HandOverError::NotABundle)?;
        if !bundle.is_dir() {
            return Err(HandOverError::NotABundle(format!("{} is not there", bundle.display())));
        }
    }
    if HANDING_OVER.swap(true, Ordering::SeqCst) {
        return Err(HandOverError::AlreadyUnderWay);
    }
    tracing::info!("{} — handing over to {}", request.reason, successor.display());

    // The waiter is spawned on the handover thread and its result sent back, so a spawn
    // failure is the caller's to hear about, and nothing has been stopped when it happens.
    let (spawned_tx, spawned_rx) = std::sync::mpsc::sync_channel(1);
    let app = app.clone();
    let purpose = request.purpose;
    let thread = std::thread::Builder::new()
        .name("dibs-handover".into())
        .spawn(move || {
            let own = RUNNING
                .get()
                .and_then(|running| fallback_bundle(running, Fingerprint::of(&running.exe), &successor));
            let fallback = chosen_fallback(explicit_fallback.as_deref(), own, &successor);
            let attempt = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos());
            let pid = std::process::id();
            let ready_file = ready_file_for(&std::env::temp_dir(), pid, attempt);
            let fallback_ready_file = ready_file_for(&std::env::temp_dir(), pid, attempt + 1);
            let log_file = crate::diagnostics::live_log();
            let alerts = alerts(purpose, pid, &successor, fallback.as_deref(), log_file);
            let plan = WaiterPlan {
                predecessor: pid,
                successor: &successor,
                ready_file: &ready_file,
                fallback: fallback.as_deref(),
                fallback_ready_file: &fallback_ready_file,
                ready_timeout: READY_TIMEOUT,
                opening_timeout: OPENING_TIMEOUT,
                exit_deadline: PREDECESSOR_EXIT_DEADLINE,
                grace: GRACE,
                alerts: &alerts,
            };
            match spawn_waiter(&plan, &SYSTEM_TOOLS, log_file) {
                Ok(waiter) => {
                    let _ = spawned_tx.send(Ok(()));
                    finish_handover(&app, waiter, &successor, fallback.as_deref());
                }
                Err(e) => {
                    let _ = spawned_tx.send(Err(e.to_string()));
                }
            }
        });

    let started = match thread {
        Ok(_) => spawned_rx
            .recv()
            .unwrap_or_else(|_| Err("the handover thread ended early".to_string())),
        Err(e) => Err(e.to_string()),
    };
    started.map_err(|why| {
        HANDING_OVER.store(false, Ordering::SeqCst);
        HandOverError::CouldNotStart(why)
    })
}

/// Stop capturing, tell the waiter where capture stopped, and leave.
fn finish_handover(
    app: &AppHandle,
    mut waiter: std::process::Child,
    successor: &Path,
    fallback: Option<&Path>,
) {
    // Letting a capture in progress finish rather than cutting it off. A forwarded waiter request
    // from here must not call this process ready while its capture is being handed away.
    clear_forwarded_readiness();
    let baseline = stop_capture(app);
    // And the background eviction (`clips::run_drain`), which deletes rows on a thread of its
    // own: it finishes the pass it is in and starts no other, so this process begins no pass of
    // deletes on a history it is handing to its successor.
    if let Some(state) = app.try_state::<AppState>() {
        state.store.stop_drain();
    }
    if let Some(mut stdin) = waiter.stdin.take() {
        let line = baseline.map(|count| count.to_string()).unwrap_or_default();
        if let Err(e) = writeln!(stdin, "{line}") {
            // The successor then starts cold: correct, minus a copy made in the gap.
            tracing::warn!("could not pass the capture baseline to the successor: {e}");
        }
    }
    tracing::info!(
        "handing over to {} (capture stopped at change {}; if it never reports capturing, {})",
        successor.display(),
        baseline.map_or_else(|| "unknown".to_string(), |b| b.to_string()),
        fallback.map_or_else(
            || "an alert says so".to_string(),
            |f| format!("{} is started again", f.display())
        )
    );

    std::thread::spawn(|| {
        std::thread::sleep(EXIT_WATCHDOG);
        tracing::warn!("shutdown did not finish in {EXIT_WATCHDOG:?}; exiting so the successor can start");
        std::process::exit(0);
    });
    app.exit(0);
}

/// `None` when there is no poller yet (a handover during `setup`): it never captured anything.
fn stop_capture(app: &AppHandle) -> Option<u64> {
    let poller = app.try_state::<PollerHandle>()?;
    Some(wait_for_stop(&poller, CAPTURE_STOP_TIMEOUT))
}

/// Once capture is running: tell a waiting predecessor so, and say whatever this launch has to.
///
/// Called at the end of `setup`, after the poller has started — the ready file is the claim
/// "this build is capturing", and a successor that fails before here is one the waiter must
/// treat as never having started.
pub fn started(app: &AppHandle) {
    start_answering();
    let args: Vec<String> = std::env::args().collect();
    let exe = std::env::current_exe().ok();
    match handover_failed_from_args(args.iter().cloned()) {
        None => {}
        // A successor named as its own fallback, tried once more ([`chosen_fallback`]), and
        // capturing now. The banner, which says the other copy did not start, would name this
        // build as another, and there is nothing left to act on.
        Some(failed) if is_second_try(Path::new(&failed), exe.as_deref()) => {
            tracing::warn!("started once more, because {failed} did not report capturing the first time");
        }
        Some(failed) => {
            tracing::warn!("started again because {failed} never reported capturing");
            // An update that did not start brought back the copy it moved aside; that is worth a
            // different sentence (and a different fix) from a rebuild that did not start.
            let previous_version = std::env::current_exe()
                .ok()
                .zip(crate::data_dir::current(app).ok())
                .is_some_and(|(exe, config)| {
                    let roots = crate::updates::previous_version_roots(&config);
                    let roots: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
                    crate::updates::is_previous_version_copy(&exe, &roots)
                })
                .then(|| app.package_info().version.to_string());
            // Before the hub is shown below, which is what makes the banner fetch it.
            set_notice(InstanceNoticeKind::HandoverFailed, failed, None, previous_version);
        }
    }
    if let Some(ready) = ready_file_from_args(args.iter().cloned()) {
        match report_ready(&ready, std::process::id()) {
            Ok(()) => tracing::info!("told the previous copy that capture is running"),
            Err(e) => tracing::warn!(
                "could not tell the previous copy that capture is running ({e}); it may start again"
            ),
        }
    }
    if let Some(handoff) = handoff_from_args(args.iter().cloned()) {
        tracing::info!("took over from the previous copy: {handoff:?}");
        if show_hub_in_started(&args) {
            show_hub(app);
        }
    }
    // Last: only now may a request forwarded through the already-bound plugin socket claim that
    // this process is capturing. This also answers any such request consumed during setup.
    finish_forwarded_readiness();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn print(ino: u64) -> Fingerprint {
        print_at(ino, 1_760_000_000)
    }

    fn print_at(ino: u64, mtime: i64) -> Fingerprint {
        Fingerprint {
            dev: 1,
            ino,
            len: 27_000_000,
            mtime,
            mtime_nsec: 0,
        }
    }

    const BUNDLE_EXE: &str = "/Applications/Dibs.app/Contents/MacOS/Dibs";

    fn running_from(exe: &str, ino: u64) -> RunningBuild {
        RunningBuild {
            exe: PathBuf::from(exe),
            fingerprint: Some(print(ino)),
        }
    }

    /// The ordinary case must stay ordinary: launching the app that is already running brings
    /// it forward. A relaunch here would be a restart on every Spotlight launch.
    #[test]
    fn launching_the_build_that_is_running_shows_it_rather_than_restarting() {
        let running = running_from(BUNDLE_EXE, 7);
        assert_eq!(
            decide(&running, Path::new(BUNDLE_EXE), Some(print(7))),
            Verdict::Current
        );
    }

    /// The incident. A rebuild replaced the bundle under a running process and `open` was run
    /// on it; before this module, the stale process kept the chord for nine hours.
    #[test]
    fn a_bundle_replaced_underneath_the_running_build_is_relaunched_into() {
        let running = running_from(BUNDLE_EXE, 7);
        assert_eq!(
            decide(&running, Path::new(BUNDLE_EXE), Some(print(8))),
            Verdict::HandOver {
                bundle: PathBuf::from("/Applications/Dibs.app"),
                why: Why::ReplacedOnDisk,
            }
        );
    }

    /// What replaced this build at its own path is what is installed now — even an older build,
    /// put there deliberately. The running build no longer exists on disk to be kept, so keeping
    /// it would only postpone the older one to the next launch.
    #[test]
    fn a_replacement_at_the_same_path_is_relaunched_into_even_when_it_is_older() {
        let running = running_from(BUNDLE_EXE, 7);
        assert_eq!(
            decide(&running, Path::new(BUNDLE_EXE), Some(print_at(8, 1_700_000_000))),
            Verdict::HandOver {
                bundle: PathBuf::from("/Applications/Dibs.app"),
                why: Why::ReplacedOnDisk,
            }
        );
    }

    /// The same incident from another checkout: a build in worktree B handing off to a build
    /// from worktree A would otherwise mean B never runs at all. "At least as new": an equal
    /// mtime cannot say which is newer, and the launch is the instruction.
    #[test]
    fn a_copy_at_least_as_new_launched_while_this_one_runs_takes_over() {
        let running = running_from(BUNDLE_EXE, 7);
        let other = "/Users/me/src/dibs/src-tauri/target/release/bundle/macos/Dibs.app/Contents/MacOS/Dibs";
        let handed_over = Verdict::HandOver {
            bundle: PathBuf::from(
                "/Users/me/src/dibs/src-tauri/target/release/bundle/macos/Dibs.app",
            ),
            why: Why::AnotherCopy,
        };
        assert_eq!(
            decide(&running, Path::new(other), Some(print_at(9, 1_760_000_500))),
            handed_over
        );
        assert_eq!(decide(&running, Path::new(other), Some(print(9))), handed_over);
    }

    /// The verifier's case: about nine worktree bundles indexed by Spotlight, six registered
    /// copies and a DMG on the Desktop. Picking an older "Dibs" from Spotlight is easy and is
    /// not a request to run old code against a newer database — so the newer build stays, and
    /// says so (the banner offers *Switch anyway*).
    #[test]
    fn an_older_copy_launched_while_a_newer_build_runs_keeps_the_newer_one() {
        let running = running_from(BUNDLE_EXE, 7);
        let older = "/Volumes/Dibs/Dibs.app/Contents/MacOS/Dibs";
        assert_eq!(
            decide(&running, Path::new(older), Some(print_at(9, 1_750_000_000))),
            Verdict::KeepNewer {
                bundle: PathBuf::from("/Volumes/Dibs/Dibs.app")
            }
        );
        // Within the same second, the nanoseconds decide: two builds inside one second are
        // ordinary in a loop that rebuilds and relaunches.
        let mut running = running;
        if let Some(ours) = running.fingerprint.as_mut() {
            ours.mtime_nsec = 500;
        }
        let mut same_second_earlier = print(9);
        same_second_earlier.mtime_nsec = 499;
        assert!(matches!(
            decide(&running, Path::new(older), Some(same_second_earlier)),
            Verdict::KeepNewer { .. }
        ));
    }

    /// Moving a running app between folders keeps its inode. Same file, same build: a path
    /// comparison alone would restart it for nothing.
    #[test]
    fn a_bundle_moved_while_running_is_still_the_same_build() {
        let running = running_from("/Users/me/Downloads/Dibs.app/Contents/MacOS/Dibs", 7);
        assert_eq!(
            decide(&running, Path::new(BUNDLE_EXE), Some(print(7))),
            Verdict::Current
        );
    }

    /// `tauri dev`'s child is a bare binary, and `tauri dev` exits when it does — so a
    /// relaunch into it would open a webview on a dead dev server after capture had stopped.
    #[test]
    fn a_bare_executable_is_never_relaunched_into() {
        let running = running_from(BUNDLE_EXE, 7);
        let bare = "/Users/me/src/dibs/src-tauri/target/debug/dibs";
        assert_eq!(
            decide(&running, Path::new(bare), Some(print(9))),
            Verdict::CannotHandOver {
                requested: PathBuf::from(bare),
                why: Why::AnotherCopy,
            }
        );
    }

    /// Nothing at the path any more means nothing better to run than what is running.
    #[test]
    fn a_launch_whose_executable_has_vanished_keeps_the_running_build() {
        let running = running_from(BUNDLE_EXE, 7);
        assert_eq!(decide(&running, Path::new(BUNDLE_EXE), None), Verdict::Current);
    }

    /// A process that could not stat itself at startup cannot tell "replaced" from "unknown",
    /// and must not restart on a guess.
    #[test]
    fn a_build_that_never_knew_its_own_fingerprint_does_not_restart_on_a_guess() {
        let running = RunningBuild {
            exe: PathBuf::from(BUNDLE_EXE),
            fingerprint: None,
        };
        assert_eq!(
            decide(&running, Path::new(BUNDLE_EXE), Some(print(8))),
            Verdict::Current
        );
    }

    #[test]
    fn only_the_executable_of_an_app_bundle_names_a_bundle() {
        assert_eq!(
            bundle_of(Path::new(BUNDLE_EXE)),
            Some(PathBuf::from("/Applications/Dibs.app"))
        );
        // Case-insensitive the way the filesystem is.
        assert_eq!(
            bundle_of(Path::new("/x/Dibs.APP/Contents/MacOS/Dibs")),
            Some(PathBuf::from("/x/Dibs.APP"))
        );
        for not_a_bundle in [
            "/Users/me/src/dibs/src-tauri/target/debug/dibs",
            "/x/Dibs.app/Contents/Resources/dibs",
            "/x/Dibs/Contents/MacOS/Dibs",
            "/dibs",
            "",
        ] {
            assert_eq!(bundle_of(Path::new(not_a_bundle)), None, "{not_a_bundle}");
        }
    }

    #[test]
    fn the_launched_executable_is_resolved_against_the_launchers_directory() {
        let argv = |a: &str| vec![a.to_string(), "--flag".to_string()];
        assert_eq!(
            requested_exe(&argv(BUNDLE_EXE), "/"),
            Some(PathBuf::from(BUNDLE_EXE))
        );
        assert_eq!(
            requested_exe(&argv("./target/debug/dibs"), "/Users/me/src"),
            Some(PathBuf::from("/Users/me/src/./target/debug/dibs"))
        );
        // Found on PATH, or nothing to go on: not resolvable from here.
        assert_eq!(requested_exe(&argv("dibs"), "/Users/me"), None);
        assert_eq!(requested_exe(&[], "/Users/me"), None);
        assert_eq!(requested_exe(&argv(""), "/Users/me"), None);
        // A relative path with no usable cwd cannot be anchored.
        assert_eq!(requested_exe(&argv("./dibs"), ""), None);
    }

    /// The fallback is the difference between "the new build failed, here is the old one" and
    /// nothing running at all — but only a build still on disk exactly as it started can be brought
    /// back, and bringing back the very bundle that just failed would only fail again.
    #[test]
    fn a_failed_handover_comes_back_to_this_build_only_when_it_is_still_on_disk_unchanged() {
        let running = running_from(BUNDLE_EXE, 7);
        let own = PathBuf::from("/Applications/Dibs.app");
        let elsewhere = Path::new("/Users/me/Other/Dibs.app");

        assert_eq!(fallback_bundle(&running, Some(print(7)), elsewhere), Some(own.clone()));
        // Replaced on disk: what is at this path now is the successor, or something else.
        assert_eq!(fallback_bundle(&running, Some(print(8)), &own), None);
        assert_eq!(fallback_bundle(&running, Some(print(8)), elsewhere), None);
        // Gone, or never known.
        assert_eq!(fallback_bundle(&running, None, elsewhere), None);
        let unknown = RunningBuild {
            exe: PathBuf::from(BUNDLE_EXE),
            fingerprint: None,
        };
        assert_eq!(fallback_bundle(&unknown, None, elsewhere), None);
        // A bare executable has no bundle to open.
        let bare = running_from("/Users/me/src/dibs/src-tauri/target/debug/dibs", 7);
        assert_eq!(fallback_bundle(&bare, Some(print(7)), elsewhere), None);
        // The successor is this very bundle.
        assert_eq!(fallback_bundle(&running, Some(print(7)), &own), None);
    }

    #[test]
    fn a_handoff_is_read_from_argv_and_a_missing_baseline_is_not_invented() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            handoff_from_args(args(&["dibs", "--dibs-handoff=41"])),
            Some(Handoff { baseline: Some(41) })
        );
        // The predecessor died before it could say: a handoff, with no baseline.
        assert_eq!(
            handoff_from_args(args(&["dibs", "--dibs-handoff="])),
            Some(Handoff { baseline: None })
        );
        assert_eq!(
            handoff_from_args(args(&["dibs", "--dibs-handoff=nonsense"])),
            Some(Handoff { baseline: None })
        );
        assert_eq!(handoff_from_args(args(&["dibs"])), None);
        // argv[0] is never a flag.
        assert_eq!(handoff_from_args(args(&["--dibs-handoff=3"])), None);
    }

    /// The hub is drawn for every launch a predecessor handed over to — one that could not say where
    /// capture stopped too — and for no other. An update's successor is one of them: it used to be
    /// held back while a one-time bundle rename was still ahead of it, and that rename is gone.
    #[test]
    fn a_launch_that_was_handed_over_to_shows_the_hub_and_no_other_does() {
        let args = |tail: &[&str]| {
            std::iter::once("dibs")
                .chain(tail.iter().copied())
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        assert!(show_hub_in_started(&args(&["--dibs-handoff=41"])));
        assert!(show_hub_in_started(&args(&["--dibs-handoff="])), "a predecessor that could not say");
        assert!(!show_hub_in_started(&args(&[])), "an ordinary launch");
        assert!(!show_hub_in_started(&["--dibs-handoff=41".to_string()]), "argv[0] is a path, never a flag");
    }

    #[test]
    fn the_build_a_failed_handover_was_for_is_read_from_argv() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            handover_failed_from_args(args(&[
                "dibs",
                "--dibs-handoff=3",
                "--dibs-handover-failed=/x/New Dibs.app",
            ])),
            Some("/x/New Dibs.app".to_string())
        );
        assert_eq!(handover_failed_from_args(args(&["dibs", "--dibs-handover-failed="])), None);
        assert_eq!(handover_failed_from_args(args(&["--dibs-handover-failed=/x/A.app"])), None);
    }

    /// The path arrives in argv, which anyone can write, and creating a file is a side effect:
    /// only an absolute path named the way this module names ready files is ever created.
    #[test]
    fn only_a_handover_ready_file_is_ever_created_from_argv() {
        let args = |v: &str| vec!["dibs".to_string(), format!("{READY_FLAG}{v}")];
        let good = ready_file_for(Path::new("/var/folders/xy/T"), 4242, 17);
        assert_eq!(ready_file_from_args(args(good.to_str().unwrap())), Some(good.clone()));
        for refused in [
            "relative/dibs-handover-1-2.ready",
            "/Users/me/.zshrc",
            "/tmp/dibs-handover-1-2.txt",
            "/tmp/not-dibs-handover-1.ready",
            "",
        ] {
            assert_eq!(ready_file_from_args(args(refused)), None, "{refused}");
        }
        // argv[0] is never a flag.
        assert_eq!(
            ready_file_from_args(vec![format!("{READY_FLAG}{}", good.display())]),
            None
        );
    }

    static FORWARDED_READINESS_TESTS: Mutex<()> = Mutex::new(());

    fn reset_forwarded_readiness_for_test() {
        let mut readiness = FORWARDED_READINESS.lock().unwrap_or_else(PoisonError::into_inner);
        readiness.phase = CaptureReadiness::Starting;
        readiness.pending.clear();
    }

    #[test]
    fn a_ready_request_forwarded_to_the_running_successor_reports_that_process() {
        let _serial = FORWARDED_READINESS_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        reset_forwarded_readiness_for_test();
        finish_forwarded_readiness();
        // A normal launch can win the single-instance lock before the waiter's `open -n`. The
        // waiter's argv is then forwarded here; ignoring it makes the waiter kill the healthy copy.
        let dir = tempfile::tempdir().unwrap();
        let ready = ready_file_for(dir.path(), 7, 9);
        let argv = vec![
            "/Applications/Dibs.app/Contents/MacOS/dibs".to_owned(),
            format!("{READY_FLAG}{}", ready.display()),
        ];

        assert!(report_forwarded_ready(&argv));
        assert_eq!(std::fs::read_to_string(ready).unwrap(), std::process::id().to_string());
    }

    #[test]
    fn forwarded_readiness_waits_until_capture_has_started() {
        let _serial = FORWARDED_READINESS_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        reset_forwarded_readiness_for_test();
        let dir = tempfile::tempdir().unwrap();
        let ready = ready_file_for(dir.path(), 7, 10);
        let argv = vec![
            "/Applications/Dibs.app/Contents/MacOS/dibs".to_owned(),
            format!("{READY_FLAG}{}", ready.display()),
        ];
        assert!(handle_forwarded_handover(&argv));
        assert!(!ready.exists(), "a process still in setup claimed it was capturing");

        finish_forwarded_readiness();
        assert_eq!(
            std::fs::read_to_string(ready).unwrap(),
            std::process::id().to_string(),
            "the readiness request consumed during setup was forgotten when capture started"
        );
        clear_forwarded_readiness();
    }

    #[test]
    fn a_stale_ready_sample_cannot_report_after_handover_begins() {
        // The plugin callback used to sample the atomic before the handover thread cleared it.
        // The callback must inspect the same locked phase as clear, immediately before writing.
        let _serial = FORWARDED_READINESS_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        reset_forwarded_readiness_for_test();
        finish_forwarded_readiness();
        clear_forwarded_readiness();

        let dir = tempfile::tempdir().unwrap();
        let ready = ready_file_for(dir.path(), 7, 12);
        let argv = vec![
            "/Applications/Dibs.app/Contents/MacOS/dibs".to_owned(),
            format!("{READY_FLAG}{}", ready.display()),
        ];
        assert!(report_forwarded_ready(&argv));
        assert!(!ready.exists(), "a departing process answered from a stale ready sample");
    }

    #[test]
    fn capture_finishing_after_handover_begins_cannot_make_the_process_ready_again() {
        // Quit can clear readiness while setup's final callback is still in flight. That late
        // callback must not reopen readiness or answer a request consumed during departure.
        let _serial = FORWARDED_READINESS_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        reset_forwarded_readiness_for_test();
        clear_forwarded_readiness();
        finish_forwarded_readiness();

        let dir = tempfile::tempdir().unwrap();
        let ready = ready_file_for(dir.path(), 7, 13);
        let argv = vec![
            "/Applications/Dibs.app/Contents/MacOS/dibs".to_owned(),
            format!("{READY_FLAG}{}", ready.display()),
        ];
        assert!(report_forwarded_ready(&argv));
        assert!(!ready.exists(), "late setup reopened readiness during departure");
    }

    #[test]
    fn a_refused_quit_restores_forwarded_readiness() {
        // `begin_quitting` closes readiness before the clear-on-quit attempt. If that attempt is
        // refused, later handovers must see this still-capturing process as ready again.
        let _serial = FORWARDED_READINESS_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        reset_forwarded_readiness_for_test();
        finish_forwarded_readiness();
        clear_forwarded_readiness();
        resume_answering_after_refused_quit();

        let dir = tempfile::tempdir().unwrap();
        let ready = ready_file_for(dir.path(), 7, 14);
        let argv = vec![
            "/Applications/Dibs.app/Contents/MacOS/dibs".to_owned(),
            format!("{READY_FLAG}{}", ready.display()),
        ];
        assert!(report_forwarded_ready(&argv));
        assert!(ready.exists(), "a refused quit left the healthy process permanently unready");
    }

    #[test]
    fn the_waiters_fallback_never_receives_the_successors_ready_report() {
        let _serial = FORWARDED_READINESS_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let fallback_ready = ready_file_for(dir.path(), 7, 11);
        let fallback_argv = vec![
            "/Applications/Dibs.app/Contents/MacOS/dibs".to_owned(),
            format!("{READY_FLAG}{}", fallback_ready.display()),
            "--dibs-handover-failed=/Applications/Dibs.app".to_owned(),
        ];

        assert!(handle_forwarded_handover(&fallback_argv));
        assert!(!fallback_ready.exists(), "the running successor answered the fallback's ready file");
    }

    #[test]
    fn reporting_capturing_names_this_process_and_never_truncates_a_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let ready = ready_file_for(dir.path(), 1, 1);
        report_ready(&ready, 4242).expect("create");
        // The pid is the report: the waiter checks it is still alive a moment later.
        assert_eq!(std::fs::read_to_string(&ready).expect("read"), "4242");

        std::fs::write(&ready, b"kept").expect("write");
        report_ready(&ready, 4242).expect("already there is fine");
        assert_eq!(std::fs::read(&ready).expect("read"), b"kept");
        // Written elsewhere and linked into place, and the staging file does not linger.
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("list")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names, vec![ready.file_name().expect("name").to_os_string()]);
    }

    /// The path may come from an updater or from another process's argv, and it is about to be
    /// handed to `open`: only an absolute `.app` gets that far, so it can never be read as one of
    /// `open`'s options, or open a document or folder in Finder instead.
    #[test]
    fn only_an_absolute_app_bundle_is_ever_handed_to_open() {
        for good in ["/Applications/Dibs.app", "/x/Dibs.APP", "/tmp/a'; b .app"] {
            assert_eq!(check_bundle(Path::new(good)), Ok(()), "{good}");
        }
        for bad in [
            "Dibs.app",
            "-n.app",
            "--args.app",
            "./Dibs.app",
            "/Applications/Dibs",
            "/Users/me/notes.txt",
            "",
        ] {
            assert!(check_bundle(Path::new(bad)).is_err(), "{bad}");
        }
    }

    /// An in-place update destroys this build's own bundle, so the updater moves it aside and
    /// names the copy; a caller that names nothing gets this build's bundle, never when it is the
    /// successor (an in-place rebuild); and a caller that names the successor has it started once
    /// more (review M2).
    #[test]
    fn a_fallback_the_caller_names_is_used_and_this_builds_own_is_never_the_successor() {
        let successor = Path::new("/Applications/Dibs.app");
        let moved_aside = Path::new("/Users/me/Library/Caches/Dibs/Dibs-previous.app");
        let own = Some(PathBuf::from("/Users/me/Other/Dibs.app"));
        assert_eq!(
            chosen_fallback(Some(moved_aside), own.clone(), successor),
            Some(moved_aside.to_path_buf())
        );
        assert_eq!(chosen_fallback(None, own.clone(), successor), own);
        assert_eq!(chosen_fallback(None, None, successor), None);
        assert_eq!(chosen_fallback(None, Some(successor.to_path_buf()), successor), None, "an in-place rebuild");
        assert_eq!(chosen_fallback(Some(successor), None, successor), Some(successor.to_path_buf()), "named as its own");
        assert_eq!(chosen_fallback(Some(successor), own.clone(), successor), Some(successor.to_path_buf()));
    }

    /// A second try of the successor is one build, so the alerts name it once — never as "the build it
    /// was replacing" — and the banner is not put up for it: saying the other copy did not start
    /// would name this build as another.
    #[test]
    fn a_build_tried_once_more_is_named_once() {
        let renamed = Path::new("/Applications/Dibs.app");
        let a = alerts(Purpose::Relaunch, 7, renamed, Some(renamed), None);
        assert_eq!(
            a.neither_started,
            "/Applications/Dibs.app did not start, nor when it was started once more. Opening it again would fail \
             the same way: install a copy of Dibs that works, then open that."
        );
        assert!(
            a.stuck_tail.ends_with(
                ". Quit it in Activity Monitor. Then open /Applications/Dibs.app again. If it stops responding again, \
                 install a copy of Dibs that works, then open that."
            ),
            "{}",
            a.stuck_tail
        );
        let other = alerts(Purpose::Relaunch, 7, renamed, Some(Path::new("/Users/me/Old/Dibs.app")), None);
        assert!(other.neither_started.contains("nor the build it was replacing, /Users/me/Old/Dibs.app"), "{}", other.neither_started);
        assert!(other.stuck_tail.contains("to go back to the build before it"), "{}", other.stuck_tail);

    }

    /// The second try knows itself by its own bundle, canonical as the waiter's path is, whatever
    /// path its executable was started by — a link here.
    #[cfg(unix)]
    #[test]
    fn a_second_try_knows_itself_by_its_canonical_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("Real");
        let bundle = real.join("Dibs.app");
        std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        std::fs::write(bundle.join("Contents/MacOS/Dibs"), b"").unwrap();
        std::os::unix::fs::symlink(&real, dir.path().join("Link")).unwrap();
        let canonical = std::fs::canonicalize(&bundle).unwrap();
        let by_link = dir.path().join("Link/Dibs.app/Contents/MacOS/Dibs");
        assert!(is_second_try(&canonical, Some(&by_link)), "the same bundle, started through a link");
        assert!(is_second_try(&canonical, Some(&canonical.join("Contents/MacOS/Dibs"))));
        let translocated = dir
            .path()
            .join("AppTranslocation/0F1E/d/Dibs.app/Contents/MacOS/Dibs");
        assert!(
            is_second_try(&canonical, Some(&translocated)),
            "the waiter's second open was translocated and must not put up a false failure banner"
        );
        assert!(!is_second_try(&dir.path().join("Real/Other.app"), Some(&by_link)), "another build did not start");
        assert!(!is_second_try(&canonical, Some(Path::new("/usr/local/bin/dibs"))), "no bundle of its own");
        assert!(!is_second_try(&canonical, None));
    }

    /// The waiter's fallback can reach a successor that was only slow, carrying
    /// `--dibs-handover-failed`. Taken for a user's launch, it read as "you opened an older
    /// copy of Dibs" — a false banner — or as a newer build to hand over to.
    #[test]
    fn a_launch_the_waiter_made_is_never_taken_for_the_users() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_waiters_fallback(&argv(&[
            "/Users/me/Old/Dibs.app/Contents/MacOS/Dibs",
            "--dibs-handoff=41",
            "--dibs-ready=/var/folders/x/T/dibs-handover-1-2.ready",
            "--dibs-handover-failed=/Users/me/New/Dibs.app",
        ])));
        assert!(!is_waiters_fallback(&argv(&["/Applications/Dibs.app/Contents/MacOS/Dibs"])));
        assert!(!is_waiters_fallback(&argv(&[
            "/Applications/Dibs.app/Contents/MacOS/Dibs",
            "--dibs-handoff=41",
        ])));
    }

    /// "Open Dibs again" opens the build on disk, and after an in-place rebuild or update the
    /// build on disk is the one that just failed. The alert says what will work instead.
    #[test]
    fn the_alerts_never_advise_opening_the_build_that_just_failed() {
        let update = Path::new("/Applications/Dibs.app");
        let log = Path::new("/Users/me/Library/Logs/Dibs/dibs.log");
        let a = alerts(Purpose::Update, 7, update, None, Some(log));
        assert!(a.nothing_to_return_to.contains("The update to Dibs at /Applications/Dibs.app did not start"), "{}", a.nothing_to_return_to);
        // Not "install Dibs again": the latest release *is* the update that did not start.
        // The version to reinstall is the one that was running, named, with install.sh's setting.
        assert!(
            a.nothing_to_return_to.contains(&format!("DIBS_VERSION={}", env!("CARGO_PKG_VERSION"))),
            "{}",
            a.nothing_to_return_to
        );
        assert!(!a.nothing_to_return_to.contains("install Dibs again"), "{}", a.nothing_to_return_to);
        assert!(!a.nothing_to_return_to.contains("Open Dibs again"), "{}", a.nothing_to_return_to);
        assert!(a.nothing_to_return_to.ends_with(" The log is at /Users/me/Library/Logs/Dibs/dibs.log."));

        let relaunch = alerts(Purpose::Relaunch, 7, update, None, Some(log));
        assert!(relaunch.nothing_to_return_to.contains("Opening it again would fail the same way"), "{}", relaunch.nothing_to_return_to);
        assert!(!relaunch.nothing_to_return_to.contains("Open Dibs again"));

        let previous = Path::new("/Users/me/Library/Caches/Dibs/Dibs-previous.app");
        let a = alerts(Purpose::Update, 7, update, Some(previous), None);
        assert!(a.neither_started.contains("nor the version before it, at /Users/me/Library/Caches/Dibs/Dibs-previous.app"), "{}", a.neither_started);
        assert!(a.stuck_tail.contains("Then open /Users/me/Library/Caches/Dibs/Dibs-previous.app"), "{}", a.stuck_tail);
        assert!(a.never_quit.contains("process 7"), "{}", a.never_quit);
    }

    /// A real file, rewritten the way a rebuild rewrites it, reads as a different fingerprint;
    /// the untouched file reads the same twice.
    #[test]
    #[cfg(unix)]
    fn rewriting_a_file_changes_its_fingerprint_and_reading_it_does_not() {
        let dir = tempfile::tempdir().expect("temp dir");
        let exe = dir.path().join("dibs");
        std::fs::write(&exe, b"build one").expect("write");
        let before = Fingerprint::of(&exe).expect("stat");
        assert_eq!(Fingerprint::of(&exe), Some(before));

        // Replace, as a bundler does: a new file renamed over the old one.
        let staged = dir.path().join("dibs.new");
        std::fs::write(&staged, b"build two!").expect("write");
        std::fs::rename(&staged, &exe).expect("rename");
        assert_ne!(Fingerprint::of(&exe), Some(before));
        assert_eq!(Fingerprint::of(&dir.path().join("absent")), None);
    }

    // ── The poller's stop ────────────────────────────────────────────────────────────────

    use crate::capture::poller::start;
    use crate::capture::PollerConfig;
    use crate::platform::fake::FakeClipboard;
    use crate::platform::Clipboard as _;
    use std::sync::Arc;

    fn fast() -> PollerConfig {
        PollerConfig::with_intervals(Duration::from_millis(2), Duration::from_millis(40), 3)
    }

    /// Multi-threaded, because the point is a capture that blocks: on one thread it would block
    /// the test too, and the stop could never be watched from outside it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_poller_that_stops_in_time_hands_over_exactly_where_it_stopped() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let clipboard = Arc::new(FakeClipboard::new());
        let poller = start(clipboard.clone(), None, fast(), |_, _| {});
        clipboard.set_text("captured before the handover");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while poller.captures() == 0 {
            assert!(std::time::Instant::now() < deadline, "never captured");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let expected = clipboard.change_count();
        assert_ne!(expected, CAPTURE_WHAT_IS_THERE);

        let baseline = tokio::task::spawn_blocking(move || wait_for_stop(&poller, Duration::from_secs(2)))
            .await
            .expect("join");
        assert_eq!(baseline, expected);
    }

    /// The verifier's case: a capture still running at the deadline. Its blobs may be on disk
    /// with no row, and the process is about to exit — an ordinary baseline would make the
    /// successor skip the pasteboard too, and the copy would be in neither. So the baseline
    /// says "capture what is there", and dedupe absorbs a double.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_capture_still_running_at_the_deadline_hands_over_capture_what_is_there() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let clipboard = Arc::new(FakeClipboard::new());
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        // Not a capture: the turn the poll hands over is ended at once, so the block below holds
        // back no paste of any other test's.
        let poller = start(clipboard.clone(), None, fast(), move |_, reading| {
            drop(reading);
            let _ = entered_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });
        clipboard.set_text("a copy whose capture is slow");

        let baseline = tokio::task::spawn_blocking(move || {
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("the capture began");
            wait_for_stop(&poller, Duration::from_millis(50))
        })
        .await
        .expect("join");
        let _ = release_tx.send(());
        assert_eq!(baseline, CAPTURE_WHAT_IS_THERE);
    }

    // ── The waiter, run for real with fake `open` and `osascript` ────────────────────────

    /// Fake tools in a temp dir, and bundles in it too. `open` records its arguments, then acts
    /// out the bundle's name, running a real process from `<bundle>/Contents/MacOS/Dibs` (a
    /// link to `sleep`) the way a launched copy runs from there:
    ///
    /// | name ends | the successor |
    /// |---|---|
    /// | `Starts.app` | comes up and reports, with its pid |
    /// | `Late.app` | comes up only after 4 s — after the waiter has looked for it — and reports |
    /// | `Translocated.app` | runs from an App Translocation copy of itself, and reports |
    /// | `Imposter.app` | reports the pid of a process that is not running from it |
    /// | `Empty.app` | leaves an empty report |
    /// | `Hangs.app` | comes up and never reports; quits when asked |
    /// | `Stuck.app` | comes up, never reports, ignores SIGTERM |
    /// | `Crashes.app` | reports, then dies |
    /// | `Upgrades.app` | says it is copying its history aside, and reports only after 4 s |
    /// | `DiesUpgrading.app` | says it is copying its history aside, and dies a second later |
    /// | `Silent.app` | never comes up at all |
    /// | `Unopenable.app` | `open` fails |
    /// | `SecondTry.app`, or any bundle in a `SecondTry` or `Second Try` folder | does not come up the first time it is opened; comes up and reports the second |
    ///
    /// `osascript` records its arguments: the alert. Every process the fakes start is killed when
    /// the `Fakes` goes.
    #[cfg(unix)]
    struct Fakes {
        dir: tempfile::TempDir,
        calls: PathBuf,
        pids: PathBuf,
        log: PathBuf,
        open: String,
        osascript: String,
    }

    #[cfg(unix)]
    impl Fakes {
        fn bundle(&self, name: &str) -> String {
            self.dir.path().join(name).display().to_string()
        }
    }

    #[cfg(unix)]
    impl Drop for Fakes {
        fn drop(&mut self) {
            for pid in std::fs::read_to_string(&self.pids).unwrap_or_default().split_whitespace() {
                let _ = std::process::Command::new("/bin/kill").args(["-9", pid]).output();
            }
        }
    }

    #[cfg(unix)]
    fn fakes() -> Fakes {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let calls = dir.path().join("calls");
        let pids = dir.path().join("pids");
        let log = dir.path().join("dibs.log");
        std::fs::write(&log, "").expect("log");
        let record = format!(
            "for a in \"$@\"; do printf '[%s] ' \"$a\" >> '{c}'; done; printf '\\n' >> '{c}'\n",
            c = calls.display()
        );
        let open = dir.path().join("open");
        std::fs::write(
            &open,
            format!(
                "#!/bin/sh\nprintf 'open ' >> '{c}'\n{record}\
                 for a in \"$@\"; do case \"$a\" in --dibs-ready=*) ready=${{a#--dibs-ready=}} ;; esac; done\n\
                 b=$2\n\
                 case \"$b\" in *Unopenable.app) exit 1 ;; *Silent.app) exit 0 ;; \
                 *SecondTry.app | */SecondTry/*.app | */Second\\ Try/*.app) [ -e \"$b.tried\" ] || {{ : > \"$b.tried\"; exit 0; }} ;; esac\n\
                 mkdir -p \"$b/Contents/MacOS\" && ln -sf /bin/sleep \"$b/Contents/MacOS/Dibs\"\n\
                 m=\"$b/Contents/MacOS/Dibs\"\n\
                 report() {{ echo \"$1\" > \"$ready.fake\" && mv \"$ready.fake\" \"$ready\"; }}\n\
                 case \"$b\" in\n\
                 *Starts.app | *SecondTry.app | */SecondTry/*.app | */Second\\ Try/*.app) \"$m\" 20 & echo $! >> '{p}'; report $! ;;\n\
                 *Late.app) ( /bin/sleep 4; \"$m\" 20 & echo $! >> '{p}'; report $! ) & ;;\n\
                 *Translocated.app) t=\"${{b%/*}}/AppTranslocation/0F1E/d/${{b##*/}}/Contents/MacOS\"; mkdir -p \"$t\" && ln -sf /bin/sleep \"$t/Dibs\"; \"$t/Dibs\" 20 & echo $! >> '{p}'; report $! ;;\n\
                 *Imposter.app) /bin/sleep 20 & echo $! >> '{p}'; report $! ;;\n\
                 *Empty.app) \"$m\" 20 & echo $! >> '{p}'; : > \"$ready.fake\" && mv \"$ready.fake\" \"$ready\" ;;\n\
                 *Hangs.app) \"$m\" 20 & echo $! >> '{p}' ;;\n\
                 *Stuck.app) ( trap '' TERM; exec \"$m\" 20 ) & echo $! >> '{p}' ;;\n\
                 *Crashes.app) \"$m\" 0.3 & report $! ;;\n\
                 *Upgrades.app) \"$m\" 20 & u=$!; echo $u >> '{p}'; echo $u > \"$ready.opening\"; ( /bin/sleep 4; report $u ) & ;;\n\
                 *DiesUpgrading.app) \"$m\" 1 & u=$!; echo $u > \"$ready.opening\" ;;\n\
                 esac\nexit 0\n",
                c = calls.display(),
                p = pids.display()
            ),
        )
        .expect("fake open");
        let osascript = dir.path().join("osascript");
        std::fs::write(
            &osascript,
            format!("#!/bin/sh\nprintf 'alert ' >> '{c}'\n{record}", c = calls.display()),
        )
        .expect("fake osascript");
        for tool in [&open, &osascript] {
            std::fs::set_permissions(tool, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        Fakes {
            open: open.display().to_string(),
            osascript: osascript.display().to_string(),
            dir,
            calls,
            pids,
            log,
        }
    }

    #[cfg(unix)]
    struct Ran {
        succeeded: bool,
        calls: Vec<String>,
        log: String,
        alerts: Alerts,
        ready: PathBuf,
        fallback_ready: PathBuf,
    }

    /// Run one waiter to the end, feeding it the baseline 41, with a 1 s grace and the given
    /// ready timeout; a waiter that outlives 30 s is a hang, and fails the test rather than
    /// wedging the suite.
    #[cfg(unix)]
    fn run_waiter(
        f: &Fakes,
        predecessor: u32,
        successor: &str,
        fallback: Option<&str>,
        ready_secs: u64,
    ) -> Ran {
        run_waiter_for(f, Purpose::Relaunch, predecessor, successor, fallback, ready_secs)
    }

    /// [`run_waiter`] for a handover with another purpose — the updater's, so its tests drive
    /// the same real script and the same fakes.
    #[cfg(unix)]
    fn run_waiter_for(
        f: &Fakes,
        purpose: Purpose,
        predecessor: u32,
        successor: &str,
        fallback: Option<&str>,
        ready_secs: u64,
    ) -> Ran {
        let ready = ready_file_for(f.dir.path(), predecessor, 1);
        let fallback_ready = ready_file_for(f.dir.path(), predecessor, 2);
        let fallback = fallback.map(PathBuf::from);
        let alerts = alerts(purpose, predecessor, Path::new(successor), fallback.as_deref(), Some(&f.log));
        let plan = WaiterPlan {
            predecessor,
            successor: Path::new(successor),
            ready_file: &ready,
            fallback: fallback.as_deref(),
            fallback_ready_file: &fallback_ready,
            ready_timeout: Duration::from_secs(ready_secs),
            opening_timeout: Duration::from_secs(20),
            exit_deadline: Duration::from_secs(1),
            grace: Duration::from_secs(1),
            alerts: &alerts,
        };
        let tools = WaiterTools {
            open: &f.open,
            osascript: &f.osascript,
        };
        let began = std::time::Instant::now();
        let mut child = spawn_waiter(&plan, &tools, Some(&f.log)).expect("spawn the waiter");
        writeln!(child.stdin.take().expect("stdin"), "41").expect("baseline");
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait") {
                break status;
            }
            if began.elapsed() > Duration::from_secs(30) {
                let _ = child.kill();
                panic!("the waiter hung");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        Ran {
            succeeded: status.success(),
            calls: std::fs::read_to_string(&f.calls)
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect(),
            log: std::fs::read_to_string(&f.log).expect("log"),
            alerts,
            ready,
            fallback_ready,
        }
    }

    /// A pid above every system's pid_max: no process, so the waiter goes straight on.
    const GONE: u32 = i32::MAX as u32;

    #[test]
    #[cfg(unix)]
    fn a_successor_that_reports_capturing_and_stays_up_is_the_end_of_the_handover() {
        let f = fakes();
        let new = f.bundle("New Starts.app");
        let ran = run_waiter(&f, GONE, &new, Some(&f.bundle("Old Starts.app")), 1);
        assert!(ran.succeeded, "{}", ran.log);
        assert_eq!(ran.calls.len(), 1, "{:?}", ran.calls);
        // One argument each, spaces and all, with the baseline it was fed.
        let expected = format!(
            "open [-n] [{new}] [--args] [--dibs-handoff=41] [--dibs-ready={}] ",
            ran.ready.display()
        );
        assert_eq!(ran.calls[0], expected);
        assert!(ran.log.contains(&format!("{new} is capturing (pid ")), "{}", ran.log);
    }

    /// The new build never came up and this build's bundle is still there: it is started
    /// again, told why, given the baseline so a copy made in the gap is still captured — and
    /// given a report file of its own.
    /// An update's first launch copies the history aside before migrating it (`VACUUM INTO`),
    /// inside `setup`, before it can report capturing — and on a large history that alone outlasts
    /// the ready timeout. The waiter took it for stuck, SIGTERMed it mid-copy and brought the old
    /// build back, at every update. A successor that says it is copying is waited for.
    #[test]
    #[cfg(unix)]
    fn a_successor_copying_its_history_aside_is_waited_for_past_the_ready_timeout() {
        let f = fakes();
        let new = f.bundle("New Upgrades.app");
        let ran = run_waiter(&f, GONE, &new, Some(&f.bundle("Old Starts.app")), 1);
        assert!(ran.succeeded, "{}", ran.log);
        assert_eq!(ran.calls.len(), 1, "the old build was brought back over an upgrade in progress: {:?}", ran.calls);
        assert!(ran.log.contains("is copying its history aside before upgrading it"), "{}", ran.log);
        assert!(ran.log.contains(&format!("{new} is capturing (pid ")), "{}", ran.log);
        assert!(!PathBuf::from(format!("{}{OPENING_SUFFIX}", ran.ready.display())).exists());
    }

    /// The longer wait lasts only while the process that asked for it is alive: one that dies
    /// mid-copy is given up on at once, not after the ten minutes.
    #[test]
    #[cfg(unix)]
    fn a_successor_that_dies_while_copying_its_history_is_given_up_on_at_once() {
        let f = fakes();
        let began = std::time::Instant::now();
        let ran = run_waiter(&f, GONE, &f.bundle("New DiesUpgrading.app"), None, 1);
        assert!(!ran.succeeded, "{}", ran.log);
        assert!(ran.log.contains("exited while copying its history aside"), "{}", ran.log);
        assert!(began.elapsed() < Duration::from_secs(15), "waited out the allowance for a process that had gone");
    }

    /// The bundle's name as the release names it, `productName` in `tauri.conf.json`.
    #[cfg(unix)]
    const APP: &str = "Dibs.app";

    /// Review M2: a caller may name the successor as its own fallback — the build that is the only
    /// one left to come back to. `chosen_fallback` used to drop it, so a successor that did not come
    /// up the first time left nothing running and an alert. Now the waiter starts it once more, told
    /// why, and that second try is the end of it: the waiter starts that exact path both times and
    /// finds its report by it.
    #[test]
    #[cfg(unix)]
    fn a_successor_named_as_its_own_fallback_is_tried_once_more_when_it_does_not_come_up() {
        let f = fakes();
        std::fs::create_dir(f.dir.path().join("SecondTry")).expect("the folder it runs in");
        let successor = f.bundle(&format!("SecondTry/{APP}"));
        let fallback = chosen_fallback(Some(Path::new(&successor)), None, Path::new(&successor));
        assert_eq!(fallback.as_deref(), Some(Path::new(&successor)), "the caller's fallback was dropped");
        let fallback = fallback.map(|f| f.display().to_string());
        let ran = run_waiter(&f, GONE, &successor, fallback.as_deref(), 1);
        assert!(ran.succeeded, "{}", ran.log);
        assert_eq!(ran.calls.len(), 2, "{:?}", ran.calls);
        assert!(ran.calls[0].starts_with(&format!("open [-n] [{successor}] [--args] ")), "{:?}", ran.calls);
        let expected = format!(
            "open [-n] [{successor}] [--args] [--dibs-handoff=41] [--dibs-ready={}] [--dibs-handover-failed={successor}] ",
            ran.fallback_ready.display()
        );
        assert_eq!(ran.calls[1], expected);
        assert!(ran.log.contains(&format!("{successor} is capturing")), "{}", ran.log);
    }

    #[test]
    #[cfg(unix)]
    fn a_successor_that_never_reports_capturing_brings_the_previous_build_back() {
        let f = fakes();
        let (new, old) = (f.bundle("New Silent.app"), f.bundle("Old Starts.app"));
        let ran = run_waiter(&f, GONE, &new, Some(&old), 1);
        assert!(ran.succeeded, "{}", ran.log);
        assert_eq!(ran.calls.len(), 2, "{:?}", ran.calls);
        let expected = format!(
            "open [-n] [{old}] [--args] [--dibs-handoff=41] [--dibs-ready={}] [--dibs-handover-failed={new}] ",
            ran.fallback_ready.display()
        );
        assert_eq!(ran.calls[1], expected);
        assert_ne!(ran.ready, ran.fallback_ready);
        assert!(ran.log.contains(&format!("{old} is capturing")), "{}", ran.log);
    }

    /// `open` itself refusing is a failure now, not after the timeout. Asserted on what the
    /// waiter did rather than on how long it took, because this machine's load makes a
    /// stopwatch a test of the machine: it never waited for the unopenable bundle to report.
    #[test]
    #[cfg(unix)]
    fn an_open_that_fails_falls_back_without_waiting_out_the_timeout() {
        let f = fakes();
        let new = f.bundle("New Unopenable.app");
        let ran = run_waiter(&f, GONE, &new, Some(&f.bundle("Old Starts.app")), 1);
        assert!(ran.succeeded, "{}", ran.log);
        assert_eq!(ran.calls.len(), 2, "{:?}", ran.calls);
        assert!(ran.log.contains(&format!("open could not start {new}")), "{}", ran.log);
        assert!(!ran.log.contains(&format!("{new} did not report capturing")), "{}", ran.log);
    }

    /// Nothing to come back to and no copy left running to say so: the alert is the only thing that
    /// can (AGENTS.md §1.1), and it is the one worded for this case.
    #[test]
    #[cfg(unix)]
    fn with_nothing_to_return_to_a_failed_handover_says_so_on_screen() {
        let f = fakes();
        let ran = run_waiter(&f, GONE, &f.bundle("New Silent.app"), None, 1);
        assert!(!ran.succeeded);
        assert_eq!(ran.calls.len(), 2, "{:?}", ran.calls);
        assert!(ran.calls[1].starts_with("alert "), "{:?}", ran.calls);
        assert!(ran.calls[1].contains("[Dibs did not restart]"), "{:?}", ran.calls);
        assert!(ran.calls[1].contains(&format!("[{}]", ran.alerts.nothing_to_return_to)), "{:?}", ran.calls);
    }

    #[test]
    #[cfg(unix)]
    fn when_the_build_brought_back_does_not_start_either_the_alert_says_both() {
        let f = fakes();
        let ran = run_waiter(&f, GONE, &f.bundle("New Silent.app"), Some(&f.bundle("Old Silent.app")), 1);
        assert!(!ran.succeeded);
        assert_eq!(ran.calls.len(), 3, "{:?}", ran.calls);
        assert!(ran.calls[2].contains(&format!("[{}]", ran.alerts.neither_started)), "{:?}", ran.calls);
    }

    /// The verifier's slow successor. Its report, late, is the successor's — credited to it and
    /// accepted — never taken as the fallback's, which a shared report file did. Its process
    /// appears only after the waiter has looked for one to stop, so the fallback is started.
    #[test]
    #[cfg(unix)]
    fn a_late_report_is_the_successors_and_counts() {
        let f = fakes();
        let (new, old) = (f.bundle("New Late.app"), f.bundle("Old Silent.app"));
        let ran = run_waiter(&f, GONE, &new, Some(&old), 2);
        assert!(ran.succeeded, "{}", ran.log);
        assert!(ran.log.contains(&format!("{new} is capturing (pid ")), "{}", ran.log);
        assert!(!ran.log.contains(&format!("{old} is capturing")), "credited to the fallback: {}", ran.log);
        assert!(ran.calls.iter().all(|call| !call.starts_with("alert ")), "{:?}", ran.calls);
    }

    /// A pid can be reused, and anything can write a file: a report counts only when the pid
    /// in it is a process running from the bundle that was started.
    #[test]
    #[cfg(unix)]
    fn a_report_naming_a_process_not_running_from_the_bundle_does_not_count() {
        let f = fakes();
        let (new, old) = (f.bundle("New Imposter.app"), f.bundle("Old Starts.app"));
        let ran = run_waiter(&f, GONE, &new, Some(&old), 1);
        assert!(ran.succeeded, "{}", ran.log);
        assert!(ran.log.contains(&format!("{new} reported capturing as pid ")), "{}", ran.log);
        assert!(ran.log.contains("which is not running from it"), "{}", ran.log);
        assert!(ran.log.contains(&format!("{old} is capturing")), "{}", ran.log);
    }

    /// Reports are linked into place whole, so an empty one is not a report being written — and
    /// accepting it skipped the check that the reporter is alive and is that build.
    #[test]
    #[cfg(unix)]
    fn an_empty_report_does_not_count() {
        let f = fakes();
        let (new, old) = (f.bundle("New Empty.app"), f.bundle("Old Starts.app"));
        let ran = run_waiter(&f, GONE, &new, Some(&old), 1);
        assert!(ran.succeeded, "{}", ran.log);
        assert!(ran.log.contains(&format!("{new} left an empty report")), "{}", ran.log);
        assert!(ran.log.contains(&format!("{old} is capturing")), "{}", ran.log);
    }

    /// A new copy opened straight from its downloaded DMG is quarantined, so Gatekeeper runs
    /// it from an App Translocation copy at a random path. It is healthy, and its report counts;
    /// requiring the exact path would raise a false "did not restart" over a working build.
    #[test]
    #[cfg(unix)]
    fn a_report_from_an_app_translocation_copy_counts() {
        let f = fakes();
        let new = f.bundle("New Translocated.app");
        let ran = run_waiter(&f, GONE, &new, None, 1);
        assert!(ran.succeeded, "{}", ran.log);
        assert!(ran.log.contains(&format!("{new} is capturing (pid ")), "{}", ran.log);
        assert_eq!(ran.calls.len(), 1, "{:?}", ran.calls);
    }

    /// A successor that hangs before reporting would receive every later launch — the
    /// fallback's too — and swallow it. It is asked to quit, and only then is the fallback
    /// started.
    #[test]
    #[cfg(unix)]
    fn a_successor_that_hangs_is_asked_to_quit_before_the_fallback_starts() {
        let f = fakes();
        let (new, old) = (f.bundle("New Hangs.app"), f.bundle("Old Starts.app"));
        let ran = run_waiter(&f, GONE, &new, Some(&old), 1);
        assert!(ran.succeeded, "{}", ran.log);
        assert!(ran.log.contains(&format!("{new} is still running without having reported (pid ")), "{}", ran.log);
        assert_eq!(ran.calls.len(), 2, "{:?}", ran.calls);
        assert!(ran.calls[1].starts_with(&format!("open [-n] [{old}]")), "{:?}", ran.calls);
    }

    /// One that will not quit is named, by pid, instead of advice that cannot work — and no
    /// fallback is started for it to swallow.
    #[test]
    #[cfg(unix)]
    fn a_successor_that_will_not_quit_is_named_in_the_alert() {
        let f = fakes();
        let new = f.bundle("New Stuck.app");
        let ran = run_waiter(&f, GONE, &new, Some(&f.bundle("Old Starts.app")), 1);
        assert!(!ran.succeeded);
        assert_eq!(ran.calls.len(), 2, "{:?}", ran.calls);
        let alert = &ran.calls[1];
        assert!(alert.starts_with("alert "), "{alert}");
        let stuck = std::fs::read_to_string(&f.pids).expect("pids");
        let pid = stuck.split_whitespace().next().expect("a stuck pid");
        assert!(
            alert.contains(&format!("[{}{pid}{}]", ran.alerts.stuck_head, ran.alerts.stuck_tail)),
            "{alert}"
        );
    }

    /// A successor that reports and then dies leaves nothing running unless the report is checked
    /// once more: its pid must still be alive after the grace period.
    #[test]
    #[cfg(unix)]
    fn a_successor_that_reports_and_then_dies_counts_as_one_that_did_not_start() {
        let f = fakes();
        let (new, old) = (f.bundle("New Crashes.app"), f.bundle("Old Starts.app"));
        let ran = run_waiter(&f, GONE, &new, Some(&old), 1);
        assert!(ran.succeeded, "{}", ran.log);
        assert!(ran.log.contains(&format!("{new} reported capturing, then exited")), "{}", ran.log);
        assert!(ran.log.contains(&format!("{old} is capturing")), "{}", ran.log);
    }

    /// `kill -0` succeeds on a zombie, so a waiter built on it waited for ever on a predecessor
    /// that had already finished — a process this test makes for real by never reaping it.
    #[test]
    #[cfg(unix)]
    fn a_zombie_predecessor_counts_as_gone() {
        let mut zombie = std::process::Command::new("/usr/bin/true").spawn().expect("spawn");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let state = std::process::Command::new("/bin/ps")
                .args(["-o", "state=", "-p", &zombie.id().to_string()])
                .output()
                .expect("ps");
            if String::from_utf8_lossy(&state.stdout).trim().starts_with('Z') {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "never became a zombie");
            std::thread::sleep(Duration::from_millis(10));
        }

        let f = fakes();
        let ran = run_waiter(&f, zombie.id(), &f.bundle("New Starts.app"), None, 1);
        let _ = zombie.wait();
        assert!(ran.succeeded, "{}", ran.log);
        assert_eq!(ran.calls.len(), 1, "{:?}", ran.calls);
    }

    /// A predecessor still alive past the deadline is stuck; starting the successor beside it
    /// would be two copies of Dibs. So the waiter starts nothing and says so on screen.
    #[test]
    #[cfg(unix)]
    fn a_predecessor_that_never_leaves_is_not_raced_and_the_alert_says_why() {
        let f = fakes();
        std::fs::create_dir(f.dir.path().join("PredecessorLives")).unwrap();
        let successor = f.bundle(&format!("PredecessorLives/{APP}"));
        let ran = run_waiter(&f, std::process::id(), &successor, Some(&successor), 1);
        assert!(!ran.succeeded);
        assert_eq!(ran.calls.len(), 1, "no start while the predecessor lives: {:?}", ran.calls);
        assert!(ran.calls[0].contains(&format!("[{}]", ran.alerts.never_quit)), "{:?}", ran.calls);
    }

    /// The successor's path came from another process's argv. It must reach `open` as one
    /// argument whatever it contains — the script is a constant, and the path is never in it.
    #[test]
    fn the_successors_path_is_an_argument_to_the_waiter_never_part_of_its_script() {
        let hostile = Path::new("/tmp/a'; touch /tmp/pwned; '.app");
        let ready = Path::new("/tmp/dibs-handover-1-1.ready");
        let fallback_ready = Path::new("/tmp/dibs-handover-1-2.ready");
        let alerts = alerts(Purpose::Relaunch, 4242, hostile, None, None);
        let plan = WaiterPlan {
            predecessor: 4242,
            successor: hostile,
            ready_file: ready,
            fallback: None,
            fallback_ready_file: fallback_ready,
            ready_timeout: READY_TIMEOUT,
            opening_timeout: OPENING_TIMEOUT,
            exit_deadline: PREDECESSOR_EXIT_DEADLINE,
            grace: GRACE,
            alerts: &alerts,
        };
        let (program, args) = waiter_command(&plan, &SYSTEM_TOOLS);
        assert_eq!(program, "/bin/sh");
        assert_eq!(args[0], "-c");
        assert_eq!(args[1], WAITER_SCRIPT);
        assert!(!WAITER_SCRIPT.contains("pwned") && !WAITER_SCRIPT.contains("4242"));
        assert_eq!(args[3], "4242");
        assert_eq!(args[4], hostile.as_os_str());
        // And the script waits for the predecessor before it launches anything.
        let wait = WAITER_SCRIPT.find("while alive \"$pid\"").expect("waits for the predecessor");
        let open = WAITER_SCRIPT.find("launch \"$successor\"").expect("launches the successor");
        assert!(wait < open, "launches before the predecessor is gone");
    }

    /// A fake that passes a hostile name through `open` as one argument proves the quoting
    /// holds when the script actually runs, not just that the path is outside its text.
    #[test]
    #[cfg(unix)]
    fn a_hostile_successor_path_reaches_open_as_one_argument() {
        let f = fakes();
        // Aimed inside the test's own temp dir, so a quoting fault leaves evidence that is
        // cleaned up with it.
        let pwned = f.dir.path().join("pwned");
        let hostile = f.bundle(&format!("a'; touch {}; ' Starts.app", pwned.display()));
        let ran = run_waiter(&f, GONE, &hostile, None, 1);
        assert!(ran.succeeded, "{}", ran.log);
        assert!(ran.calls[0].contains(&format!("[{hostile}]")), "{:?}", ran.calls);
        assert!(!pwned.exists(), "the path was executed as script");
    }

    // ── An update's handover, through the same waiter (`updates::update_handover`) ──────

    /// The request the updater builds, for a new version installed at `successor` with the old
    /// one moved aside to `previous` — run through the real waiter with the fakes.
    #[cfg(unix)]
    fn run_update(f: &Fakes, successor: &str, previous: Option<&str>) -> Ran {
        let installed = crate::updates::Installed {
            version: "0.2.0".into(),
            bundle: PathBuf::from(successor),
            previous: PathBuf::from(previous.unwrap_or("/unused/Dibs.app")),
        };
        let reason = format!("installed Dibs {}", installed.version);
        let request = crate::updates::update_handover(&installed, &reason);
        assert_eq!(request.purpose, Purpose::Update);
        let fallback = previous.and(request.fallback).map(|p| p.display().to_string());
        run_waiter_for(f, request.purpose, GONE, &request.successor.display().to_string(), fallback.as_deref(), 1)
    }

    #[test]
    #[cfg(unix)]
    fn an_update_whose_new_version_reports_capturing_leaves_the_moved_aside_copy_alone() {
        let f = fakes();
        let (new, previous) = (f.bundle("Dibs Starts.app"), f.bundle("Previous Starts.app"));
        let ran = run_update(&f, &new, Some(&previous));
        assert!(ran.succeeded, "{}", ran.log);
        assert_eq!(ran.calls.len(), 1, "only the new version is opened: {:?}", ran.calls);
        assert!(ran.calls[0].starts_with(&format!("open [-n] [{new}] ")), "{:?}", ran.calls);
        // And the update comes up with its hub: it is started as any successor is, so nothing in
        // the argv the waiter gave it holds the hub back, as an update's argv did while a one-time
        // bundle rename was still ahead of it.
        let argv: Vec<String> = std::iter::once(new.clone())
            .chain(ran.calls[0].split("] [").skip(3).map(|arg| arg.trim_end_matches("] ").to_string()))
            .collect();
        assert!(show_hub_in_started(&argv), "{argv:?}");
    }

    #[test]
    #[cfg(unix)]
    fn an_update_whose_new_version_never_reports_capturing_brings_back_the_copy_moved_aside() {
        // The case the moved-aside copy exists for: the update replaced this bundle, so there is
        // no unchanged build on disk for the waiter to fall back to except that copy.
        let f = fakes();
        let (new, previous) = (f.bundle("Dibs Silent.app"), f.bundle("Previous Starts.app"));
        let ran = run_update(&f, &new, Some(&previous));
        assert!(ran.succeeded, "{}", ran.log);
        assert_eq!(ran.calls.len(), 2, "{:?}", ran.calls);
        assert!(
            ran.calls[1].starts_with(&format!("open [-n] [{previous}] [--args] [--dibs-handoff=41] ")),
            "{:?}",
            ran.calls
        );
        assert!(ran.calls[1].contains(&format!("[--dibs-handover-failed={new}]")), "{:?}", ran.calls);
        assert!(ran.log.contains(&format!("{previous} is capturing")), "{}", ran.log);
    }

    #[test]
    #[cfg(unix)]
    fn an_update_that_never_starts_with_nothing_to_come_back_to_says_to_install_again() {
        let f = fakes();
        let new = f.bundle("Dibs Silent.app");
        let ran = run_update(&f, &new, None);
        let alert = ran.calls.iter().find(|call| call.starts_with("alert ")).expect("an alert");
        assert!(alert.contains(&ran.alerts.nothing_to_return_to), "{alert}");
        assert!(ran
            .alerts
            .nothing_to_return_to
            .contains(&format!("DIBS_VERSION={}", env!("CARGO_PKG_VERSION"))));
    }

    // ── A running copy that does not answer ──────────────────────────────────────────────

    /// A stand-in for the running copy's single-instance socket, in a temp dir of its own. It is
    /// this test process that listens, so the socket's peer pid — what a marker must name to be
    /// believed — is this process's.
    #[cfg(unix)]
    struct RunningCopyDouble {
        dir: tempfile::TempDir,
        listener: std::os::unix::net::UnixListener,
    }

    /// The listening copy's pid, as the socket reports it.
    #[cfg(unix)]
    fn listening() -> u32 {
        std::process::id()
    }

    /// Waits in milliseconds rather than the real seconds.
    #[cfg(unix)]
    const QUICK: AskTiming = AskTiming {
        stuck_after: Duration::from_millis(400),
        recheck: Duration::from_millis(20),
    };

    #[cfg(unix)]
    impl RunningCopyDouble {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let listener = std::os::unix::net::UnixListener::bind(dir.path().join("si.sock")).unwrap();
            Self { dir, listener }
        }
        fn socket(&self) -> PathBuf {
            self.dir.path().join("si.sock")
        }
        fn marker(&self) -> PathBuf {
            answering_marker(self.dir.path(), "com.ataiva.dibs")
        }
        fn answer(&self) -> PathBuf {
            answer_file_for(self.dir.path(), 1, 2)
        }
        /// Says it answers, as `started` does.
        fn says_it_answers(&self, pid: u32) {
            write_marker(&self.marker(), Marker { pid, quitting: false }).unwrap();
        }
        /// Says it is quitting, as the quit doors do.
        fn says_it_is_quitting(&self, pid: u32) {
            write_marker(&self.marker(), Marker { pid, quitting: true }).unwrap();
        }
        /// Accept one connection on another thread and read it the plugin's way, answering the
        /// question after `answers_after` — a main thread that is busy that long — or never.
        fn serve_one(
            &self,
            answers_after: Option<Duration>,
        ) -> std::thread::JoinHandle<Vec<String>> {
            let listener = self.listener.try_clone().unwrap();
            std::thread::spawn(move || {
                use std::io::Read;
                let (mut stream, _) = listener.accept().unwrap();
                let mut message = String::new();
                stream.read_to_string(&mut message).unwrap();
                let (_cwd, args) = message.split_once("\0\0").unwrap_or_default();
                let args: Vec<String> = args.split('\0').map(String::from).collect();
                if let (Some(after), Some(answer)) =
                    (answers_after, answer_file_from_args(args.iter().cloned()))
                {
                    std::thread::sleep(after);
                    write_answer(&answer).unwrap();
                }
                args
            })
        }
        fn ask(&self, is_running: impl Fn(u32) -> bool) -> RunningCopy {
            ask_running_copy(&self.socket(), &self.marker(), &self.answer(), QUICK, is_running)
        }
        /// Whether anything connected that has not been accepted.
        fn was_asked(&self) -> bool {
            self.listener.set_nonblocking(true).unwrap();
            self.listener.accept().is_ok()
        }
    }

    /// A pid that is not the listener's.
    #[cfg(unix)]
    const OTHER: u32 = 4242;

    #[test]
    #[cfg(unix)]
    fn a_running_copy_that_answers_lets_the_launch_go_on_to_it() {
        let copy = RunningCopyDouble::new();
        copy.says_it_answers(listening());
        let served = copy.serve_one(Some(Duration::ZERO));

        assert_eq!(copy.ask(|_| true), RunningCopy::Answered);
        let args = served.join().unwrap();
        assert_eq!(
            answer_file_from_args(args),
            Some(copy.answer()),
            "the question did not arrive as the plugin reads a launch"
        );
        assert!(!copy.answer().exists(), "the answer is cleaned up once read");
    }

    /// Busy is not stuck: Dibs's sync commands — erasing the history — run on the main thread,
    /// and a copy that answers late answers. It used to be called stuck at five seconds and the
    /// launch thrown away.
    #[test]
    #[cfg(unix)]
    fn a_busy_running_copy_that_answers_late_is_answered() {
        let copy = RunningCopyDouble::new();
        copy.says_it_answers(listening());
        let served = copy.serve_one(Some(QUICK.stuck_after / 2));

        assert_eq!(copy.ask(|_| true), RunningCopy::Answered);
        served.join().unwrap();
    }

    /// The bug: a copy whose main thread never runs took the launch and showed nothing.
    #[test]
    #[cfg(unix)]
    fn a_running_copy_whose_main_thread_never_answers_is_named_by_pid() {
        let copy = RunningCopyDouble::new();
        copy.says_it_answers(listening());
        let served = copy.serve_one(None);

        let asked = copy.ask(|_| true);

        assert_eq!(asked, RunningCopy::Silent { pid: listening() });
        served.join().unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_running_copy_that_never_accepts_is_named_too() {
        // A wedged runtime: the connection waits in the listen queue and nothing reads it.
        let copy = RunningCopyDouble::new();
        copy.says_it_answers(listening());

        assert_eq!(copy.ask(|_| true), RunningCopy::Silent { pid: listening() });
    }

    /// Quit, then open again: the launch must not wait on a copy that is going, then name a pid
    /// that is gone and leave nothing running at all. Gone while it waits is "go ahead".
    #[test]
    #[cfg(unix)]
    fn a_silent_copy_that_exits_while_the_launch_waits_lets_it_go_ahead() {
        let copy = RunningCopyDouble::new();
        copy.says_it_answers(listening());
        let served = copy.serve_one(None);
        let exits_at = std::time::Instant::now() + QUICK.stuck_after / 4;

        let asked = copy.ask(|_| std::time::Instant::now() < exits_at);

        assert_eq!(asked, RunningCopy::Unasked, "a copy that went was called stuck");
        served.join().unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_silent_copy_whose_socket_goes_lets_the_launch_go_ahead() {
        let copy = RunningCopyDouble::new();
        copy.says_it_answers(listening());
        let served = copy.serve_one(None);
        let socket = copy.socket();
        let removes = std::thread::spawn(move || {
            std::thread::sleep(QUICK.stuck_after / 4);
            std::fs::remove_file(socket).unwrap();
        });

        assert_eq!(copy.ask(|_| true), RunningCopy::Unasked);
        removes.join().unwrap();
        served.join().unwrap();
    }

    /// A quitting copy is waited out, never asked — asking it would hand the launch to a process
    /// on its way out.
    #[test]
    #[cfg(unix)]
    fn a_quitting_copy_is_waited_out_and_never_asked() {
        let copy = RunningCopyDouble::new();
        copy.says_it_is_quitting(listening());
        let exits_at = std::time::Instant::now() + QUICK.stuck_after / 4;

        let asked = copy.ask(|_| std::time::Instant::now() < exits_at);

        assert_eq!(asked, RunningCopy::Unasked);
        assert!(!copy.was_asked(), "a quitting copy was sent the question");
    }

    #[test]
    #[cfg(unix)]
    fn a_copy_whose_quit_was_refused_is_asked_after_all() {
        let copy = RunningCopyDouble::new();
        copy.says_it_is_quitting(listening());
        let served = copy.serve_one(Some(Duration::ZERO));
        let marker = copy.marker();
        let refuses = std::thread::spawn(move || {
            std::thread::sleep(QUICK.stuck_after / 4);
            write_marker(&marker, Marker { pid: listening(), quitting: false }).unwrap();
        });

        assert_eq!(copy.ask(|_| true), RunningCopy::Answered);
        refuses.join().unwrap();
        served.join().unwrap();
    }

    /// An older build has no marker. Asking it would cost the real launch — it would take the
    /// question for one and never answer — so it is not asked at all.
    #[test]
    #[cfg(unix)]
    fn a_copy_that_never_said_it_answers_is_not_asked() {
        let copy = RunningCopyDouble::new();

        assert_eq!(copy.ask(|_| true), RunningCopy::Unasked);
        assert!(!copy.was_asked(), "a copy with no marker was sent a question");
    }

    #[test]
    #[cfg(unix)]
    fn a_marker_naming_a_process_that_is_gone_is_ignored() {
        let copy = RunningCopyDouble::new();
        copy.says_it_answers(listening());

        assert_eq!(copy.ask(|_| false), RunningCopy::Unasked);
        assert!(!copy.was_asked());
    }

    /// A marker outlives a crash, a SIGTERM and the exit watchdog, and its pid can be reused —
    /// so it is only believed about the process that is actually listening.
    #[test]
    #[cfg(unix)]
    fn a_marker_that_is_not_about_the_listening_process_is_not_asked() {
        let copy = RunningCopyDouble::new();
        copy.says_it_answers(OTHER);
        let served = copy.serve_one(None);

        assert_eq!(copy.ask(|_| true), RunningCopy::Unasked, "a stale marker's pid was named");
        let args = served.join().unwrap();
        assert!(
            answer_file_from_args(args).is_none(),
            "the question went to a process the marker is not about"
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_marker_with_nothing_listening_is_not_a_stuck_copy() {
        let copy = RunningCopyDouble::new();
        copy.says_it_answers(listening());
        std::fs::remove_file(copy.socket()).unwrap();

        assert_eq!(copy.ask(|_| true), RunningCopy::Unasked);
    }

    #[test]
    #[cfg(unix)]
    fn the_peer_of_a_connection_not_yet_accepted_is_the_listening_process() {
        let copy = RunningCopyDouble::new();
        let stream = std::os::unix::net::UnixStream::connect(copy.socket()).unwrap();
        assert_eq!(peer_pid(&stream), Some(listening()));
    }

    #[test]
    #[cfg(unix)]
    fn a_process_is_running_until_it_is_gone_and_never_a_process_group() {
        assert!(process_is_running(std::process::id()));
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let child_pid = child.id();
        child.wait().unwrap();
        assert!(!process_is_running(child_pid), "a reaped process still counted as running");
        // 0 and anything past `pid_t` would be a group to `kill`, not a process.
        assert!(!process_is_running(0));
        assert!(!process_is_running(u32::MAX));
    }

    #[test]
    fn only_an_answer_file_named_by_this_module_is_ever_created() {
        let ours = answer_file_for(Path::new("/tmp"), 7, 8);
        let argv = |flag: &str| vec!["/Applications/Dibs.app/Contents/MacOS/Dibs".to_owned(), flag.to_owned()];

        assert_eq!(
            answer_file_from_args(argv(&format!("{ANSWER_FLAG}{}", ours.display()))),
            Some(ours)
        );
        for refused in [
            format!("{ANSWER_FLAG}relative/dibs-answer-7-8.answer"),
            format!("{ANSWER_FLAG}/Users/me/.zshrc"),
            format!("{ANSWER_FLAG}/tmp/dibs-handover-7-8.ready"),
            "--something-else=/tmp/dibs-answer-7-8.answer".to_owned(),
        ] {
            assert_eq!(answer_file_from_args(argv(&refused)), None, "{refused}");
        }
        // argv[0] is a path, never a flag.
        assert_eq!(
            answer_file_from_args(vec![format!("{ANSWER_FLAG}/tmp/dibs-answer-7-8.answer")]),
            None
        );
    }

    #[test]
    fn an_answer_never_overwrites_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = answer_file_for(dir.path(), 1, 1);
        std::fs::write(&path, "someone's").unwrap();

        assert!(write_answer(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "someone's");
    }

    #[test]
    fn a_new_marker_replaces_a_stale_one_whole() {
        let dir = tempfile::tempdir().unwrap();
        let marker = answering_marker(dir.path(), "com.ataiva.dibs");
        write_marker(&marker, Marker { pid: 11, quitting: false }).unwrap();
        write_marker(&marker, Marker { pid: 22, quitting: true }).unwrap();

        assert_eq!(read_marker(&marker), Some(Marker { pid: 22, quitting: true }));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "staging left behind");
        write_marker(&marker, Marker { pid: 22, quitting: false }).unwrap();
        assert_eq!(read_marker(&marker), Some(Marker { pid: 22, quitting: false }));
    }

    #[test]
    fn the_socket_is_where_the_plugin_puts_it() {
        // tauri-plugin-single-instance 2.4.5, `platform_impl/macos.rs::socket_path`. If this
        // moves, the question goes nowhere and launches are unprotected again — say so here.
        assert_eq!(socket_path("com.ataiva.dibs"), Path::new("/tmp/com_ataiva_dibs_si.sock"));
        assert_eq!(socket_path("a-b.c"), Path::new("/tmp/a_b_c_si.sock"));
    }

    #[test]
    fn the_identifier_is_the_one_the_app_is_built_with() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let base: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("tauri.conf.json")).unwrap())
                .unwrap();
        assert_eq!(config_identifier().as_deref(), base["identifier"].as_str());
        assert!(config_identifier().is_some_and(|id| !id.is_empty()));

        // The release overlay is merged over that file at build time; one that set an identifier
        // would name a different socket from the one asked here.
        for entry in std::fs::read_dir(dir).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            if name.starts_with("tauri.") && name.ends_with(".conf.json") && name != "tauri.conf.json" {
                let overlay: serde_json::Value =
                    serde_json::from_str(&std::fs::read_to_string(dir.join(&name)).unwrap()).unwrap();
                assert!(overlay.get("identifier").is_none(), "{name} overrides the identifier");
            }
        }
    }

    #[test]
    fn the_stuck_copy_alert_names_the_process_and_what_to_do() {
        let alert = stuck_copy_alert(4242, ASK_TIMING.stuck_after, Some(Path::new("/tmp/m.log")));
        assert!(alert.contains("process 4242"), "{alert}");
        assert!(alert.contains("Activity Monitor"), "{alert}");
        assert!(alert.contains("15 seconds"), "{alert}");
        assert!(alert.contains("/tmp/m.log"), "{alert}");
        // The launch is passed on, so the alert must not claim this copy refused to start.
        assert!(alert.contains("passed to it"), "{alert}");
    }

    /// Busy is the common case and stuck the rare one: the wait has to cover the main thread's
    /// longest ordinary work — a quit that settles capture for two seconds and then erases.
    #[test]
    fn a_launch_waits_well_past_a_quit_that_erases_before_calling_a_copy_stuck() {
        assert!(ASK_TIMING.stuck_after >= Duration::from_secs(10));
        assert!(ASK_TIMING.recheck < ASK_TIMING.stuck_after / 10);
    }
}
