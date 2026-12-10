//! When Dibs cannot start: say why, in a native alert, and leave without a crash.
//!
//! `setup` used to end its two fallible steps in `?` — the config directory and the history
//! (`store::recovery::open_or_recover`). Tauri answers an `Err` from `setup` by panicking with
//! "Failed to setup app", so every failure that is not corruption — a read-only or root-owned
//! data directory, `SQLITE_CANTOPEN`, a lock held past the five-second timeout, a migration that
//! will not apply, a history a newer version has upgraded — was "Dibs quit unexpectedly" on
//! every launch, and `FailureCause::remedy`, written precisely so the user would know what to
//! do, reached only the log (AGENTS.md §1.1).
//!
//! So the sentence is decided here, as pure functions with tests ([`for_database`],
//! [`for_config_dir`], and [`for_settings`] for the one launch problem Dibs starts through),
//! and the shell is one `osascript` — the same `display alert` the handover's waiter puts up
//! (`instance::alerts`), with a button that shows the log, or the file the alert is about, in
//! Finder — started and never waited for. [`refuse`] then exits with status 1 at once: no
//! panic, no crash report, and nothing of the user's touched on the way out.

use crate::settings::store::Unreadable;
use crate::settings::Settings;
use crate::store::recovery::{classify, FailureCause};
use crate::store::{Store, StoreError};
use std::path::{Path, PathBuf};

/// The exit status of a launch [`refuse`] stopped. Not 0: a script that started Dibs should
/// see that it did not stay up. Not a signal, either — that is what a crash report is for.
pub const EXIT_STATUS: i32 = 1;

/// The button that reveals the file an alert is about.
pub const SHOW: &str = "Show in Finder";

/// What one alert says, and which file its [`SHOW`] button reveals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub title: String,
    pub message: String,
    /// `None` draws no [`SHOW`] button.
    pub reveal: Option<PathBuf>,
}

/// The alert for a history that would not open. Every cause gets its remedy, the path it is
/// about and SQLite's own words; the log, which has the rest, is the file the button shows.
pub fn for_database(err: &StoreError, log: Option<&Path>) -> Alert {
    database_alert(err, log, upgrade_copy_refused(err))
}

/// How much room the copy taken before an upgrade needs, when a full disk is what stopped the
/// launch and the history is one that would have been upgraded — so the copy is what the disk
/// refused (`migrations::back_up_before_migrating`). About the history's size: `VACUUM INTO` writes
/// at most the file it reads, and the log beside it is folded in. Reads the file's header and two
/// sizes, and only on this failure.
fn upgrade_copy_refused(err: &StoreError) -> Option<u64> {
    let StoreError::Unavailable { path, cause: FailureCause::DiskFull, .. } = err else {
        return None;
    };
    if !crate::store::migrations::will_migrate(path) {
        return None;
    }
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    Some(size(path) + size(Path::new(&wal)))
}

/// [`for_database`]'s sentences, given how much room the copy taken before an upgrade needed when
/// that copy is what the full disk refused (`upgrade_copy`).
fn database_alert(err: &StoreError, log: Option<&Path>, upgrade_copy: Option<u64>) -> Alert {
    let (path, cause, detail) = match err {
        StoreError::Unavailable { path, cause, source } => (Some(path.as_path()), *cause, source.to_string()),
        StoreError::QuarantineFailed { path, source } => {
            (Some(path.as_path()), FailureCause::Corrupt, source.to_string())
        }
        other => (None, classify(other), other.to_string()),
    };
    let at = path.map_or_else(String::new, |p| format!(" at {}", p.display()));
    let backup = match err {
        StoreError::Unavailable { source, .. } => match &**source {
            StoreError::NewerSchema { backup, .. } => backup.clone(),
            _ => None,
        },
        StoreError::NewerSchema { backup, .. } => backup.clone(),
        _ => None,
    };
    let what = match (err, cause) {
        // Upgrade #17: the copy of the history taken before an upgrade needs about the history's
        // size free. Said as that, with the size — "could not open… disk full" said neither that
        // this was an upgrade nor how much room would let it through.
        (_, FailureCause::DiskFull) if upgrade_copy.is_some() => format!(
            "Dibs needs about {} free to keep a copy of your history before it upgrades it, and \
             the disk has less. Nothing in your history was changed. Free some space and open \
             Dibs again.",
            crate::files::ops::human_size(upgrade_copy.unwrap_or_default())
        ),
        (StoreError::QuarantineFailed { .. }, _) => format!(
            "Dibs found its clipboard history{at} damaged and could not move it aside ({detail}), \
             so it has not started rather than build a new history next to it. Check that the \
             folder is writable and the disk has room, then open Dibs again."
        ),
        // The update waiter's fallback lands here when the update migrated the file and then
        // failed to start, so "install the latest version" alone would send the user back to the
        // build that just failed. The copy taken before the migration is the way back.
        (_, FailureCause::NewerSchema) => {
            let running = env!("CARGO_PKG_VERSION");
            let head = format!(
                "Dibs {running} cannot open its clipboard history{at}: a newer version of Dibs \
                 has upgraded it, and this older copy does not understand the new format. Nothing \
                 in it was changed."
            );
            match &backup {
                Some(copy) => {
                    let name = copy.file_name().map_or_else(|| copy.display().to_string(), |n| n.to_string_lossy().into_owned());
                    // The history's own name, from the one place it is kept: the steps name the
                    // files the launch opens, or they restore a copy beside a history nothing reads.
                    let db = crate::store::HISTORY_FILE;
                    format!(
                        "{head}\n\nTo go back to Dibs {running} with your history as it was before that \
                         upgrade: quit Dibs; in that folder move {db}, {db}-wal and {db}-shm somewhere \
                         else; rename {name} to {db}; then open Dibs. \
                         Clips copied since the upgrade are only in the files you moved.\n\nOr install \
                         the newer version again, which reads the history as it is."
                    )
                }
                None => format!(
                    "{head} Install the newer version again — the latest release reads the history as \
                     it is. If that one does not start either, the log says why."
                ),
            }
        }
        // Not `Unavailable`: `open_or_recover` moved a damaged file aside and the fresh one it
        // started in its place failed too — the shape a bug in a migration takes.
        (_, cause) if path.is_none() => format!(
            "Dibs moved a damaged clipboard history aside (it is beside the new one, under a \
             name containing \".corrupt-\"; nothing was deleted), and could not start a new one: \
             {detail}. What to do: {}.",
            if cause.is_corruption() { FailureCause::Other } else { cause }.remedy()
        ),
        (_, cause) => format!(
            "Dibs could not open its clipboard history{at}: {detail}. Nothing in it was changed. \
             What to do: {}.",
            cause.remedy()
        ),
    };
    Alert {
        title: "Dibs can't start".into(),
        message: with_log(what, log),
        // The copy to restore, when there is one: it is the file the steps are about.
        reveal: backup.or_else(|| log.map(Path::to_path_buf)),
    }
}

/// The alert for a data directory that could not be created — read-only, owned by root, or a
/// file in the way.
pub fn for_config_dir(dir: &Path, err: &std::io::Error, log: Option<&Path>) -> Alert {
    Alert {
        title: "Dibs can't start".into(),
        message: with_log(
            format!(
                "Dibs could not create its data folder at {} ({err}). Check that you own it and \
                 can write to it, then open Dibs again.",
                dir.display()
            ),
            log,
        ),
        reveal: log.map(Path::to_path_buf),
    }
}

/// The alert for a `settings.json` that could not be read at launch (`settings::store`). Not a
/// refusal — Dibs starts, in a safe mode — so its button shows the user's own file, not the
/// log. Every effect of the safe mode is named, because each one is a setting behaving unlike
/// the one the user chose.
pub fn for_settings(problem: &Unreadable) -> Alert {
    let (kept, changing) = match &problem.moved_to {
        Some(aside) => (
            format!("Your file is kept, unchanged, at {}.", aside.display()),
            "Changing any setting instead starts a new settings file holding what you change and, \
             until you change them, the values that keep the next launch from removing anything — \
             no history limit, deleted items kept as long as the setting allows, the login item as it \
             is — with capture paused until you resume it from the menu bar, and sync off until you turn \
             it on in Settings › Sync; every other setting is at its default from the next launch.",
        ),
        None => (
            "It could not be moved aside either, so Dibs will not save any change to it until it \
             can be read."
                .to_string(),
            "Changes you make last until Dibs quits.",
        ),
    };
    Alert {
        title: "Dibs couldn't read its settings".into(),
        message: format!(
            "{} could not be read ({}). {kept}\n\nUntil it can be read, Dibs runs safely:\n\
             • capture is paused, because the apps you excluded are not known;\n\
             • sync is off, so nothing is read from or written to the sync folder;\n\
             • nothing is removed — no history limit applies, and deleted items are kept past \
             their days;\n\
             • “Clear history when Dibs quits” is off, and the login item is left as it is;\n\
             • an erase or a Clear that was cut short is finished once your settings are back;\n\
             • every other setting is at its default.\n\n\
             To get your settings back, quit Dibs, fix that file and rename it settings.json. \
             {changing}",
            problem.path.display(),
            problem.reason
        ),
        reveal: Some(problem.moved_to.clone().unwrap_or_else(|| problem.path.clone())),
    }
}

/// The alert for an erase on quit that could not be finished at launch
/// (`trash::finish_pending_forget`), which is not tried again.
pub fn for_unfinished_erase(err: &StoreError, log: Option<&Path>) -> Alert {
    Alert {
        title: "Dibs couldn't finish clearing your history".into(),
        message: with_log(
            format!(
                "When Dibs last quit it was erasing your clipboard history, as “Clear history when \
                 Dibs quits” asks, and it was stopped part-way. It could not finish now either \
                 ({err}), and it will not try again by itself, so that nothing you copy from now on \
                 is caught up in it. To make sure the history is gone, use “Erase everything now” \
                 in the Clear sheet."
            ),
            log,
        ),
        reveal: log.map(Path::to_path_buf),
    }
}

/// The alert for command output an explicit clip erase could not finish removing.
pub fn for_unfinished_shell_scrub(err: &StoreError, log: Option<&Path>) -> Alert {
    Alert {
        title: "Dibs couldn't finish erasing command output".into(),
        message: with_log(
            format!(
                "An earlier erase removed clipboard items, but command output made from them is still in commands.db ({err}). Dibs will try again at the next launch. To finish now, open Clear and choose “Reset shell history…”. That permanently removes every saved command and output; it does not remove your clips."
            ),
            log,
        ),
        reveal: log.map(Path::to_path_buf),
    }
}

/// The launch's destructive housekeeping: finishing an erase on quit, or a Clear, that was cut
/// short (`store::trash`). Before capture starts, as both require. `Some` is an alert to put up.
///
/// **Not while `settings.json` could not be read**: the safe mode removes nothing, and both
/// wait — markers and all — for a launch whose settings can be read. An erase that fails is
/// said, once (its marker is gone: [`for_unfinished_erase`]).
pub fn finish_interrupted_erasures(store: &Store, settings: &Settings, log: Option<&Path>) -> Option<Alert> {
    if settings.unreadable().is_some() {
        tracing::warn!("settings could not be read, so an erase or a Clear cut short waits for them");
        return None;
    }
    let unfinished = match crate::store::trash::finish_pending_forget(store) {
        // The quit's erase is this Mac's, and so is sync's copy of what it erased: forgotten when
        // sync starts, after this (`sync::service::forget_here_at_next_start`), as `on_exit` would
        // have had the quit not been cut short.
        Ok(Some(_)) => {
            crate::sync::service::forget_here_at_next_start(store);
            None
        }
        Ok(None) => None,
        Err(e) => {
            tracing::error!("could not finish an erase on quit that was cut short: {e}");
            Some(for_unfinished_erase(&e, log))
        }
    };
    if let Err(e) = crate::store::trash::finish_pending_clear(store) {
        tracing::error!("could not finish a Clear that was cut short: {e}");
    }
    match crate::store::trash::finish_pending_shell_scrub(store) {
        Ok(()) => unfinished,
        Err(e) => {
            tracing::error!("could not finish command-output cleanup from an earlier erase: {e}");
            unfinished.or_else(|| Some(for_unfinished_shell_scrub(&e, log)))
        }
    }
}

/// The launch's sweep of blob files no row names (`clips::sweep_at_launch`), started on a thread
/// of its own once the erasures above have unlinked what they could. `None` when it was not
/// started.
///
/// **Not while `settings.json` could not be read**, for the reason [`finish_interrupted_erasures`]
/// waits: the sweep takes files out of the history and deletes, a week later, what it took, and
/// the safe mode removes nothing (its alert says so). It came from another stream than the safe
/// mode, and the two met only when they were merged, which is why the gate is here and not in
/// `clips`; the orphans wait, as the markers do, for a launch whose settings can be read.
pub fn sweep_orphaned_blobs(
    store: &std::sync::Arc<Store>,
    settings: &Settings,
    app_data_dir: &Path,
) -> Option<std::thread::JoinHandle<()>> {
    if settings.unreadable().is_some() {
        tracing::warn!("settings could not be read, so the orphaned-blob sweep waits for them");
        return None;
    }
    crate::store::clips::sweep_at_launch(store.clone(), app_data_dir.to_path_buf())
        .map_err(|e| tracing::warn!("could not start the orphaned-blob sweep: {e}"))
        .ok()
}

fn with_log(what: String, log: Option<&Path>) -> String {
    match log {
        Some(log) => format!("{what} The log is at {}.", log.display()),
        None => what,
    }
}

/// How long an alert stays up unanswered before it closes itself — long enough to be read on
/// coming back to the Mac, and not forever: an alert is its own process, and outlives the
/// app that put it up.
pub const GIVE_UP_AFTER_SECS: u32 = 600;

/// `osascript`'s arguments for `alert`. The text and the file to reveal go in as `argv`, never
/// spliced into the script, so a path with a quote in it cannot break out of a string — and the
/// reveal is `quoted form of` its item, for the shell `do shell script` runs. "Show in Finder"
/// is handled inside the script, so nothing waits for the answer ([`show`]). `critical` is the
/// waiter's style; a warning the app survives is drawn as `warning`.
pub fn osascript_args(alert: &Alert, critical: bool) -> Vec<String> {
    let style = if critical { "critical" } else { "warning" };
    let display = "display alert (item 1 of argv) message (item 2 of argv)";
    let mut script = vec!["on run argv".to_string()];
    if alert.reveal.is_some() {
        script.push(format!(
            "set answer to {display} as {style} buttons {{\"{SHOW}\", \"OK\"}} default button \"OK\" \
             giving up after {GIVE_UP_AFTER_SECS}"
        ));
        script.push(format!(
            "if button returned of answer is \"{SHOW}\" then do shell script \"/usr/bin/open -R \" & \
             quoted form of (item 3 of argv)"
        ));
    } else {
        script.push(format!(
            "{display} as {style} buttons {{\"OK\"}} default button \"OK\" giving up after {GIVE_UP_AFTER_SECS}"
        ));
    }
    script.push("end run".into());
    let mut args: Vec<String> = script.into_iter().flat_map(|line| ["-e".to_string(), line]).collect();
    args.push(alert.title.clone());
    args.push(alert.message.clone());
    if let Some(file) = &alert.reveal {
        args.push(file.display().to_string());
    }
    args
}

/// Put `alert` up in an `osascript` of its own, and return at once: never waited for. Waiting
/// inside `setup` held the single-instance socket for as long as the alert was up, so every
/// later launch — the one the alert asks for included — was handed to this process and lost;
/// and an alert waited on by a successor the handover's waiter then stopped stayed on screen
/// with nobody behind it. macOS only — elsewhere the log line is all there is.
fn show(alert: &Alert, critical: bool) {
    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        let started = Command::new("/usr/bin/osascript")
            .args(osascript_args(alert, critical))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match started {
            // Reaped on a thread of its own, so Dibs, if it goes on running, leaves no zombie.
            Ok(mut child) => {
                let _ = std::thread::Builder::new().name("dibs-alert".into()).spawn(move || child.wait());
            }
            Err(e) => tracing::error!("could not show the alert: {e}"),
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (alert, critical);
}

/// Say why Dibs cannot start, and exit at once. Never returns, and never panics: called from
/// `setup` in place of the `?` that made Tauri panic. The alert stays up after the process has
/// gone ([`show`]).
pub fn refuse(alert: Alert) -> ! {
    tracing::error!("Dibs cannot start: {}", alert.message);
    show(&alert, true);
    std::process::exit(EXIT_STATUS)
}

/// Say something is wrong without stopping the launch.
pub fn warn(alert: Alert) {
    tracing::error!("{}: {}", alert.title, alert.message);
    show(&alert, false);
}

// ── While the history is upgraded ──────────────────────────────────────────────────────────────

/// How long the launch's open of the history may run, when it migrates the history, before the
/// launch says an upgrade is under way ([`while_upgrading`]).
///
/// The first launch after an update with a migration copies the history aside first
/// (`migrations::back_up_before_migrating`), on the main thread in `setup`, before there is a window
/// or a menu-bar item. On a long history the copy takes seconds, and all that time Dibs shows
/// nothing — which is "it did not start", and a second launch (handed to this process, which cannot
/// answer yet) or a force-quit is what follows. Measured on the EC2 builder (c7i.8xlarge, gp3, the
/// test profile; `the_copy_before_migrating_costs`, 2026-10-30), the copy of a 0.3.0 history:
///
/// | history | file | page cache warm | file not cached |
/// |---|---|---|---|
/// | 100,000 clips, depth_probe's real mix | 106 MiB | 0.22 s | 11 s |
/// | 1,000,000 clips, real mix | 1,061 MiB | 2.35 s | 117 s |
/// | 100,000 clips, heavy mix (1 in 50 a 4–64 KiB text) | 359 MiB | 0.51 s | 38 s |
/// | 1,000,000 clips, heavy mix | 3,605 MiB | 11.9 s | 398 s |
///
/// The uncached column is the volume's random reads (`VACUUM INTO` walks the b-trees, about 9 MB/s
/// there); a Mac's SSD reads them many times faster, but not as fast as memory. Under a second and a
/// half the notice would flash up and go before it could be read, so it is not shown.
pub const UPGRADE_NOTICE_AFTER: std::time::Duration = std::time::Duration::from_millis(1_500);

/// What the notice says. Informational, with no remedy: nothing is wrong, and nothing is asked of
/// the user but to wait.
pub fn upgrading() -> Alert {
    Alert {
        title: "Upgrading your history…".into(),
        // "Dibs opens when it is done" promised a window a menu-bar app never shows (upgrade
        // #17). The notice is taken down when the upgrade returns (`with_notice_after`).
        message: "Dibs is keeping a copy of your history as it was, then updating it for this version. \
                  This happens once, and on a long history it takes a little while. When it is done, \
                  this notice closes and Dibs's icon appears in the menu bar."
            .into(),
        reveal: None,
    }
}

/// Run `open`, the launch's open of the history at `db`; and when it will migrate the history (read
/// from the file's header, `migrations::will_migrate`) and is still running after
/// [`UPGRADE_NOTICE_AFTER`], put [`upgrading`] up until it returns. Every other launch runs `open`
/// and nothing else.
pub fn while_upgrading<T>(db: &Path, open: impl FnOnce() -> T) -> T {
    noticed_if_upgrading(db, UPGRADE_NOTICE_AFTER, || put_up(&upgrading()), open)
}

/// Run `work` with `alert` up as a notice from the start, taken down once `work` returns. For a
/// wait the launch knows is one before it begins (`bridge_0_5_0::wait_out_old_copies`), where
/// [`UPGRADE_NOTICE_AFTER`]'s grace would only leave the user looking at nothing.
pub fn with_notice<T>(alert: &Alert, work: impl FnOnce() -> T) -> T {
    let alert = alert.clone();
    with_notice_after(std::time::Duration::ZERO, move || put_up(&alert), work)
}

/// [`while_upgrading`] with the wait and the notice given, so a test can see whether the notice
/// was asked for: only for a history that will migrate.
fn noticed_if_upgrading<T, N: 'static>(
    db: &Path,
    after: std::time::Duration,
    show: impl FnOnce() -> N + Send + 'static,
    open: impl FnOnce() -> T,
) -> T {
    if !crate::store::migrations::will_migrate(db) {
        return open();
    }
    with_notice_after(after, show, open)
}

/// The notice's timing, apart from the screen: `show` is called on a thread of its own once `work`
/// has run for `after`, and what it returned is dropped — taking the notice down — once `work` has
/// returned, before this does. Work that ends sooner never calls it.
fn with_notice_after<T, N: 'static>(
    after: std::time::Duration,
    show: impl FnOnce() -> N + Send + 'static,
    work: impl FnOnce() -> T,
) -> T {
    let (done, finished) = std::sync::mpsc::channel::<()>();
    let notice = std::thread::Builder::new().name("dibs-upgrade-notice".into()).spawn(move || {
        if finished.recv_timeout(after) != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            return;
        }
        let shown = show();
        // Until `work` has returned: the sender is dropped then.
        let _ = finished.recv();
        drop(shown);
    });
    let out = work();
    drop(done);
    if let Ok(notice) = notice {
        let _ = notice.join();
    }
    out
}

/// A notice on screen, taken down when dropped: its `osascript` ended, which closes the alert. One
/// the user has already dismissed has ended by itself.
struct Shown(Option<std::process::Child>);

impl Drop for Shown {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// `osascript`'s arguments for a notice: [`osascript_args`]'s alert, informational, with only "OK",
/// for a [`Shown`] to take down.
pub fn notice_args(alert: &Alert) -> Vec<String> {
    let script = [
        "on run argv".to_string(),
        format!(
            "display alert (item 1 of argv) message (item 2 of argv) as informational buttons {{\"OK\"}} \
             default button \"OK\" giving up after {GIVE_UP_AFTER_SECS}"
        ),
        "end run".to_string(),
    ];
    let mut args: Vec<String> = script.into_iter().flat_map(|line| ["-e".to_string(), line]).collect();
    args.push(alert.title.clone());
    args.push(alert.message.clone());
    args
}

/// Put `alert` up as a notice until the returned [`Shown`] is dropped. macOS only — elsewhere the
/// log line is all there is.
fn put_up(alert: &Alert) -> Shown {
    tracing::info!("{}: {}", alert.title, alert.message);
    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        match Command::new("/usr/bin/osascript")
            .args(notice_args(alert))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => return Shown(Some(child)),
            Err(e) => tracing::error!("could not show the notice: {e}"),
        }
    }
    Shown(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::recovery::FailureCause;

    fn unavailable(cause: FailureCause) -> StoreError {
        StoreError::Unavailable {
            path: PathBuf::from("/Users/me/Library/Application Support/com.ataiva.dibs/dibs.db"),
            cause,
            source: Box::new(StoreError::Io(std::io::Error::other("underneath"))),
        }
    }

    const LOG: &str = "/Users/me/Library/Logs/Dibs/dibs.log";

    /// The remedy was written for the user and reached only the log. Every cause that can stop
    /// a launch now puts its own remedy, and the file it is about, in the alert.
    #[test]
    fn every_reason_the_history_will_not_open_puts_its_remedy_and_its_path_on_screen() {
        for cause in [
            FailureCause::Busy,
            FailureCause::ReadOnly,
            FailureCause::DiskFull,
            FailureCause::CannotOpen,
            FailureCause::Io,
            FailureCause::Other,
        ] {
            let alert = for_database(&unavailable(cause), Some(Path::new(LOG)));
            assert!(alert.message.contains(cause.remedy()), "{cause}: {}", alert.message);
            assert!(alert.message.contains("com.ataiva.dibs/dibs.db"), "{cause}: {}", alert.message);
            assert!(alert.message.contains("Nothing in it was changed"), "{cause}: {}", alert.message);
            assert!(alert.message.ends_with(&format!("The log is at {LOG}.")), "{}", alert.message);
            assert_eq!(alert.reveal.as_deref(), Some(Path::new(LOG)));
        }
    }

    fn newer_schema(backup: Option<&str>) -> StoreError {
        StoreError::Unavailable {
            path: PathBuf::from("/Users/me/Library/Application Support/com.ataiva.dibs/dibs.db"),
            cause: FailureCause::NewerSchema,
            source: Box::new(StoreError::NewerSchema { found: 10, supported: 9, backup: backup.map(PathBuf::from) }),
        }
    }

    /// The update waiter's fallback lands here when an update migrated the history and then did
    /// not start. "Install the latest version" sent the user back to the build that had just
    /// failed. With the copy taken before the migration, the alert gives the steps back to it,
    /// by name, and its button shows that copy. The names are the history's from 0.5.1 on,
    /// `dibs.db`: steps naming 0.5.0's file would have the user put the copy back where no launch
    /// reads it, beside a history that went on unchanged.
    #[test]
    fn a_history_from_a_newer_dibs_says_exactly_how_to_get_back() {
        let copy = "/Users/me/Library/Application Support/com.ataiva.dibs/dibs.db.pre-v10";
        let alert = for_database(&newer_schema(Some(copy)), Some(Path::new(LOG)));
        let running = env!("CARGO_PKG_VERSION");
        assert!(alert.message.contains(&format!("Dibs {running} cannot open")), "{}", alert.message);
        assert!(alert.message.contains("a newer version of Dibs has upgraded it"), "{}", alert.message);
        assert!(
            alert.message.contains("move dibs.db, dibs.db-wal and dibs.db-shm somewhere else; rename dibs.db.pre-v10 to dibs.db"),
            "{}",
            alert.message
        );
        assert!(alert.message.contains("Clips copied since the upgrade are only in the files you moved"));
        assert_eq!(alert.reveal.as_deref(), Some(Path::new(copy)), "the button shows the copy to restore");

        let no_copy = for_database(&newer_schema(None), None);
        assert!(no_copy.message.contains("Install the newer version again"), "{}", no_copy.message);
        assert!(!no_copy.message.contains("rename"), "{}", no_copy.message);
        assert_eq!(no_copy.reveal, None, "no log, no copy, no button");
    }

    #[test]
    fn an_upgrade_the_disk_has_no_room_to_copy_for_says_how_much_room_it_needs() {
        // Final hunt 040, upgrade #17: the copy of the history taken before a migration
        // (`migrations::back_up_before_migrating`) needs about the history's size free, and on a
        // full disk the launch said only "could not open its clipboard history: database or disk
        // is full" — nothing about an upgrade, nor how much space would let it through.
        let alert = database_alert(&unavailable(FailureCause::DiskFull), None, Some(1_200_000_000));
        assert!(
            alert.message.contains(
                "Dibs needs about 1.2 GB free to keep a copy of your history before it upgrades it, \
                 and the disk has less. Nothing in your history was changed. Free some space and open \
                 Dibs again."
            ),
            "{}",
            alert.message
        );
        // A full disk that is not an upgrade's copy keeps its own sentence.
        let plain = database_alert(&unavailable(FailureCause::DiskFull), None, None);
        assert!(!plain.message.contains("keep a copy"), "{}", plain.message);
        assert!(plain.message.contains(FailureCause::DiskFull.remedy()), "{}", plain.message);
    }

    #[test]
    fn the_upgrade_notice_says_what_happens_when_it_is_done_and_promises_no_window() {
        // Upgrade #17: "Dibs opens when it is done" promised a window a menu-bar app never shows.
        let said = upgrading().message;
        assert!(said.contains("When it is done, this notice closes and Dibs's icon appears in the menu bar."), "{said}");
        assert!(!said.contains("Dibs opens"), "{said}");
    }

    /// The one raw error `open_or_recover` returns: the history was damaged and moved aside,
    /// and the fresh one in its place would not open either. "Nothing in it was changed" would
    /// be false, and "it will be moved aside" — corruption's remedy — is what already happened.
    #[test]
    fn a_fresh_history_that_fails_after_a_quarantine_says_where_the_damaged_one_went() {
        let err = StoreError::Migration {
            version: 10,
            source: rusqlite::Error::InvalidQuery,
        };
        let alert = for_database(&err, None);
        assert!(alert.message.contains(".corrupt-"), "{}", alert.message);
        assert!(alert.message.contains("migration failed at version 10"), "{}", alert.message);
        assert!(!alert.message.contains("Nothing in it was changed"), "{}", alert.message);
        assert!(alert.message.contains(FailureCause::Other.remedy()), "{}", alert.message);
    }

    #[test]
    fn a_failed_quarantine_says_the_history_was_left_where_it_is() {
        let err = StoreError::QuarantineFailed {
            path: PathBuf::from("/x/dibs.db"),
            source: std::io::Error::other("read-only file system"),
        };
        let alert = for_database(&err, None);
        assert!(alert.message.contains("could not move it aside (read-only file system)"), "{}", alert.message);
    }

    /// The text and the file reach `osascript` as `argv`, never inside the script: a path with
    /// a quote in it would otherwise end the AppleScript string and run the rest. The reveal is
    /// in the script — `quoted form of` its item — so nothing waits for the answer, and the
    /// alert gives up by itself rather than outliving everything behind it.
    #[test]
    fn the_alert_is_a_script_that_answers_itself_with_its_text_passed_as_arguments() {
        let alert = Alert {
            title: "Dibs can't start".into(),
            message: "at /Users/o\"brien/x\" & do shell script \"rm\"".into(),
            reveal: Some(PathBuf::from("/Users/o'brien/dibs.db.pre-v10")),
        };
        let args = osascript_args(&alert, true);
        let script: Vec<&String> = args.iter().skip(1).step_by(2).take(4).collect();
        assert!(script.iter().all(|line| !line.contains("brien")), "{script:?}");
        assert_eq!(
            &args[args.len() - 3..],
            [alert.title.clone(), alert.message.clone(), "/Users/o'brien/dibs.db.pre-v10".to_string()]
        );
        assert!(script[1].contains(&format!("\"{SHOW}\"")) && script[1].contains("as critical"), "{}", script[1]);
        assert!(script[1].contains(&format!("giving up after {GIVE_UP_AFTER_SECS}")), "{}", script[1]);
        assert!(script[2].contains("quoted form of (item 3 of argv)"), "{}", script[2]);
        let bare = osascript_args(&Alert { reveal: None, ..alert }, false);
        assert!(!bare.iter().any(|a| a.contains(SHOW)) && bare[3].contains("as warning"), "{bare:?}");
        assert!(bare[3].contains("giving up after"), "{}", bare[3]);
    }

    /// The upgrade's notice is the timing's: work that ends before the wait never shows it, and work
    /// that outlasts the wait shows it once and takes it down when it ends, before the launch goes
    /// on. Told apart by events, never by a clock: the long work waits until the notice is up.
    #[test]
    fn the_upgrade_notice_shows_only_for_work_that_outlasts_its_wait_and_goes_when_it_ends() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        let shown = Arc::new(AtomicBool::new(false));
        let seen = shown.clone();
        let out = with_notice_after(Duration::from_secs(3_600), move || seen.store(true, Ordering::SeqCst), || 7);
        assert_eq!(out, 7);
        assert!(!shown.load(Ordering::SeqCst), "a notice for work that ended before the wait");

        struct Down(Arc<Mutex<Vec<&'static str>>>);
        impl Drop for Down {
            fn drop(&mut self) {
                self.0.lock().unwrap().push("down");
            }
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let (up, is_up) = mpsc::channel();
        let log = events.clone();
        let out = with_notice_after(
            Duration::ZERO,
            move || {
                log.lock().unwrap().push("up");
                up.send(()).unwrap();
                Down(log)
            },
            || {
                is_up.recv().unwrap();
                events.lock().unwrap().push("work ends");
                8
            },
        );
        assert_eq!(out, 8);
        assert_eq!(*events.lock().unwrap(), ["up", "work ends", "down"], "the notice outlived the work it was about");
    }

    /// Only a launch that migrates the history can be slow enough to need the notice: any other runs
    /// the open alone. And the notice says what is happening, and nothing that sounds like a fault.
    #[test]
    fn only_a_launch_that_migrates_says_it_is_upgrading() {
        use std::sync::mpsc;
        use std::time::Duration;

        // With no wait at all, so that a notice for a launch that does not migrate would be up
        // while its open runs: the open waits for it — briefly where none should come, and for as
        // long as it takes where one should — and says whether it came.
        let asked = |db: &Path, wait: Duration| -> bool {
            let (up, is_up) = mpsc::channel();
            noticed_if_upgrading(db, Duration::ZERO, move || up.send(()).unwrap(), move || is_up.recv_timeout(wait).is_ok())
        };
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        assert!(!asked(&db, Duration::from_millis(500)), "a notice for a launch with no history");
        drop(Store::open(&db).unwrap());
        assert!(!crate::store::migrations::will_migrate(&db), "the premise: a current history");
        assert!(!asked(&db, Duration::from_millis(500)), "a notice for a launch with nothing to migrate");
        rusqlite::Connection::open(&db).unwrap().pragma_update(None, "user_version", 9).unwrap();
        assert!(crate::store::migrations::will_migrate(&db), "the premise: a 0.3.0 history");
        assert!(asked(&db, Duration::from_secs(60)), "no notice for a launch that migrates");
        assert_eq!(while_upgrading(&dir.path().join("none.db"), || 5), 5, "the open's answer is the launch's");

        let notice = upgrading();
        assert_eq!(notice.title, "Upgrading your history…");
        assert!(notice.reveal.is_none());
        let args = notice_args(&notice);
        assert!(args[3].contains("as informational") && args[3].contains("giving up after"), "{}", args[3]);
        assert_eq!(&args[args.len() - 2..], [notice.title.clone(), notice.message.clone()], "the text goes in as argv");
    }

    /// `show` waited for the alert inside `setup`, holding the single-instance socket, so every
    /// launch made while it was up — the one the alert asks for included — was handed to this
    /// process and lost. Read from the source, because the effect is a process that exits.
    #[test]
    fn the_alert_is_never_waited_for() {
        let source = include_str!("startup.rs");
        let body = &source[source.find("fn show(").unwrap()..source.find("pub fn refuse(").unwrap()];
        assert!(body.contains(".spawn()"), "the alert is not started");
        assert!(!body.contains(".output()") && !body.contains(".status()"), "the alert is waited for");
    }

    /// An erase on quit that the launch could not finish was retried by every launch after it,
    /// over copies made in between. It is tried once, and the user is told how to finish it.
    #[test]
    fn an_erase_the_launch_could_not_finish_says_how_to_finish_it() {
        let alert = for_unfinished_erase(&StoreError::Io(std::io::Error::other("database is locked")), Some(Path::new(LOG)));
        assert!(alert.message.contains("(blob io failed: database is locked)"), "{}", alert.message);
        assert!(alert.message.contains("will not try again by itself"), "{}", alert.message);
        assert!(alert.message.contains("“Erase everything now” in the Clear sheet"), "{}", alert.message);
    }

    /// An unreadable `settings.json` used to be read as all-defaults with nothing said. The
    /// alert names the file, where it now is, and why capture is paused — and its button shows
    /// the user's own file, not the log.
    #[test]
    fn an_unreadable_settings_file_says_where_it_went_and_why_capture_is_paused() {
        let problem = Unreadable {
            path: PathBuf::from("/s/settings.json"),
            reason: "trailing comma at line 1 column 40".into(),
            moved_to: Some(PathBuf::from("/s/settings.json.unreadable-2027-01-15T08:00:00Z")),
        };
        let alert = for_settings(&problem);
        assert!(alert.message.contains("/s/settings.json could not be read (trailing comma"), "{}", alert.message);
        assert!(alert.message.contains("kept, unchanged, at /s/settings.json.unreadable-"), "{}", alert.message);
        // Every effect of the safe mode, by name: each is a setting not behaving as chosen.
        for effect in [
            "capture is paused",
            // The final round's L8: sync is off too, now and — once anything changes — at the next launch.
            "sync is off, so nothing is read from or written to the sync folder",
            "sync off until you turn it on in Settings › Sync",
            "no history limit applies",
            "deleted items are kept past their days",
            "“Clear history when Dibs quits” is off",
            "the login item is left as it is",
            "cut short is finished once your settings are back",
            "every other setting is at its default",
            "starts a new settings file holding what you change",
            "the values that keep the next launch from removing anything",
            "rename it settings.json",
        ] {
            assert!(alert.message.contains(effect), "{effect}: {}", alert.message);
        }
        assert_eq!(alert.reveal, problem.moved_to);

        let stuck = for_settings(&Unreadable { moved_to: None, ..problem });
        assert!(stuck.message.contains("will not save any change to it"), "{}", stuck.message);
        assert!(stuck.message.contains("last until Dibs quits"), "{}", stuck.message);
        assert_eq!(stuck.reveal.as_deref(), Some(Path::new("/s/settings.json")));
    }

    fn held_10_days(store: &Store) -> String {
        let id = crate::store::clips::new_id();
        store
            .conn()
            .execute(
                "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, deleted_at)
                 VALUES (?1, 'text', ?1, 'deleted, kept for a month', '2020-01-01T00:00:00Z',
                         '2020-01-01T00:00:00Z', ?2)",
                rusqlite::params![id, crate::store::clips::iso8601(std::time::SystemTime::now() - std::time::Duration::from_secs(10 * 86_400))],
            )
            .unwrap();
        id
    }

    fn rows(store: &Store) -> i64 {
        store.conn().query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).unwrap()
    }

    /// The safe mode stands every destructive path down. The delete window fell to its 7-day
    /// default and the purge's first tick, at launch, erased a clip the user keeps for a month;
    /// a 2 GiB budget evicted on a guess; and a cut-short erase was finished over whatever was
    /// there. All three wait for settings that can be read.
    #[test]
    fn while_settings_cannot_be_read_nothing_is_purged_evicted_or_finished() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), br#"{"clipboard.keepDeletedForDays": 30,}"#).unwrap();
        let settings = Settings::load(dir.path());
        assert!(settings.unreadable().is_some(), "the premise");
        let store = Store::open(&dir.path().join("dibs.db")).unwrap();
        held_10_days(&store);
        std::fs::write(dir.path().join(crate::store::trash::FORGET_PENDING), "2099-01-01T00:00:00Z\n").unwrap();

        let purged = crate::store::trash::purge_trash(&store, &settings).unwrap();
        let finished = finish_interrupted_erasures(&store, &settings, None);

        assert!(purged.removed_ids.is_empty(), "a clip kept for 30 days was erased at 7");
        assert_eq!(finished, None);
        assert_eq!(rows(&store), 1);
        assert!(dir.path().join(crate::store::trash::FORGET_PENDING).exists(), "it waits, not drops");
        assert_eq!(crate::store::clips::EvictionPolicy::from_settings(&settings), crate::store::clips::EvictionPolicy::UNLIMITED);

        // With settings that read, the same launch finishes the erase the quit asked for.
        let readable = tempfile::tempdir().unwrap();
        let settings = Settings::load(readable.path());
        assert_eq!(finish_interrupted_erasures(&store, &settings, None), None);
        assert_eq!(rows(&store), 0, "the finish is the ordinary launch's");
    }

    /// The sweep is the one piece of launch housekeeping the safe mode's rule had not met: it came
    /// with stab-fix-capture, and moved a crash's orphans out of the history (and deleted a week's
    /// worth it had moved before) under an alert saying nothing is removed. It waits now, and an
    /// ordinary launch still sweeps.
    #[test]
    fn while_settings_cannot_be_read_the_orphaned_blob_sweep_waits_too() {
        let _capture_turns = crate::self_write::share_capture_turns();
        use crate::platform::fake::{FakeClipboard, FakeFocusedApp};
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(Store::open(&dir.path().join("dibs.db")).unwrap());
        let readable = Settings::load(dir.path());
        // A clip with a file of its own, so the sweep has a history that names its files.
        let clipboard = FakeClipboard::new();
        clipboard.set_text(&"a copy too large to keep inline ".repeat(4_000));
        let app = FakeFocusedApp::with_app("com.example.editor", "Editor");
        crate::capture::capture_once(&clipboard, &app, &store, &readable, dir.path()).unwrap();
        let orphan = crate::store::clips::blob_dir_for(dir.path(), "01923000-0000-7000-8000-000000000000")
            .join("0-public-png.bin");
        std::fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        std::fs::write(&orphan, b"left by a crash").unwrap();
        let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options().write(true).open(&orphan).unwrap().set_modified(an_hour_ago).unwrap();

        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("settings.json"), b"{\"clipboard.keepDeletedForDays\": 30,}").unwrap();
        let unreadable = Settings::load(elsewhere.path());
        assert!(unreadable.unreadable().is_some(), "the premise");

        assert!(sweep_orphaned_blobs(&store, &unreadable, dir.path()).is_none());
        assert!(orphan.exists(), "the safe mode's launch took a file out of the history");

        sweep_orphaned_blobs(&store, &readable, dir.path()).expect("an ordinary launch sweeps").join().unwrap();
        assert!(!orphan.exists(), "the control: the orphan is one the sweep takes");
        assert!(dir.path().join(crate::store::clips::ORPHANS_DIR).is_dir());
    }

    /// The regression itself: `setup` handed both failures to Tauri with `?`, which Tauri turns
    /// into a panic. Read from the source, as `tests/architecture.rs` reads it, because the
    /// effect is a process exit no unit test can survive. 0.5.1's rename of the history, a third
    /// step that can stop the launch, is held to the same.
    #[test]
    fn setup_never_hands_a_failure_to_open_the_history_to_tauri() {
        let lib = include_str!("lib.rs");
        assert!(!lib.contains("open_or_recover(&history)?"), "the `?` is back");
        assert!(!lib.contains("private_files::create_dir_all(&config_dir)?"), "the `?` is back");
        assert!(!lib.contains("bridge_0_5_0::PATIENCE)?"), "the `?` is back");
        assert!(lib.contains("startup::refuse(startup::for_database("), "the store's failure has no alert");
        assert!(lib.contains("startup::refuse(startup::for_config_dir("), "the folder's failure has no alert");
        assert!(lib.contains("Err(alert) => startup::refuse(alert)"), "the rename's failure has no alert");
    }
}
