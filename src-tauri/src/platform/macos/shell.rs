//! The shell's reads of the Mac, its notification and its enable dialog — macOS only, behind
//! `shell::cwd::CwdProbe`, `shell::Notifier`, `shell::Confirmer` and `Deps::installed`.
//!
//! - **The frontmost app** — `NSWorkspace.frontmostApplication`, its bundle id and pid. Dibs's
//!   panel does not activate, so this is the app the user came from.
//! - **Finder's front window** — AppleScript through `/usr/bin/osascript`, which is what asks for
//!   Automation permission the first time, and only when Finder was the app the user came from.
//!   That is the shell's chip (`MacCwdProbe`), which the user turned the shell on to have. `~`'s
//!   "where you just were" asks through [`MacPlacesProbe`], which asks Finder only when Dibs may
//!   already automate it — checked with `AEDeterminePermissionToAutomateTarget` and
//!   `askUserIfNeeded` false, which never prompts — so typing `~` never raises the Automation
//!   prompt (behind the panel, where no one can answer it).
//! - **A terminal's shell's folder** — no permission at all: every process is listed
//!   (`proc_listallpids`), the shells descending from the terminal are found by walking parent
//!   pids (`PROC_PIDTBSDINFO`), and the newest one's current directory is read with
//!   `proc_pidinfo(PROC_PIDVNODEPATHINFO)` — directly, because libproc's `pidcwd` wrapper always
//!   errors on macOS. iTerm2 runs its shells under `iTermServer-*`, which iTerm2 does not parent,
//!   so for it those servers count as the terminal. "The newest shell" is a heuristic for "the
//!   tab in front" — the chip shows the folder, and `!cd` changes it.
//! - **A notification** — `display notification` through `osascript`, so no new framework
//!   binding. It is attributed to Script Editor on recent macOS; a `UNUserNotificationCenter`
//!   bridge would fix that and is not here yet. It never carries the command (`shell::notification`).
//! - **Is a terminal installed** — `-[NSWorkspace URLForApplicationWithBundleIdentifier:]`, by
//!   bundle id, so an app that merely calls itself "Ghostty" is not taken for it.
//! - **The enable dialog** is not here any more: an `osascript` alert opened behind the panel, so
//!   it is an in-process `NSAlert` above it now (`alert.rs`, `platform::in_front`).
//!
//! **Compiled only on a Mac.** Checked against `libc` 0.2.189's `apple/mod.rs` (`proc_bsdinfo`,
//! `proc_vnodepathinfo` with `vip_path: [[c_char; 32]; 32]`, `PROC_PIDTBSDINFO = 3`,
//! `PROC_PIDVNODEPATHINFO = 9`, `proc_listallpids`) and `objc2-app-kit` 0.3.2's
//! `NSRunningApplication::processIdentifier -> libc::pid_t` and
//! `NSWorkspace::URLForApplicationWithBundleIdentifier(&self, &NSString) -> Option<Retained<NSURL>>`
//! (not feature-gated; `NSURL` is on in `objc2-foundation`'s features).

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::shell::cwd::CwdProbe;

/// How long Finder may take to answer — long enough for the Automation prompt the first time.
const FINDER_TIMEOUT: Duration = Duration::from_secs(15);
/// How long Finder may take to answer `~`, which never waits on a prompt: a busy Finder is no
/// "where you just were", rather than a field that stops.
const FINDER_PLACES_TIMEOUT: Duration = Duration::from_secs(2);

/// Process names that are shells.
const SHELLS: &[&str] = &["zsh", "bash", "fish", "sh", "dash", "ksh", "tcsh", "csh", "nu", "xonsh", "elvish"];

pub struct MacCwdProbe;

impl CwdProbe for MacCwdProbe {
    fn frontmost_bundle(&self) -> Option<String> {
        frontmost().map(|(_, bundle)| bundle)
    }

    fn finder_folder(&self) -> Option<PathBuf> {
        finder_front_window(FINDER_TIMEOUT)
    }

    fn terminal_cwd(&self, bundle: &str) -> Option<PathBuf> {
        let (pid, front) = frontmost()?;
        if front != bundle || pid <= 0 {
            return None;
        }
        newest_shell_cwd(pid, bundle == "com.googlecode.iterm2")
    }
}

/// "Where you just were" for `~` (`files::Files::with_probe`): the shell's probe, except that
/// Finder is asked only when Dibs may already automate it ([`finder_automation_granted`]). The
/// grant is the shell's to ask for, when the user turns it on; `~` only uses it.
pub struct MacPlacesProbe;

impl CwdProbe for MacPlacesProbe {
    fn frontmost_bundle(&self) -> Option<String> {
        MacCwdProbe.frontmost_bundle()
    }

    fn finder_folder(&self) -> Option<PathBuf> {
        if !finder_automation_granted() {
            return None;
        }
        finder_front_window(FINDER_PLACES_TIMEOUT)
    }

    fn terminal_cwd(&self, bundle: &str) -> Option<PathBuf> {
        MacCwdProbe.terminal_cwd(bundle)
    }
}

/// The folder of Finder's front window, by AppleScript, waiting at most `timeout`.
fn finder_front_window(timeout: Duration) -> Option<PathBuf> {
    let script = "tell application id \"com.apple.finder\"\n\
                  if (count of Finder windows) is 0 then return \"\"\n\
                  return POSIX path of (target of front Finder window as alias)\n\
                  end tell";
    let out = run_with_timeout(Command::new("/usr/bin/osascript").arg("-e").arg(script), timeout)?;
    let path = out.trim_end_matches('\n');
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// An Apple Event address, as `AECreateDesc` makes one (`AEDataModel.h`): a type code and an
/// opaque handle.
#[repr(C)]
struct AeDesc {
    descriptor_type: u32,
    data_handle: *mut std::ffi::c_void,
}

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn AECreateDesc(type_code: u32, data: *const std::ffi::c_void, size: isize, result: *mut AeDesc) -> i16;
    fn AEDisposeDesc(desc: *mut AeDesc) -> i16;
    fn AEDeterminePermissionToAutomateTarget(target: *const AeDesc, event_class: u32, event_id: u32, ask_user_if_needed: u8) -> i32;
}

/// `typeApplicationBundleID`, `'bund'`.
const TYPE_APPLICATION_BUNDLE_ID: u32 = u32::from_be_bytes(*b"bund");
/// `typeWildCard`, `'****'`: any event class, any event.
const TYPE_WILD_CARD: u32 = u32::from_be_bytes(*b"****");

/// Whether an answer from `AEDeterminePermissionToAutomateTarget` is a yes: `noErr`. Not yet asked
/// (`errAEEventWouldRequireUserConsent`, -1744), refused (`errAEEventNotPermitted`, -1743) and
/// Finder not running (`procNotFound`, -600) are all no.
fn granted(status: i32) -> bool {
    status == 0
}

/// Whether Dibs may send Finder Apple Events now — asked **without ever prompting**
/// (`askUserIfNeeded` false), so it answers at once and shows nothing.
pub fn finder_automation_granted() -> bool {
    let bundle = b"com.apple.finder";
    let mut target = AeDesc { descriptor_type: 0, data_handle: std::ptr::null_mut() };
    // SAFETY: `bundle` outlives the call, `size` is its length, and `target` is written by
    // `AECreateDesc` and disposed of below, once.
    let made = unsafe { AECreateDesc(TYPE_APPLICATION_BUNDLE_ID, bundle.as_ptr().cast(), bundle.len() as isize, &mut target) };
    if made != 0 {
        return false;
    }
    // SAFETY: `target` is the descriptor `AECreateDesc` just made; `0` is `false`: never ask.
    let status = unsafe { AEDeterminePermissionToAutomateTarget(&target, TYPE_WILD_CARD, TYPE_WILD_CARD, 0) };
    // SAFETY: disposed of once, after its last use.
    unsafe { AEDisposeDesc(&mut target) };
    granted(status)
}

/// The frontmost application's pid and bundle id.
fn frontmost() -> Option<(i32, String)> {
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSWorkspace;
    autoreleasepool(|_| {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        let bundle = app.bundleIdentifier()?.to_string();
        Some((app.processIdentifier(), bundle))
    })
}

/// One process, as much as the cwd search needs.
struct Proc {
    ppid: i32,
    name: String,
    started: u64,
}

fn bsd_info(pid: i32) -> Option<Proc> {
    // SAFETY: an all-zero `proc_bsdinfo` is a valid value for the call to overwrite.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is `size` bytes, as `PROC_PIDTBSDINFO` asks.
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size) };
    if got != size || info.pbi_status == libc::SZOMB {
        return None;
    }
    let name = c_chars(&info.pbi_comm);
    Some(Proc {
        ppid: info.pbi_ppid as i32,
        name,
        started: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
    })
}

fn cwd_of(pid: i32) -> Option<PathBuf> {
    // SAFETY: an all-zero `proc_vnodepathinfo` is a valid value for the call to overwrite.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: `info` is `size` bytes, as `PROC_PIDVNODEPATHINFO` asks.
    let got = unsafe {
        libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&mut info as *mut libc::proc_vnodepathinfo).cast(), size)
    };
    if got != size {
        return None;
    }
    // `vip_path` is `[[c_char; 32]; 32]` — MAXPATHLEN bytes.
    let path = c_chars(info.pvi_cdir.vip_path.as_flattened());
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// A fixed-size C string field, up to its first NUL or its end — never past it, because a name of
/// exactly `MAXCOMLEN` characters has no NUL.
fn c_chars(chars: &[libc::c_char]) -> String {
    let bytes: Vec<u8> = chars.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn all_pids() -> Vec<i32> {
    // SAFETY: a null buffer asks for the count.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Vec::new();
    }
    let mut pids = vec![0i32; count as usize + 64];
    let bytes = (pids.len() * std::mem::size_of::<i32>()) as libc::c_int;
    // SAFETY: `pids` is `bytes` long.
    let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if got <= 0 {
        return Vec::new();
    }
    pids.truncate(got as usize);
    pids.retain(|p| *p > 0);
    pids
}

/// The current folder of the newest shell under `terminal` (or under an `iTermServer`).
fn newest_shell_cwd(terminal: i32, iterm: bool) -> Option<PathBuf> {
    let procs: HashMap<i32, Proc> = all_pids().into_iter().filter_map(|pid| bsd_info(pid).map(|p| (pid, p))).collect();
    let under_terminal = |mut pid: i32| -> bool {
        for _ in 0..64 {
            let Some(p) = procs.get(&pid) else { return false };
            if pid == terminal || (iterm && p.name.starts_with("iTermServer")) {
                return true;
            }
            if p.ppid <= 1 || p.ppid == pid {
                return false;
            }
            pid = p.ppid;
        }
        false
    };
    procs
        .iter()
        .filter(|(pid, p)| SHELLS.contains(&p.name.trim_start_matches('-')) && **pid != terminal && under_terminal(**pid))
        .max_by_key(|(_, p)| p.started)
        .and_then(|(pid, _)| cwd_of(*pid))
}

/// A command's stdout, or `None` if it failed or ran past `timeout` (then it is killed and reaped).
fn run_with_timeout(cmd: &mut Command, timeout: Duration) -> Option<String> {
    use std::io::Read;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                child.stdout.take()?.read_to_string(&mut out).ok()?;
                return status.success().then_some(out);
            }
            Ok(None) if started.elapsed() < timeout => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// `display notification`, from `osascript`, with the title and body passed as arguments rather
/// than spliced into the script, so a quote in a command cannot end the string.
pub struct MacNotifier;

impl crate::shell::Notifier for MacNotifier {
    fn notify(&self, title: &str, body: &str) {
        let spawned = Command::new("/usr/bin/osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
                title,
                body,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(mut child) => {
                let _ = std::thread::Builder::new().name("dibs-shell-notify".into()).spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(e) => tracing::debug!("shell: the notification could not be shown: {e}"),
        }
    }
}

/// Whether an app with this bundle id is installed, as LaunchServices knows it.
pub fn app_installed(bundle: &str) -> bool {
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;
    autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle))
            .is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_yes_is_a_grant() {
        assert!(granted(0));
        for no in [-1744, -1743, -600, 1] {
            assert!(!granted(no), "{no}");
        }
        assert_eq!(TYPE_APPLICATION_BUNDLE_ID, 0x6275_6e64);
        assert_eq!(TYPE_WILD_CARD, 0x2a2a_2a2a);
    }

    /// I7 of the 0.3.0 hunt: asked of the real Apple Event manager, the question answers — whatever
    /// this test's process may do — and shows nothing: no Automation prompt comes up, because it is
    /// asked never to. Run it and watch the screen (`--ignored`); the panel's `~` asks it the same way.
    #[test]
    #[ignore = "asks the Mac's Apple Event manager about Finder; run it and see that no prompt appears"]
    fn whether_finder_may_be_automated_is_asked_without_a_prompt() {
        let answer = finder_automation_granted();
        eprintln!("Finder automation granted to this process: {answer}");
        // A second ask answers the same, at once: nothing was waiting on a person.
        assert_eq!(finder_automation_granted(), answer);
    }
}
