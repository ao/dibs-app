//! Updates: check on launch and then daily, offer the update, install it on the user's click.
//!
//! ## Why this module exists, and why it is mostly decisions
//!
//! Testers install Dibs once (`scripts/install.sh`, or the Homebrew cask) and every fix after
//! that has to reach them without a second install — that is the whole of the brief this answers,
//! and `docs/distribution.md` is the outside view of it.
//!
//! Every hard part here is a *judgement*, not a call, so the judgements are pure functions with
//! their own tests and the effectful shell (`macos.rs`) is thin over them, which is the shape
//! `platform/geometry.rs` and `store/latch.rs` already have:
//!
//! - [`is_automatic_check_due`] — when to ask, by **wall clock**. A 24-hour `tokio::time::sleep`
//!   is measured on `mach_absolute_time`, which stops while a Mac sleeps, so on a laptop that is
//!   closed every night "daily" would quietly become "every few days".
//! - [`install_blocker_for`] — whether this copy can replace itself at all. A `tauri dev` build
//!   runs `target/debug/dibs`, and the plugin derives the directory it replaces from the
//!   executable's parent: offering "Restart to update" there would rename `target/debug` away and
//!   delete it. AGENTS.md §1.1 — a control that cannot work must not be drawn — and here the
//!   control that "cannot work" would also destroy a build directory. Every development build —
//!   the debug profile, or a bundle under `target/…/bundle/` — is blocked outright and never
//!   checks on its own: the user's daily copy is `dev-bundle.sh`'s `tauri build --debug`, a
//!   real `.app` signed by the release identity, which nothing else would stop from updating.
//! - [`CheckFailure`] / [`InstallFailure`] — what went wrong, as a value the surface can turn into
//!   one truthful sentence. The plugin's own errors are strings for a log.
//!
//! ## Never an error storm
//!
//! An unreachable server, a 404 (the hosting repository does not exist yet, so *every* check
//! today ends in one) and a bad signature are all recorded as [`LastCheck`] and nothing else: no
//! toast, no banner, no retry loop. The only place a failed *check* is visible is one line in
//! About, because the user did not ask for it and cannot act on it. A failed *install* is
//! different — the user clicked, so it reaches the banner they clicked on.
//!
//! ## What is sent
//!
//! One `GET` of `latest.json` from the endpoint in `tauri.conf.json`, with the plugin's own
//! `User-Agent` (`tauri-plugin-updater/2.12.0` — the plugin's version, not Dibs's) and
//! `Accept: application/json`. Only when that answer was not a 2xx, a second `GET` of the same
//! URL with the same two headers, for its status code alone ([`endpoint_status`]): the plugin
//! drops it, and a 503 must not wait as long as a 404. The endpoint carries no `{{current_version}}` or `{{target}}`
//! template, so nothing about this Mac or this copy is in the request; the server sees an IP
//! address, as it would for any download. `updates.checkAutomatically` turns the automatic
//! half off, and its tooltip says this paragraph in one sentence.

#[cfg(target_os = "macos")]
pub mod macos;

use crate::settings::Settings;
use serde::Serialize;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use ts_rs::TS;

/// The schema key that turns automatic checks off (`settings/schema.rs`).
pub const AUTO_CHECK_KEY: &str = "updates.checkAutomatically";

/// Whether automatic checks are on for a user who never touched the switch. The schema entry
/// reads this, so the decision — still being put to the user — is this one line.
pub const AUTO_CHECK_DEFAULT: bool = true;

/// Which profile this process was compiled in.
///
/// A parameter to [`install_blocker_for`] rather than a `cfg!` inside it, so a test — always a
/// debug build — can ask about a release. [`BuildProfile::CURRENT`] is the one `cfg!`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildProfile {
    /// `debug_assertions` on: `tauri dev`, and `scripts/dev-bundle.sh`'s `tauri build --debug`,
    /// which is the copy the user runs every day.
    Debug,
    Release,
}

impl BuildProfile {
    pub const CURRENT: Self = if cfg!(debug_assertions) { Self::Debug } else { Self::Release };
}

/// How long after launch the first automatic check waits.
///
/// Not zero: at login the network is often still coming up, and a check fired in the first
/// second would fail for that reason alone and then wait an hour to try again. Thirty seconds
/// is also the figure the nearest competitor measured its way to (parity checklist row 384).
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);

/// How often the scheduler wakes to ask [`is_automatic_check_due`]. The *interval* is decided
/// by wall clock; this only bounds how late a due check can be noticed.
pub const SCHEDULER_TICK: Duration = Duration::from_secs(10 * 60);

/// "Daily": the interval after a check that reached the server, whatever it answered.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// The interval after a check that could not reach the server at all: 7,200 s, DIBS-384
/// criterion 3, and the nearest competitor's figure (parity checklist row 384).
///
/// Shorter than a day because "offline when the app launched" is the common cause and a laptop
/// is usually back online within the hour; longer than minutes because this must never become a
/// loop a user could notice. A 404 is **not** in this class: a server that answered "nothing
/// here" will answer the same thing in two hours.
pub const RETRY_AFTER_UNREACHABLE: Duration = Duration::from_secs(2 * 60 * 60);

/// Why a check produced no answer. The surface owns the sentence for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum CheckFailure {
    /// No connection, DNS, TLS or a timeout: the request never got an HTTP answer — or got one
    /// that was not the server's to give: a captive portal's sign-in page where JSON should be,
    /// a 5xx, a 429 ([`check_failure_of`], [`check_failure_for_status`]). Each of those is over
    /// in hours, and waiting a day for it is what they used to cost.
    Unreachable,
    /// The server answered, but not with a release — today, the 404 every check gets because
    /// the hosting repository has not been created.
    NoRelease,
    /// An answer arrived and could not be read as a release for this Mac.
    BadResponse,
    /// This build's own updater configuration is unusable (no endpoint, a bad URL, no key).
    Misconfigured,
}

/// What a tauri-plugin-updater error from a check means for the About line and the next check.
/// Exhaustive over the variants a macOS check can produce; the enum is `#[non_exhaustive]`, so
/// anything new lands in `BadResponse` with its own message as the detail rather than being
/// called a network failure it may not be.
///
/// Here rather than in `macos.rs` so it compiles, and is tested, wherever the crate does.
pub fn check_failure_of(error: &tauri_plugin_updater::Error) -> CheckFailure {
    use tauri_plugin_updater::Error as UpdaterError;
    match error {
        // A body that is not JSON at all did not come from the feed — GitHub serves `latest.json`
        // as the file release.sh wrote — so something on the way answered for it: a captive
        // portal's sign-in page, a proxy's error page. It used to count as an answer and wait a
        // day; the network it says is broken is usually fixed within the hour. JSON that is not a
        // release (`Serialization`) is the server's own answer, and still `BadResponse`.
        UpdaterError::Reqwest(e) if e.is_decode() => CheckFailure::Unreachable,
        UpdaterError::Reqwest(_) | UpdaterError::Network(_) | UpdaterError::Io(_) => {
            CheckFailure::Unreachable
        }
        // Every non-2xx status, 404 included: the plugin logs the status and returns this. The
        // shell asks for the status itself and refines it ([`check_failure_for_status`]).
        UpdaterError::ReleaseNotFound => CheckFailure::NoRelease,
        UpdaterError::EmptyEndpoints
        | UpdaterError::UrlParse(_)
        | UpdaterError::InsecureTransportProtocol
        | UpdaterError::UnsupportedArch
        | UpdaterError::UnsupportedOs
        | UpdaterError::FailedToDetermineExtractPath => CheckFailure::Misconfigured,
        _ => CheckFailure::BadResponse,
    }
}

/// What the endpoint's status code means, once the plugin has said only "not a release":
/// `None` is no answer at all.
///
/// Only a 4xx is an answer worth a day's wait — a 404 above all, "nothing published", which is
/// the same answer in two hours. A 5xx is GitHub having a bad hour, a 408 or a 429 is the
/// network or a rate limit, and a 2xx means the endpoint answered properly this time, so what
/// failed a moment ago was transient: all of them are retried in two hours
/// ([`RETRY_AFTER_UNREACHABLE`]), never in minutes.
pub fn check_failure_for_status(status: Option<u16>) -> CheckFailure {
    match status {
        Some(408 | 429) | Some(500..=599) | Some(200..=299) | None => CheckFailure::Unreachable,
        Some(_) => CheckFailure::NoRelease,
    }
}

/// tauri-plugin-updater's own `User-Agent`: `concat!(env!("CARGO_PKG_NAME"), "/",
/// env!("CARGO_PKG_VERSION"))`, private in its `updater.rs`, so spelled here and pinned to
/// `Cargo.lock` by a test. The plugin's version, not Dibs's: the second request says no more
/// about this Mac than the first.
pub const PLUGIN_USER_AGENT: &str = "tauri-plugin-updater/2.12.0";

/// How many redirects [`endpoint_status`] follows: GitHub's `latest` takes two, and the feed of a
/// copy from before 0.5.0 starts at the old repository's name, which GitHub
/// redirects to the new one first (design §5.1): about four hops, with room to spare.
const MAX_PROBE_REDIRECTS: usize = 8;

/// The status code of `endpoint`, asked once more the way the plugin asks — a `GET` with its
/// `User-Agent` and `Accept: application/json`, nothing else — because the plugin logs the
/// status of a non-2xx and drops it, and a 503 must not wait as long as a 404.
///
/// Through `ai::transport` (`HttpTransport`), the one adapter Dibs's own code reaches the
/// network by: not a `/usr/bin/curl`, which read the user's `~/.curlrc` (headers, credentials, a
/// proxy, `-k`) into a request to github.com and sent its own `curl/8.x`, which narrows the
/// macOS version. The transport refuses redirects, so they are followed here, over HTTPS alone:
/// a captive portal's redirect to plain HTTP is no answer (`None`), which is what it is.
pub async fn endpoint_status(
    transport: &dyn crate::ai::provider::HttpTransport,
    endpoint: &str,
) -> Option<u16> {
    use crate::ai::provider::{HeaderValue, HttpMethod, HttpRequestSpec};
    let mut url = tauri::Url::parse(endpoint).ok()?;
    for _ in 0..=MAX_PROBE_REDIRECTS {
        if url.scheme() != "https" {
            return None;
        }
        let response = transport
            .send_http_request(HttpRequestSpec {
                method: HttpMethod::Get,
                url: url.to_string(),
                headers: vec![
                    ("User-Agent".into(), HeaderValue::Plain(PLUGIN_USER_AGENT.into())),
                    ("Accept".into(), HeaderValue::Plain("application/json".into())),
                ],
                body: None,
            })
            .await
            .ok()?;
        if !(300..400).contains(&response.status) {
            return Some(response.status);
        }
        let location = response.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("location"))?;
        url = url.join(&location.1).ok()?;
    }
    None
}

/// Why an install did not happen. The surface owns the sentence for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum InstallFailure {
    /// The download did not complete.
    Download,
    /// The download is not signed by the update key this copy trusts.
    Signature,
    /// The new app is not code-signed by the same identity as this one. Installing it would
    /// silently cost the user their Accessibility grant — macOS grants it per signature — so
    /// paste-back would stop working with nothing on screen to say why.
    WrongSigner,
    /// The new app could not be moved into place.
    Install,
    /// It installed, but the handover to it could not be started (`instance::hand_over`).
    Relaunch,
    /// This copy cannot replace itself; see [`InstallBlocker`].
    NotInstallable,
    /// Dibs is already restarting into another build (`instance::is_handing_over`), so
    /// nothing was downloaded: the handover under way owns the exit.
    AlreadyRestarting,
    /// The app inside the download is not the version that was offered, or is not newer than
    /// this one ([`check_unpacked_version`]), so it was not installed.
    WrongVersion,
}

/// Why this running copy cannot replace itself. Decided once, at launch
/// ([`install_blocker_for`], then [`can_replace`]), from the build profile, the executable's
/// path, whether its volume is mounted read-only and whether this account may write there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum InstallBlocker {
    /// A build made from source: compiled in the debug profile, or running from a Cargo
    /// `target/…/bundle/` directory. It never checks on its own and is never offered Restart —
    /// the user's daily copy is one, and updating it would replace their own build with a
    /// release (it is signed by the same identity, so nothing else would stop it).
    DevelopmentBuild,
    /// Not running from inside an `.app` — a bare release binary.
    NotABundle,
    /// macOS is running a quarantined copy from a randomised read-only path.
    Translocated,
    /// The bundle's volume is mounted read-only — the disk image, almost always.
    ReadOnlyVolume,
    /// The previous version, running from the copy an update moved aside, because the update
    /// did not start and the handover's waiter brought this one back. An update installed here
    /// would land in that hidden copy, not in Applications; reinstalling is the fix.
    PreviousVersionCopy,
    /// Writable, but not the volume the temporary folder is on — an external drive. The swap
    /// goes through `std::env::temp_dir()` ([`swap_in`]), so it would fail cross-device after
    /// the whole download (see [`BundleVolume`]).
    OtherVolume,
    /// This account cannot write the folder the bundle is in, or the bundle itself
    /// ([`can_replace`]) — `/Applications`, for a user who is not an administrator, or a copy
    /// another account installed. The swap's renames would be refused with `EACCES` after the
    /// whole download, every time.
    NotWritable,
}

/// Where the bundle sits, as far as the swap is concerned.
///
/// [`swap_in`] renames the verified new copy out of a scratch directory under
/// `std::env::temp_dir()`, and the running `.app` aside — beside the history, or under
/// `temp_dir()` ([`previous_root_for`]). A rename cannot cross volumes, so the swap works only for
/// a bundle on the temporary folder's volume — the startup disk's Data volume, where
/// /Applications and ~/Applications are. (The
/// plugin's own `install`, which this replaced, renamed through `temp_dir()` too, and fell back
/// only on a permission error.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleVolume {
    SameAsTemporary,
    /// Mounted read-only: the disk image, almost always.
    ReadOnly,
    /// Writable, on another volume: an external drive.
    Elsewhere,
}

/// [`BundleVolume`] from the two mount points `df -P` reported and whether the bundle's is
/// read-only. Read-only wins (the disk image is also elsewhere, and "read-only" is the truer
/// sentence). Either mount point unknown fails towards installable: the install then fails at
/// the swap with "nothing was changed" on the banner, rather than a working copy losing its
/// button to a probe that broke.
pub fn classify_volume(bundle_mount: Option<&str>, temp_mount: Option<&str>, read_only: bool) -> BundleVolume {
    if read_only {
        return BundleVolume::ReadOnly;
    }
    match (bundle_mount, temp_mount) {
        (Some(bundle), Some(temp)) if bundle != temp => BundleVolume::Elsewhere,
        _ => BundleVolume::SameAsTemporary,
    }
}

/// An update the server offered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct Offer {
    /// The version on offer, e.g. `0.2.0`.
    pub version: String,
    /// The release notes `latest.json` carried, if any. Shown verbatim, never rendered as HTML.
    pub notes: Option<String>,
}

/// What the most recent finished check concluded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum CheckResult {
    UpToDate,
    Found,
    Failed {
        failure: CheckFailure,
        /// The underlying error, for the About line's second sentence and for a bug report.
        /// Never a secret: it is an HTTP status or an I/O message about a public URL.
        detail: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct LastCheck {
    /// Milliseconds since the Unix epoch. The surface formats it in the user's locale.
    #[ts(type = "number")]
    pub at_ms: u64,
    pub result: CheckResult,
}

/// Where an install is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "state", rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum InstallPhase {
    Idle,
    Downloading {
        /// `None` when the server sent no `Content-Length`.
        percent: Option<u8>,
    },
    Installing,
    /// Installed; the process is handing over to it (`instance::hand_over`), which stops
    /// capture, passes the baseline and starts the new version once this one has exited.
    Restarting,
    Failed {
        failure: InstallFailure,
        detail: String,
        /// Whether the running copy's bundle is still where it was. True for every failure
        /// before the swap, which is all of them in practice — and the banner only says
        /// "nothing was changed" when this says so, rather than assuming it.
        intact: bool,
    },
}

/// Everything About and the hub's banner need, in one value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct UpdateStatus {
    /// The running version — `Cargo.toml`'s, the only place a version is written.
    pub current_version: String,
    /// `updates.checkAutomatically`, read when this status was built.
    pub automatic: bool,
    /// A check is in flight.
    pub checking: bool,
    pub last_check: Option<LastCheck>,
    /// The newest update any check this session has found. Kept when a later check fails, so
    /// a laptop going offline does not take the offer off the screen.
    pub available: Option<Offer>,
    pub install: InstallPhase,
    /// The version an install this session put on disk, which is not the one running until
    /// the app restarts into it. Kept apart from [`Self::available`] because a check after a
    /// relaunch failure replaces the offer: with 0.2.0 on disk and 0.2.1 found, "0.2.1 is
    /// installed" was the sentence About drew.
    pub installed: Option<String>,
    /// Set when this copy cannot replace itself, so no surface draws a Restart button for it.
    pub install_blocker: Option<InstallBlocker>,
    /// The user chose "Later" for the version on offer. Session-only on purpose: a reminder at
    /// the next launch is the user still being in control, not nagging.
    pub dismissed: bool,
}

/// Whether the scheduler should check now.
///
/// Wall clock, and the reason is the module header's first bullet. A clock that has moved
/// *backwards* past the last attempt makes `duration_since` fail; that counts as due, so one
/// check runs and records a fresh attempt at the new "now" — one request, not a loop.
pub fn is_automatic_check_due(enabled: bool, last: Option<&LastCheck>, now: SystemTime) -> bool {
    if !enabled {
        return false;
    }
    let Some(last) = last else {
        return true;
    };
    let wait = match last.result {
        CheckResult::Failed {
            failure: CheckFailure::Unreachable,
            ..
        } => RETRY_AFTER_UNREACHABLE,
        _ => CHECK_INTERVAL,
    };
    // A clock before 1970 is read as 1970, because that is what the check it makes is stamped
    // as (`millis_since_epoch` clamps it) — compared unclamped, "now" stays before the last
    // check however long it waits, so every ten-minute tick was due: 36 requests in six hours
    // of a clock reading 1960, a Mac whose clock battery died (`tests/chaos_time.rs`).
    let now = now.max(UNIX_EPOCH);
    match now.duration_since(UNIX_EPOCH + Duration::from_millis(last.at_ms)) {
        Ok(elapsed) => elapsed >= wait,
        Err(_) => true,
    }
}

/// The `.app` an executable lives in, by shape alone: `X.app/Contents/MacOS/<exe>`.
pub fn bundle_of(executable: &Path) -> Option<PathBuf> {
    let macos_dir = executable.parent()?;
    let contents = macos_dir.parent()?;
    let bundle = contents.parent()?;
    let is_bundle = macos_dir.file_name().is_some_and(|n| n == "MacOS")
        && contents.file_name().is_some_and(|n| n == "Contents")
        && bundle.extension().is_some_and(|e| e == "app");
    is_bundle.then(|| bundle.to_path_buf())
}

/// The `.app` this executable lives in, or why it cannot be replaced.
///
/// `extract_path_from_executable` in tauri-plugin-updater 2.12.0 replaces *the executable's
/// parent's parent's parent* when the path contains `Contents/MacOS`, and the executable's
/// parent otherwise — so for `target/debug/dibs` it would replace `target/debug`. This is the
/// guard in front of that, and in front of three copies that look installable and are not:
/// a development build, a translocated copy, and one on a read-only volume.
///
/// `volume` is a fact about the bundle's volume that only the shell can find out
/// (`macos::bundle_volume`). It replaced "anything under /Volumes is the disk image", which was
/// wrong about why such a copy cannot update, and right only by accident.
pub fn install_blocker_for(
    executable: &Path,
    profile: BuildProfile,
    volume: BundleVolume,
    previous_roots: &[&Path],
) -> Result<PathBuf, InstallBlocker> {
    if profile == BuildProfile::Debug {
        return Err(InstallBlocker::DevelopmentBuild);
    }
    let bundle = bundle_of(executable).ok_or(InstallBlocker::NotABundle)?;
    let components: Vec<Component<'_>> = bundle.components().collect();
    if components.iter().any(|c| c.as_os_str() == "AppTranslocation") {
        return Err(InstallBlocker::Translocated);
    }
    if is_previous_version_copy(executable, previous_roots) {
        return Err(InstallBlocker::PreviousVersionCopy);
    }
    // Cargo's layout, not the word: a `target` directory with a `bundle` directory somewhere
    // below it is where `tauri build` leaves an `.app` (`target/<profile>/bundle/macos/`, or
    // `target/<triple>/<profile>/bundle/macos/`).
    let in_build_output = components
        .iter()
        .position(|c| c.as_os_str() == "target")
        .is_some_and(|at| components[at + 1..].iter().any(|c| c.as_os_str() == "bundle"));
    if in_build_output {
        return Err(InstallBlocker::DevelopmentBuild);
    }
    match volume {
        BundleVolume::ReadOnly => Err(InstallBlocker::ReadOnlyVolume),
        BundleVolume::Elsewhere => Err(InstallBlocker::OtherVolume),
        BundleVolume::SameAsTemporary => Ok(bundle),
    }
}

/// Whether this account may rename `bundle` out of its folder and another into its place —
/// what [`swap_in`] does: write access to the folder (`access(2)` with `W_OK`), and to the bundle
/// itself, because a directory renamed into another folder has its `..` rewritten.
///
/// Asked at launch, so a copy that cannot be replaced is told why with no Restart button
/// ([`InstallBlocker::NotWritable`]). Before this a non-administrator with
/// `/Applications/Dibs.app` was offered Restart, downloaded 17 MB, and failed the first rename
/// with `EACCES` — every day, since the offer came back with every check. `access` asks with the
/// real user id, which for an app is the user's own. A read-only volume answers no too, but is
/// classified first, as the truer sentence ([`BundleVolume::ReadOnly`]).
pub fn can_replace(bundle: &Path) -> bool {
    fn writable(path: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: a NUL-terminated path that outlives the call, which only reads it.
        unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
    }
    bundle.parent().is_some_and(writable) && writable(bundle)
}

/// The mount point in `df -P <path>` output: everything after the capacity column.
///
/// Not "the last word" (a mount point can contain spaces — `/Volumes/Some Installer`) and not "the
/// sixth word" (so can a filesystem name — `map auto_home`). The capacity is the first field
/// that is digits and a `%`, and the mount point is the rest of that line.
pub fn mount_point_in_df_output(output: &str) -> Option<String> {
    let line = output.lines().skip(1).find(|l| !l.trim().is_empty())?;
    let mut rest = line;
    loop {
        let trimmed = rest.trim_start();
        let end = trimmed.find(char::is_whitespace)?;
        let (field, after) = trimmed.split_at(end);
        let is_capacity =
            field.len() > 1 && field.ends_with('%') && field[..field.len() - 1].bytes().all(|b| b.is_ascii_digit());
        if is_capacity {
            let mount = after.trim();
            return (!mount.is_empty()).then(|| mount.to_string());
        }
        rest = after;
    }
}

/// Whether `mount`'s line for exactly `mount_point` lists `read-only`. An unknown mount point is
/// not read-only: this fails towards offering the install, whose own failure is then on the
/// banner with "nothing was changed".
pub fn mount_is_read_only(mount_output: &str, mount_point: &str) -> bool {
    mount_output.lines().any(|line| {
        let Some((_, after_on)) = line.split_once(" on ") else {
            return false;
        };
        let Some(open) = after_on.rfind(" (") else {
            return false;
        };
        let (point, options) = after_on.split_at(open);
        point == mount_point
            && options
                .trim_start_matches(" (")
                .trim_end_matches(')')
                .split(", ")
                .any(|option| option == "read-only")
    })
}

/// A version as semver orders it: the numeric triple, the pre-release identifiers (a release
/// outranks its own pre-releases), then the build metadata. `None` for anything that is not
/// `MAJOR.MINOR.PATCH[-PRE][+BUILD]`, which [`check_unpacked_version`] refuses.
///
/// Hand-written rather than the `semver` crate, which this crate does not depend on — and in the
/// crate's order, build metadata included, because the plugin offers by
/// `release.version > current_version` on `semver::Version`, whose `Ord` breaks a tie on build
/// metadata. Ordered without it, `0.2.0+2` was offered to `0.2.0+1` by the plugin and refused as
/// "not newer" here, every day.
struct SemVer {
    triple: (u64, u64, u64),
    pre: Vec<String>,
    build: Vec<String>,
}

fn semver_key(version: &str) -> Option<SemVer> {
    let version = version.trim().trim_start_matches('v');
    let (version, build) = version.split_once('+').map_or((version, None), |(v, b)| (v, Some(b)));
    let (core, pre) = version.split_once('-').map_or((version, None), |(c, p)| (c, Some(p)));
    let mut numbers = core.split('.').map(|n| {
        (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| n.parse::<u64>().ok()).flatten()
    });
    let triple = (numbers.next()??, numbers.next()??, numbers.next()??);
    if numbers.next().is_some() {
        return None;
    }
    let identifiers = |part: Option<&str>| match part {
        Some(part) if part.is_empty() || part.split('.').any(str::is_empty) => None,
        Some(part) => Some(part.split('.').map(str::to_owned).collect()),
        None => Some(Vec::new()),
    };
    Some(SemVer { triple, pre: identifiers(pre)?, build: identifiers(build)? })
}

/// One dot-separated identifier against another: numeric ones by value (and, between equal
/// values, by length — semver's `0 < 00 < 1`), numeric before alphanumeric, else as text.
fn identifier_cmp(x: &str, y: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match (numeric(x), numeric(y)) {
        (true, true) => {
            let (xv, yv) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
            xv.len().cmp(&yv.len()).then_with(|| xv.cmp(yv)).then_with(|| x.len().cmp(&y.len()))
        }
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => x.cmp(y),
    }
}

fn identifiers_cmp(a: &[String], b: &[String]) -> std::cmp::Ordering {
    a.iter()
        .zip(b)
        .map(|(x, y)| identifier_cmp(x, y))
        .find(|order| order.is_ne())
        .unwrap_or_else(|| a.len().cmp(&b.len()))
}

/// The release a version names: the triple and the pre-release, without the build metadata —
/// which an `.app`'s `CFBundleShortVersionString` need not carry.
fn same_release(a: &SemVer, b: &SemVer) -> bool {
    a.triple == b.triple && a.pre == b.pre
}

/// `semver::Version`'s order: the triple, then the pre-release (none outranks any), then the
/// build metadata.
fn semver_cmp(a: &SemVer, b: &SemVer) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    a.triple
        .cmp(&b.triple)
        .then_with(|| match (a.pre.is_empty(), b.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => identifiers_cmp(&a.pre, &b.pre),
        })
        .then_with(|| identifiers_cmp(&a.build, &b.build))
}

/// Whether the app an update unpacked is the release that was offered, and newer than this one.
///
/// The minisign signature proves who published a tarball, not which release it is: its trusted
/// comment carries no version and `requireSignedVersion` is off, so a feed that paired "9.9.9"
/// with the validly signed 0.1.1 tarball — a mistake in `latest.json`, or a replayed old asset —
/// would have installed 0.1.1 over every newer copy and offered "9.9.9" again every day. So the
/// bundle itself is asked (`CFBundleShortVersionString`, the version Cargo stamped into it) and
/// the install refused unless it is the offered release and the offer is newer than `running`
/// in the plugin's own order — so nothing the plugin offers is refused for a disagreement about
/// ordering, and build metadata, which the bundle's string may drop, is compared on the offer.
pub fn check_unpacked_version(offered: &str, unpacked: Option<&str>, running: &str) -> Result<(), String> {
    let Some(unpacked) = unpacked else {
        return Err("the new app does not say which version it is".into());
    };
    let (Some(offer), Some(found), Some(current)) = (semver_key(offered), semver_key(unpacked), semver_key(running))
    else {
        return Err(format!(
            "could not compare versions: offered {offered}, the download holds {unpacked}, this is {running}"
        ));
    };
    if !same_release(&found, &offer) {
        return Err(format!("{offered} was offered, but the download holds Dibs {unpacked}"));
    }
    if semver_cmp(&offer, &current) != std::cmp::Ordering::Greater {
        return Err(format!("the download holds Dibs {unpacked}, which is not newer than this {running}"));
    }
    Ok(())
}

/// One step of an install, reported while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallStep {
    Downloading { percent: Option<u8> },
    Installing,
}

/// The network-and-disk half, behind a trait so every decision above it is tested without
/// either (AGENTS.md §1.5's shape, for something that is not an AppKit call).
#[async_trait::async_trait]
pub trait UpdateSource: Send + Sync {
    /// Fetch `latest.json` and compare it against the running version.
    async fn check(&self) -> Result<Option<Offer>, (CheckFailure, String)>;

    /// Download, verify and install `version` — the offer the last `check` returned — leaving
    /// the old copy moved aside rather than deleted ([`swap_in`]).
    async fn install(
        &self,
        version: &str,
        progress: &(dyn Fn(InstallStep) + Send + Sync),
    ) -> Result<Swapped, (InstallFailure, String)>;

    /// Whether the running copy's bundle is still on disk where it was launched from.
    fn bundle_intact(&self) -> bool;
}

/// Where an install left the two copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Swapped {
    /// The new version, where the old one was.
    pub bundle: PathBuf,
    /// The old version, moved aside — kept until the new one has taken over.
    pub previous: PathBuf,
}

/// An installed update, ready to hand over to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub version: String,
    pub bundle: PathBuf,
    pub previous: PathBuf,
}

/// The handover an installed update asks for. `instance::hand_over` is the only way Dibs
/// restarts; an update passes [`Purpose::Update`](crate::instance::Purpose::Update) so the
/// alerts say what will work, and the moved-aside copy as the fallback, because the update has
/// just replaced the bundle the waiter would otherwise bring back.
pub fn update_handover<'a>(installed: &'a Installed, reason: &'a str) -> crate::instance::HandOverRequest<'a> {
    crate::instance::HandOverRequest {
        successor: &installed.bundle,
        purpose: crate::instance::Purpose::Update,
        fallback: Some(&installed.previous),
        reason,
    }
}

/// Where the copies an update moved aside are kept when the history is on another volume: one
/// directory each, under the temporary folder — on the same volume as every bundle Dibs will
/// update (`BundleVolume`), so moving the old copy there is a rename, never a copy. The first
/// choice is beside the history ([`PREVIOUS_VERSION_SUBDIR`], [`previous_root_for`]).
pub const PREVIOUS_VERSIONS_DIR: &str = "dibs-previous-version.noindex";

/// Put `new_app` where `target` is, and `target` at `previous` — so the bundle at `target`'s path
/// is always one copy of Dibs or the other, never nothing. `Err` says what happened; the bundle is
/// checked afterwards by `bundle_intact` rather than this being trusted.
///
/// **One atomic exchange first** ([`exchange`]: `renamex_np(RENAME_SWAP)` on macOS, which APFS
/// and HFS+ implement): `target` becomes the new version in one step, and the old one, now in
/// the scratch directory, is then renamed to `previous`. If that rename fails the exchange is
/// made again, back. The swap used to be two renames — the old copy aside, then the new one in —
/// with nothing at all at `/Applications/Dibs.app` between them: a kill or a power loss there
/// left no app, and a login item pointing at nothing. A volume that cannot exchange falls back
/// to those two renames ([`swap_by_renames`]).
///
/// Replaces tauri-plugin-updater's `install`, whose swap renamed the old copy into a temporary
/// directory and deleted it on return, on success *and* on failure: it left no fallback for the
/// handover, and a failure between its two renames left no copy in Applications at all. This
/// also installs the very files the signer check verified, not a second extraction of them.
pub fn swap_in(new_app: &Path, target: &Path, previous: &Path) -> Result<(), String> {
    if let Some(parent) = previous.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("could not make room for the previous version at {}: {e}", parent.display()))?;
    }
    match exchange(new_app, target) {
        Ok(true) => {}
        Ok(false) => return swap_by_renames(new_app, target, previous),
        Err(e) => {
            return Err(format!(
                "could not move the new version into {}: {e}; nothing was changed",
                target.display()
            ))
        }
    }
    // `target` is the new version now, and `new_app` the old one.
    let Err(e) = std::fs::rename(new_app, previous) else {
        return Ok(());
    };
    match exchange(new_app, target) {
        Ok(true) => Err(format!(
            "could not keep the previous version at {}: {e}; the previous version is back",
            previous.display()
        )),
        // The new version is installed and works; only its fallback is lost, and saying the
        // install failed would be the false sentence (`bundle_intact` would call it unchanged).
        // The handover then has no previous version to bring back, which its alert covers.
        Ok(false) | Err(_) => {
            tracing::error!(
                "updates: installed, but could not keep the previous version at {}: {e}; nor put it \
                 back at {}",
                previous.display(),
                target.display()
            );
            Ok(())
        }
    }
}

/// The two-rename swap, for a volume that cannot exchange: `target` aside to `previous`, then
/// `new_app` into its place — undoing the first rename if the second fails.
fn swap_by_renames(new_app: &Path, target: &Path, previous: &Path) -> Result<(), String> {
    std::fs::rename(target, previous).map_err(|e| format!("could not move {} aside: {e}", target.display()))?;
    if let Err(e) = std::fs::rename(new_app, target) {
        return Err(match std::fs::rename(previous, target) {
            Ok(()) => format!(
                "could not move the new version into {}: {e}; the previous version is back",
                target.display()
            ),
            Err(back) => format!(
                "could not move the new version into {}: {e}, nor the previous version back: {back}. It is at {}",
                target.display(),
                previous.display()
            ),
        });
    }
    Ok(())
}

/// Exchange two paths in one atomic step. `Ok(false)` where the volume or the system cannot, and
/// the caller falls back to renames; `Err` for every other refusal — both paths must exist.
///
/// macOS: `renamex_np(RENAME_SWAP)`. Linux has the same operation as `renameat2(RENAME_EXCHANGE)`,
/// which is what lets the logic around it be tested on the Linux builder.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn exchange(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let a = std::ffi::CString::new(a.as_os_str().as_bytes())?;
    let b = std::ffi::CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both are NUL-terminated paths that outlive the call, which only reads them.
    #[cfg(target_os = "macos")]
    let status = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) };
    // SAFETY: as above; `AT_FDCWD` resolves both relative to the working directory, and both
    // are absolute in practice.
    #[cfg(target_os = "linux")]
    let status =
        unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_EXCHANGE) };
    if status == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    // A list, not a pattern: `ENOTSUP` and `EOPNOTSUPP` are one number on Linux and two on macOS.
    let unsupported = [libc::ENOTSUP, libc::EOPNOTSUPP, libc::EINVAL, libc::ENOSYS];
    match error.raw_os_error() {
        Some(code) if unsupported.contains(&code) => Ok(false),
        _ => Err(error),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn exchange(_: &Path, _: &Path) -> std::io::Result<bool> {
    Ok(false)
}

/// How long after launch the copies earlier updates moved aside are forgotten: longer than the
/// waiter could still need one — the predecessor's exit, the successor's report and the grace
/// after it ([`crate::instance`]'s constants) — with a minute to spare.
pub const FORGET_PREVIOUS_AFTER: Duration = Duration::from_secs(2 * 60);

/// Which moved-aside copies may go: none while `keep_all` (this session installed an update,
/// whose copy is the fallback right now, or is handing over, or was itself started as a
/// fallback), and never the one `running_exe` lives in.
///
/// Compared resolved, both sides: `temp_dir()` spells the temporary folder `/var/folders/…` and
/// a launched bundle's path can spell it `/private/var/folders/…` (`/var` is a symlink). Compared
/// as strings, the guard missed and the running copy's own directory was deleted.
pub fn forgettable(entries: &[PathBuf], running_exe: &Path, keep_all: bool) -> Vec<PathBuf> {
    if keep_all {
        return Vec::new();
    }
    let exe = resolved(running_exe);
    entries.iter().filter(|entry| !exe.starts_with(resolved(entry))).cloned().collect()
}

/// `path` with every symlink resolved, or as given when it cannot be (it does not exist).
fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether `executable` runs from a copy an update moved aside, under one of `roots`
/// ([`previous_version_roots`]). Resolved both sides, for the reason [`forgettable`] gives.
pub fn is_previous_version_copy(executable: &Path, roots: &[&Path]) -> bool {
    let exe = resolved(executable);
    roots.iter().any(|root| exe.starts_with(resolved(root)))
}

/// Where moved-aside copies are kept inside Dibs's own data directory — the first choice.
/// `.noindex`, both here and in [`PREVIOUS_VERSIONS_DIR`]: Spotlight lists `.app` bundles under
/// Application Support, and a directory with that suffix is the documented way to keep it out,
/// so the previous version is never offered as "Dibs" beside the real one.
pub const PREVIOUS_VERSION_SUBDIR: &str = "previous-version.noindex";

/// The moved-aside copies under `roots` that [`forgettable`] may consider: real directories
/// only. A root that is a symlink is skipped whole, and so is any entry that is one, because
/// `read_dir` follows a symlinked root and `remove_dir_all` on a link's target would empty
/// whatever it points at — the blob sweep's rule (`store::clips`), for the same reason.
pub fn previous_versions_in(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .filter(|root| std::fs::symlink_metadata(root).is_ok_and(|m| m.file_type().is_dir()))
        .filter_map(|root| std::fs::read_dir(root).ok())
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

/// Both places a moved-aside copy can be: beside the history, or under the temporary folder.
pub fn previous_version_roots(app_config_dir: &Path) -> [PathBuf; 2] {
    [
        app_config_dir.join(PREVIOUS_VERSION_SUBDIR),
        std::env::temp_dir().join(PREVIOUS_VERSIONS_DIR),
    ]
}

/// Where this install moves the old copy: beside the history when that is on the bundle's
/// volume (devices equal, so the move is a rename), else under the temporary folder, which
/// `BundleVolume::SameAsTemporary` guarantees is.
///
/// Beside the history first because dirhelper prunes the temporary folder of anything not
/// touched for three days, and the bundle keeps its build-date mtimes — so a fallback that runs
/// for days from `$TMPDIR` can have files deleted from under it. Not "touch the tree" instead:
/// that would make the old copy's executable look newer than the new one to
/// `instance::decide`, which then hands a user who opens it over to the *old* version.
pub fn previous_root_for(
    bundle_device: Option<u64>,
    support_device: Option<u64>,
    support_root: &Path,
    temp_root: &Path,
) -> PathBuf {
    match (bundle_device, support_device) {
        (Some(bundle), Some(support)) if bundle == support => support_root.to_path_buf(),
        _ => temp_root.to_path_buf(),
    }
}

/// Who asked for a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The scheduler. Honours `updates.checkAutomatically` at the moment it runs.
    Automatic,
    /// The user pressed "Check for updates", which is consent whatever the setting says.
    Manual,
}

#[derive(Debug, Default)]
struct Inner {
    checking: bool,
    last_check: Option<LastCheck>,
    available: Option<Offer>,
    install: Option<InstallPhase>,
    installed: Option<String>,
    dismissed_version: Option<String>,
}

type Listener = Box<dyn Fn(&UpdateStatus) + Send + Sync>;
type Clock = Box<dyn Fn() -> SystemTime + Send + Sync>;
type Guard = Box<dyn Fn() -> bool + Send + Sync>;

/// The updater's state machine. One per process, managed by Tauri as `Arc<Updates>`.
pub struct Updates {
    source: Arc<dyn UpdateSource>,
    settings: Arc<Settings>,
    current_version: String,
    install_blocker: Option<InstallBlocker>,
    inner: Mutex<Inner>,
    on_change: Listener,
    clock: Clock,
    /// Whether Dibs is already restarting (`instance::is_handing_over`).
    restarting: Guard,
}

impl Updates {
    pub fn new(
        source: Arc<dyn UpdateSource>,
        settings: Arc<Settings>,
        current_version: String,
        install_blocker: Option<InstallBlocker>,
        on_change: impl Fn(&UpdateStatus) + Send + Sync + 'static,
    ) -> Self {
        Self {
            source,
            settings,
            current_version,
            install_blocker,
            inner: Mutex::new(Inner::default()),
            on_change: Box::new(on_change),
            clock: Box::new(SystemTime::now),
            restarting: Box::new(|| false),
        }
    }

    /// Ask `restarting` before every install; while it says yes, an install is refused.
    pub fn with_restart_guard(mut self, restarting: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.restarting = Box::new(restarting);
        self
    }

    /// Replace the clock. Tests only; the scheduler's arithmetic is the thing under test.
    pub fn with_clock(mut self, clock: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    /// Read on every call rather than cached, so the switch takes effect at the next tick
    /// without a relaunch — the hotkey field's bug was a stored value nothing re-read.
    ///
    /// `unwrap_or(false)`: a key that is somehow absent fails towards *not* making a network
    /// request, which is the direction this app's privacy story points. The shipped default is
    /// the schema's, which `get_bool` already returns for a key the user never set.
    fn automatic(&self) -> bool {
        self.settings.get_bool(AUTO_CHECK_KEY).unwrap_or(false)
    }

    /// Whether this copy checks on its own: the switch, and never for a development build. The
    /// user's daily copy is one, and a banner it raised by itself could only offer something
    /// it is not allowed to install.
    fn schedules_checks(&self) -> bool {
        self.install_blocker != Some(InstallBlocker::DevelopmentBuild) && self.automatic()
    }

    pub fn status(&self) -> UpdateStatus {
        let inner = self.inner.lock().unwrap();
        self.status_of(&inner)
    }

    fn status_of(&self, inner: &Inner) -> UpdateStatus {
        UpdateStatus {
            current_version: self.current_version.clone(),
            automatic: self.automatic(),
            checking: inner.checking,
            last_check: inner.last_check.clone(),
            available: inner.available.clone(),
            install: inner.install.clone().unwrap_or(InstallPhase::Idle),
            installed: inner.installed.clone(),
            install_blocker: self.install_blocker,
            dismissed: match (&inner.available, &inner.dismissed_version) {
                (Some(offer), Some(dismissed)) => &offer.version == dismissed,
                _ => false,
            },
        }
    }

    /// Change state and tell the surfaces, with the lock released before anyone is told.
    fn update(&self, change: impl FnOnce(&mut Inner)) -> UpdateStatus {
        let status = {
            let mut inner = self.inner.lock().unwrap();
            change(&mut inner);
            self.status_of(&inner)
        };
        (self.on_change)(&status);
        status
    }

    fn busy(inner: &Inner) -> bool {
        inner.checking
            || matches!(
                inner.install,
                Some(InstallPhase::Downloading { .. } | InstallPhase::Installing | InstallPhase::Restarting)
            )
    }

    /// Whether the scheduler should check now.
    pub fn is_due(&self) -> bool {
        let inner = self.inner.lock().unwrap();
        !Self::busy(&inner)
            && is_automatic_check_due(self.schedules_checks(), inner.last_check.as_ref(), (self.clock)())
    }

    /// Ask the server. Returns the status afterwards; never an `Err`, because a failed check is
    /// a state to show, not an error to propagate.
    pub async fn check(&self, trigger: Trigger) -> UpdateStatus {
        {
            let mut inner = self.inner.lock().unwrap();
            // Re-read at the moment of the request, not when the tick was scheduled: a switch
            // turned off a second ago must stop this one.
            if (trigger == Trigger::Automatic && !self.schedules_checks()) || Self::busy(&inner) {
                return self.status_of(&inner);
            }
            inner.checking = true;
        }
        (self.on_change)(&self.status());

        let outcome = self.source.check().await;
        let at_ms = millis_since_epoch((self.clock)());
        self.update(|inner| {
            inner.checking = false;
            let result = match outcome {
                Ok(Some(offer)) => {
                    inner.available = Some(offer);
                    CheckResult::Found
                }
                Ok(None) => {
                    // The server now says this copy is current, so an earlier offer — a release
                    // since withdrawn — must stop being advertised.
                    inner.available = None;
                    CheckResult::UpToDate
                }
                Err((failure, detail)) => CheckResult::Failed { failure, detail },
            };
            inner.last_check = Some(LastCheck { at_ms, result });
        })
    }

    /// Download, verify and install the update on offer. `Ok` means it is in place, the old copy
    /// moved aside, and the caller should hand over to it ([`update_handover`]); every `Err` has
    /// already been recorded for the banner.
    pub async fn install(&self) -> Result<Installed, InstallFailure> {
        if (self.restarting)() {
            self.record_install_failure(
                InstallFailure::AlreadyRestarting,
                "a handover to another build is already under way".into(),
            );
            return Err(InstallFailure::AlreadyRestarting);
        }
        let version = {
            let mut inner = self.inner.lock().unwrap();
            if self.install_blocker.is_some() {
                return Err(InstallFailure::NotInstallable);
            }
            if Self::busy(&inner) {
                return Err(InstallFailure::Install);
            }
            let Some(offer) = inner.available.clone() else {
                return Err(InstallFailure::Install);
            };
            // Pressing Restart takes back an earlier "Later": the banner follows the install
            // the user just started, failure included.
            inner.dismissed_version = None;
            inner.install = Some(InstallPhase::Downloading { percent: None });
            offer.version
        };
        (self.on_change)(&self.status());

        // Progress is reported per percent, not per chunk: a 15 MB download in 16 KB chunks is
        // a thousand events across the IPC bridge for a number that moved a hundred times.
        let last_percent = Mutex::new(None::<Option<u8>>);
        let progress = |step: InstallStep| {
            let phase = match step {
                InstallStep::Downloading { percent } => {
                    let mut last = last_percent.lock().unwrap();
                    if *last == Some(percent) {
                        return;
                    }
                    *last = Some(percent);
                    InstallPhase::Downloading { percent }
                }
                InstallStep::Installing => InstallPhase::Installing,
            };
            self.update(|inner| inner.install = Some(phase));
        };

        match self.source.install(&version, &progress).await {
            Ok(Swapped { bundle, previous }) => {
                // On disk from here on, whatever becomes of the restart (`UpdateStatus::installed`).
                self.update(|inner| {
                    inner.install = Some(InstallPhase::Restarting);
                    inner.installed = Some(version.clone());
                });
                Ok(Installed { version, bundle, previous })
            }
            Err((failure, detail)) => {
                self.record_install_failure(failure, detail);
                Err(failure)
            }
        }
    }

    /// Record an install that failed, including one that failed *after* `install` returned —
    /// the relaunch is the caller's, and it can fail too.
    pub fn record_install_failure(&self, failure: InstallFailure, detail: String) {
        let intact = self.source.bundle_intact();
        self.update(|inner| {
            inner.install = Some(InstallPhase::Failed {
                failure,
                detail,
                intact,
            })
        });
    }

    /// "Later": hide the banner for the version on offer, for this session.
    ///
    /// On a failed install it also ends the failure (AGENTS.md §1.1 — the failure banner's
    /// "Later" used to change nothing, because the failure outlived it), so About can offer the
    /// retry. Except after a relaunch failure: that update is already on disk, and forgetting it
    /// would offer a second download of it.
    pub fn dismiss(&self) -> UpdateStatus {
        self.update(|inner| {
            inner.dismissed_version = inner.available.as_ref().map(|offer| offer.version.clone());
            if matches!(
                &inner.install,
                Some(InstallPhase::Failed { failure, .. }) if *failure != InstallFailure::Relaunch
            ) {
                inner.install = None;
            }
        })
    }
}

fn millis_since_epoch(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// The scheduler: one check [`FIRST_CHECK_DELAY`] after launch, then whenever
/// [`Updates::is_due`] says so. Spawned once, from `lib.rs`.
pub fn spawn_scheduler(updates: Arc<Updates>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK_DELAY).await;
        loop {
            if updates.is_due() {
                let status = updates.check(Trigger::Automatic).await;
                // INFO, and only the outcome: this is the one network request Dibs makes on
                // its own, so the log should say that it happened and how it ended.
                tracing::info!("automatic update check: {:?}", status.last_check.map(|c| c.result));
            }
            tokio::time::sleep(SCHEDULER_TICK).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const HOUR: Duration = Duration::from_secs(60 * 60);

    fn at(offset: Duration) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000) + offset
    }

    fn checked(offset: Duration, result: CheckResult) -> LastCheck {
        LastCheck {
            at_ms: millis_since_epoch(at(offset)),
            result,
        }
    }

    fn unreachable() -> CheckResult {
        CheckResult::Failed {
            failure: CheckFailure::Unreachable,
            detail: "connection refused".into(),
        }
    }

    fn not_published() -> CheckResult {
        CheckResult::Failed {
            failure: CheckFailure::NoRelease,
            detail: "404".into(),
        }
    }

    // ── When to check ───────────────────────────────────────────────────────────────────

    #[test]
    fn the_first_automatic_check_is_due_immediately_and_never_when_switched_off() {
        // The two ends of the setting. The "off" half is the privacy promise in the tooltip,
        // so it is asserted against a state that would otherwise be due.
        assert!(is_automatic_check_due(true, None, at(HOUR)));
        assert!(!is_automatic_check_due(false, None, at(HOUR)));
        let stale = checked(Duration::ZERO, CheckResult::UpToDate);
        assert!(!is_automatic_check_due(false, Some(&stale), at(HOUR * 1000)));
    }

    #[test]
    fn a_check_that_reached_the_server_is_not_repeated_for_a_day() {
        // "Daily" by wall clock, at DIBS-384 criterion 2's boundary: 86,399 s is not due and
        // 86,400 s is — the interval both Sparkle-shipping rivals arrived at independently.
        let last = checked(Duration::ZERO, CheckResult::UpToDate);
        assert!(!is_automatic_check_due(true, Some(&last), at(Duration::from_secs(86_399))));
        assert!(is_automatic_check_due(true, Some(&last), at(Duration::from_secs(86_400))));
    }

    #[test]
    fn a_404_waits_a_day_like_any_answer_and_only_an_unreachable_server_retries_sooner() {
        // Today every check gets a 404, because the hosting repository does not exist. If a
        // 404 retried on the failure interval, that would be a dozen requests a day from every
        // install for an answer that cannot change until somebody publishes — the storm the
        // brief forbids.
        let missing = checked(Duration::ZERO, not_published());
        assert!(!is_automatic_check_due(true, Some(&missing), at(HOUR * 3)));
        assert!(is_automatic_check_due(true, Some(&missing), at(HOUR * 24)));

        // An unreachable server is retried after 7,200 s (DIBS-384 criterion 3): not the success
        // interval, because "offline at launch" is usually over within the hour, and not
        // minutes, because a network that is down does not come up faster for being asked.
        let offline = checked(Duration::ZERO, unreachable());
        assert!(!is_automatic_check_due(true, Some(&offline), at(Duration::from_secs(7_199))));
        assert!(is_automatic_check_due(true, Some(&offline), at(Duration::from_secs(7_200))));
    }

    #[test]
    fn a_failing_github_or_a_rate_limit_retries_in_two_hours_and_only_a_4xx_waits_a_day() {
        // Every non-2xx reached `CheckFailure::NoRelease` and a day's wait, because the plugin
        // drops the status: a GitHub outage at the morning check cost the whole day. Now the
        // status is asked for and a 5xx, a 429 or a 408 is unreachable — two hours.
        for transient in [500, 502, 503, 504, 429, 408] {
            assert_eq!(check_failure_for_status(Some(transient)), CheckFailure::Unreachable, "{transient}");
        }
        assert_eq!(check_failure_for_status(None), CheckFailure::Unreachable, "no answer at all");
        assert_eq!(check_failure_for_status(Some(200)), CheckFailure::Unreachable, "it answered this time");
        for answer in [404, 410, 403, 400] {
            assert_eq!(check_failure_for_status(Some(answer)), CheckFailure::NoRelease, "{answer}");
        }
        let after_a_503 = checked(Duration::ZERO, CheckResult::Failed {
            failure: check_failure_for_status(Some(503)),
            detail: "503".into(),
        });
        assert!(is_automatic_check_due(true, Some(&after_a_503), at(Duration::from_secs(7_200))));
    }

    /// One scripted answer: a status and its headers, or a transport error.
    type Answer = std::result::Result<(u16, Vec<(String, String)>), String>;

    /// A transport that answers from a script and records what it was sent.
    struct Scripted {
        answers: Mutex<Vec<Answer>>,
        sent: Mutex<Vec<crate::ai::provider::HttpRequestSpec>>,
    }

    impl Scripted {
        fn new(answers: Vec<Answer>) -> Self {
            Self { answers: Mutex::new(answers), sent: Mutex::new(Vec::new()) }
        }
    }

    #[async_trait::async_trait]
    impl crate::ai::provider::HttpTransport for Scripted {
        async fn send_http_request(
            &self,
            req: crate::ai::provider::HttpRequestSpec,
        ) -> std::result::Result<crate::ai::provider::HttpResponse, String> {
            self.sent.lock().unwrap().push(req);
            let (status, headers) = self.answers.lock().unwrap().remove(0)?;
            Ok(crate::ai::provider::HttpResponse { status, headers, body: Box::pin(futures_util::stream::empty()) })
        }
    }

    fn redirect(to: &str) -> Answer {
        Ok((302, vec![("location".into(), to.into())]))
    }

    /// The second request is the plugin's request again — its `User-Agent`, its `Accept`, and
    /// nothing else — through the one HTTP adapter, never a `curl` that reads `~/.curlrc` and
    /// names its own version. Redirects are followed as GitHub's `latest` needs, over HTTPS only.
    #[test]
    fn the_status_is_asked_for_the_way_the_plugin_asks_and_over_https_alone() {
        let endpoint = "https://github.com/ao/dibs-homebrew-tap/releases/latest/download/latest.json";
        let github = Scripted::new(vec![
            redirect("https://github.com/ao/dibs-homebrew-tap/releases/download/v0.5.0/latest.json"),
            redirect("https://objects.githubusercontent.com/x/latest.json"),
            Ok((503, vec![])),
        ]);
        assert_eq!(block_on(endpoint_status(&github, endpoint)), Some(503));
        let sent = github.sent.lock().unwrap();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2].url, "https://objects.githubusercontent.com/x/latest.json");
        for req in sent.iter() {
            assert_eq!(req.headers.len(), 2, "{:?}", req.headers);
            assert_eq!(req.header("user-agent").unwrap().expose(), PLUGIN_USER_AGENT);
            assert_eq!(req.header("accept").unwrap().expose(), "application/json");
            assert!(req.body.is_none());
        }
        drop(sent);

        let portal = Scripted::new(vec![redirect("http://captive.portal/login")]);
        assert_eq!(block_on(endpoint_status(&portal, endpoint)), None, "a redirect to plain HTTP is no answer");
        let down = Scripted::new(vec![Err("connection reset".into())]);
        assert_eq!(block_on(endpoint_status(&down, endpoint)), None);
        let looping = Scripted::new((0..=MAX_PROBE_REDIRECTS).map(|_| redirect(endpoint)).collect());
        assert_eq!(block_on(endpoint_status(&looping, endpoint)), None, "a redirect loop ends");
        assert_eq!(block_on(endpoint_status(&Scripted::new(vec![]), "http://example.com/latest.json")), None);
    }

    /// A feed URL from before a repository's rename: GitHub's 301 to the new name, then the
    /// two hops `latest` takes, then the CDN — and room for one more of each. Five redirects was
    /// GitHub's `latest` alone with three to spare; the rename adds hops in front of it.
    #[test]
    fn probe_follows_a_renamed_repos_chain() {
        let old = "https://github.com/ao/old-tap/releases/latest/download/latest.json";
        let renamed = Scripted::new(vec![
            redirect("https://github.com/ao/dibs-homebrew-tap/releases/latest/download/latest.json"),
            redirect("https://github.com/ao/dibs-homebrew-tap/releases/download/v0.5.0/latest.json"),
            redirect("https://github.com/ao/dibs-homebrew-tap/releases/download/v0.5.0/latest.json?x=1"),
            redirect("https://release-assets.githubusercontent.com/a/latest.json"),
            redirect("https://objects.githubusercontent.com/b/latest.json"),
            redirect("https://objects.githubusercontent.com/c/latest.json"),
            Ok((200, vec![])),
        ]);
        assert_eq!(block_on(endpoint_status(&renamed, old)), Some(200));
        assert_eq!(renamed.sent.lock().unwrap().len(), 7, "six redirects, then the answer");
    }

    #[test]
    fn the_user_agent_is_the_plugins_own_at_the_version_cargo_locked() {
        let lock = include_str!("../../Cargo.lock");
        let version = lock
            .split("[[package]]")
            .find(|p| p.contains("name = \"tauri-plugin-updater\""))
            .and_then(|p| p.lines().find_map(|l| l.strip_prefix("version = \"")))
            .map(|v| v.trim_end_matches('"'))
            .expect("the plugin is in Cargo.lock");
        assert_eq!(PLUGIN_USER_AGENT, format!("tauri-plugin-updater/{version}"));
    }

    #[test]
    fn the_plugins_errors_are_read_as_what_they_say_about_the_next_check() {
        use tauri_plugin_updater::Error as UpdaterError;
        // A body that is JSON but not a release is the server's own answer…
        let not_a_release = serde_json::from_str::<u8>("{}").unwrap_err();
        assert_eq!(check_failure_of(&UpdaterError::Serialization(not_a_release)), CheckFailure::BadResponse);
        // …while no connection is unreachable, and every non-2xx starts as "no release" until
        // the shell has asked for its status.
        assert_eq!(check_failure_of(&UpdaterError::Network("reset".into())), CheckFailure::Unreachable);
        assert_eq!(check_failure_of(&UpdaterError::Io(std::io::Error::other("x"))), CheckFailure::Unreachable);
        assert_eq!(check_failure_of(&UpdaterError::ReleaseNotFound), CheckFailure::NoRelease);
        assert_eq!(check_failure_of(&UpdaterError::EmptyEndpoints), CheckFailure::Misconfigured);
    }

    #[test]
    fn a_clock_moved_backwards_produces_one_check_not_a_stall() {
        // `duration_since` fails when "now" is before the last attempt. Treating that as
        // never-due would stop checks until the clock caught up again — possibly for years.
        let future = checked(HOUR * 48, CheckResult::UpToDate);
        assert!(is_automatic_check_due(true, Some(&future), at(Duration::ZERO)));
    }

    // ── Whether this copy can replace itself ────────────────────────────────────────────

    /// The decision for an executable in a release build on a writable volume — the case every
    /// path-shape test below is about. The other two inputs have tests of their own.
    fn release_blocker(executable: &str) -> Result<PathBuf, InstallBlocker> {
        install_blocker_for(Path::new(executable), BuildProfile::Release, BundleVolume::SameAsTemporary, &[])
    }

    #[test]
    fn an_installed_bundle_is_its_own_install_target() {
        assert_eq!(
            release_blocker("/Applications/Dibs.app/Contents/MacOS/Dibs"),
            Ok(PathBuf::from("/Applications/Dibs.app"))
        );
        assert_eq!(
            release_blocker("/Users/me/Applications/Dibs.app/Contents/MacOS/Dibs"),
            Ok(PathBuf::from("/Users/me/Applications/Dibs.app"))
        );
    }

    #[test]
    fn a_bare_development_binary_is_never_offered_an_install() {
        // The case that would have destroyed a build directory: the plugin replaces the
        // executable's parent when there is no `Contents/MacOS`, which here is `target/debug`.
        assert_eq!(
            release_blocker("/src/dibs/src-tauri/target/debug/dibs"),
            Err(InstallBlocker::NotABundle)
        );
        // `Contents/MacOS` inside something that is not an `.app` is not a bundle either.
        assert_eq!(release_blocker("/tmp/Dibs/Contents/MacOS/Dibs"), Err(InstallBlocker::NotABundle));
        assert_eq!(release_blocker("dibs"), Err(InstallBlocker::NotABundle));
    }

    #[test]
    fn a_debug_build_is_a_development_build_wherever_it_lives() {
        // The copy the user runs every day is `scripts/dev-bundle.sh`'s `tauri build --debug`:
        // a real `.app`, signed by Dibs Signing, under the same designated requirement a release
        // carries — so the path and the signer check both pass it. Without this it would offer
        // "Restart to update" and replace the user's own build with a release.
        assert_eq!(
            install_blocker_for(
                Path::new("/Applications/Dibs.app/Contents/MacOS/Dibs"),
                BuildProfile::Debug,
                BundleVolume::SameAsTemporary,
                &[]
            ),
            Err(InstallBlocker::DevelopmentBuild)
        );
        // And this test binary is itself the debug profile, so `CURRENT` is what decides for
        // `dev-bundle.sh`'s build, not a constant someone has to remember to flip.
        assert_eq!(BuildProfile::CURRENT == BuildProfile::Debug, cfg!(debug_assertions));
    }

    #[test]
    fn a_release_build_inside_a_cargo_target_directory_is_a_development_build_too() {
        // A release-profile bundle the release script, or anyone, built and then opened from
        // where the bundler left it: replacing it in place would rewrite a build directory.
        for path in [
            "/Users/me/src/dibs/src-tauri/target/debug/bundle/macos/Dibs.app/Contents/MacOS/Dibs",
            "/Users/me/dibs/src-tauri/target/universal-apple-darwin/release/bundle/macos/Dibs.app/Contents/MacOS/Dibs",
        ] {
            assert_eq!(release_blocker(path), Err(InstallBlocker::DevelopmentBuild), "{path}");
        }
        // The rule is Cargo's layout — a `target` directory with a `bundle` below it — and not
        // the word: a folder a user happened to call "target" is not a build directory.
        assert_eq!(
            release_blocker("/Users/me/target/Dibs.app/Contents/MacOS/Dibs"),
            Ok(PathBuf::from("/Users/me/target/Dibs.app"))
        );
    }

    #[test]
    fn a_translocated_copy_is_told_to_move_rather_than_offered_a_button() {
        // Read-only, so the swap would fail after a full download. Saying so before the click is
        // §1.1; saying it after is a control that silently did nothing first.
        assert_eq!(
            release_blocker(
                "/private/var/folders/x/T/AppTranslocation/1234-ABCD/d/Dibs.app/Contents/MacOS/Dibs"
            ),
            Err(InstallBlocker::Translocated)
        );
    }

    #[test]
    fn a_copy_on_any_volume_but_the_temporary_folders_is_told_to_move_rather_than_offered_a_button() {
        // The swap renames the new copy out of `std::env::temp_dir()` and the running .app into
        // it (`swap_in`). So a copy on any other volume — a writable external drive as much as
        // the read-only disk image — would fail cross-device after the whole download, every
        // time. Each is told why, with no Restart button.
        let on = |path: &str, volume| install_blocker_for(Path::new(path), BuildProfile::Release, volume, &[]);
        assert_eq!(
            on("/Volumes/Dibs/Dibs.app/Contents/MacOS/Dibs", BundleVolume::ReadOnly),
            Err(InstallBlocker::ReadOnlyVolume)
        );
        assert_eq!(
            on("/Volumes/External/Applications/Dibs.app/Contents/MacOS/Dibs", BundleVolume::Elsewhere),
            Err(InstallBlocker::OtherVolume)
        );
        assert_eq!(
            on("/Applications/Dibs.app/Contents/MacOS/Dibs", BundleVolume::SameAsTemporary),
            Ok(PathBuf::from("/Applications/Dibs.app"))
        );
    }

    /// A non-administrator with `/Applications/Dibs.app` was offered Restart, downloaded the
    /// whole update, and failed the first rename with `EACCES`, every day. Now that copy is
    /// blocked at launch, before anything is downloaded. The fixture is a folder this account
    /// cannot write (0555), as `/Applications` is root:admin 0775 to a user outside `admin`.
    #[cfg(unix)]
    #[test]
    fn a_copy_this_account_cannot_rename_is_never_offered_an_install() {
        use std::os::unix::fs::PermissionsExt;
        let chmod = |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let applications = dir.path().join("Applications");
        let bundle = bundle_with(&applications, "Dibs.app", "0.1.0");
        assert!(can_replace(&bundle), "the premise: an owned folder and bundle can be replaced");

        chmod(&applications, 0o555);
        let folder_locked = can_replace(&bundle);
        chmod(&applications, 0o755);
        chmod(&bundle, 0o555);
        let bundle_locked = can_replace(&bundle);
        chmod(&bundle, 0o755);

        assert!(!folder_locked, "the folder refuses the rename");
        assert!(!bundle_locked, "a directory moved to another folder needs its own write bit");
        assert!(!can_replace(&dir.path().join("nowhere/Dibs.app")));
    }

    #[test]
    fn the_volume_is_classified_against_the_temporary_folders_mount_point() {
        // Read-only wins — the disk image is also "elsewhere", and "read-only" is the better
        // sentence. An unknown mount point on either side fails towards installable, whose own
        // failure then reaches the banner with "nothing was changed".
        let data = Some("/System/Volumes/Data");
        assert_eq!(classify_volume(data, data, false), BundleVolume::SameAsTemporary);
        assert_eq!(classify_volume(Some("/Volumes/Drive"), data, false), BundleVolume::Elsewhere);
        assert_eq!(classify_volume(Some("/Volumes/Dibs"), data, true), BundleVolume::ReadOnly);
        assert_eq!(classify_volume(None, data, false), BundleVolume::SameAsTemporary);
        assert_eq!(classify_volume(Some("/Volumes/Drive"), None, false), BundleVolume::SameAsTemporary);
    }

    #[test]
    fn the_mount_point_is_read_from_df_whatever_spaces_are_in_it() {
        // Real `df -P` output from this Mac (2026-10-14). The mount point can contain spaces,
        // and so can a filesystem name ("map auto_home"), so neither "the last word" nor "the
        // sixth word" is right: it is everything after the capacity column.
        let df = "Filesystem   512-blocks      Used Available Capacity  Mounted on\n\
                  /dev/disk4s1    1305928 1300368      5560   100%    /Volumes/Some Installer\n";
        assert_eq!(mount_point_in_df_output(df).as_deref(), Some("/Volumes/Some Installer"));
        let data = "Filesystem   512-blocks      Used Available Capacity  Mounted on\n\
                    /dev/disk3s1  965595304 749581680 154504408    83%    /System/Volumes/Data\n";
        assert_eq!(mount_point_in_df_output(data).as_deref(), Some("/System/Volumes/Data"));
        let autofs = "Filesystem 512-blocks Used Available Capacity Mounted on\n\
                      map auto_home 0 0 0 100% /System/Volumes/Data/home\n";
        assert_eq!(mount_point_in_df_output(autofs).as_deref(), Some("/System/Volumes/Data/home"));
        assert_eq!(mount_point_in_df_output("df: /nowhere: No such file or directory\n"), None);
    }

    #[test]
    fn a_volume_is_read_only_only_when_its_own_mount_line_says_so() {
        // Real `mount` output from this Mac, verbatim. Two traps, one each way round. `/` is
        // read-only (the sealed system volume) and a prefix of everything, while /Applications
        // lives on the writable Data volume — which is why the mount point comes from `df` and
        // is matched exactly. And `/Volumes/Some` is a prefix of a read-only mount point without
        // being one, so "mount point starts with the query" is wrong too.
        let mount = "/dev/disk3s3s1 on / (apfs, sealed, local, read-only, journaled)\n\
                     /dev/disk3s1 on /System/Volumes/Data (apfs, local, journaled, nobrowse, protect, root data)\n\
                     /dev/disk4s1 on /Volumes/Some Installer (hfs, local, nodev, nosuid, read-only, noowners, nobrowse, mounted by me)\n\
                     /dev/disk5s1 on /Volumes/Some Installer 1 (hfs, local, nodev, nosuid, read-only, noowners, nobrowse, mounted by me)\n";
        assert!(mount_is_read_only(mount, "/"));
        assert!(!mount_is_read_only(mount, "/System/Volumes/Data"));
        assert!(mount_is_read_only(mount, "/Volumes/Some Installer"));
        assert!(mount_is_read_only(mount, "/Volumes/Some Installer 1"));
        assert!(!mount_is_read_only(mount, "/Volumes/Some"), "a prefix of a mount point is not one");
        assert!(!mount_is_read_only(mount, "/Volumes/Not Mounted"), "unknown is not read-only");
    }

    // ── The state machine, over a fake source ───────────────────────────────────────────

    /// What one `check` / `install` of the fake answers, in the order they are queued.
    type CheckAnswer = Result<Option<Offer>, (CheckFailure, String)>;
    type InstallAnswer = Result<(), (InstallFailure, String)>;

    /// Where the fake says it installed, and where it says it moved the old copy.
    fn fake_swapped() -> Swapped {
        Swapped {
            bundle: PathBuf::from("/Applications/Dibs.app"),
            previous: PathBuf::from("/private/var/folders/x/T/dibs-previous-version/1/Dibs.app"),
        }
    }

    struct FakeSource {
        checks: Mutex<Vec<CheckAnswer>>,
        installs: Mutex<Vec<InstallAnswer>>,
        check_calls: AtomicUsize,
        install_calls: AtomicUsize,
        intact: bool,
    }

    impl FakeSource {
        fn new() -> Self {
            Self {
                checks: Mutex::new(Vec::new()),
                installs: Mutex::new(Vec::new()),
                check_calls: AtomicUsize::new(0),
                install_calls: AtomicUsize::new(0),
                intact: true,
            }
        }
        fn answering(self, answer: CheckAnswer) -> Self {
            self.checks.lock().unwrap().push(answer);
            self
        }
        fn installing(self, answer: InstallAnswer) -> Self {
            self.installs.lock().unwrap().push(answer);
            self
        }
    }

    #[async_trait::async_trait]
    impl UpdateSource for FakeSource {
        async fn check(&self) -> Result<Option<Offer>, (CheckFailure, String)> {
            self.check_calls.fetch_add(1, Ordering::SeqCst);
            self.checks.lock().unwrap().remove(0)
        }
        async fn install(
            &self,
            _version: &str,
            progress: &(dyn Fn(InstallStep) + Send + Sync),
        ) -> Result<Swapped, (InstallFailure, String)> {
            self.install_calls.fetch_add(1, Ordering::SeqCst);
            for percent in [Some(0), Some(0), Some(50), Some(50), Some(100)] {
                progress(InstallStep::Downloading { percent });
            }
            progress(InstallStep::Installing);
            self.installs.lock().unwrap().remove(0).map(|()| fake_swapped())
        }
        fn bundle_intact(&self) -> bool {
            self.intact
        }
    }

    fn offer(version: &str) -> Offer {
        Offer {
            version: version.into(),
            notes: Some("Fixes.".into()),
        }
    }

    struct Harness {
        updates: Updates,
        source: Arc<FakeSource>,
        seen: Arc<Mutex<Vec<UpdateStatus>>>,
        _dir: tempfile::TempDir,
    }

    fn harness(source: FakeSource, automatic: bool, blocker: Option<InstallBlocker>) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(dir.path()));
        settings.set(AUTO_CHECK_KEY, automatic.into()).unwrap();
        let source = Arc::new(source);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let updates = Updates::new(source.clone(), settings, "0.1.0".into(), blocker, move |s| {
            sink.lock().unwrap().push(s.clone())
        })
        .with_clock(|| at(Duration::ZERO));
        Harness {
            updates,
            source,
            seen,
            _dir: dir,
        }
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn switching_automatic_checks_off_stops_the_request_itself_not_just_the_schedule() {
        // The setting is the privacy promise, so the test is on the network call, not on a
        // flag: an automatic check with the switch off must not reach the source at all.
        let h = harness(FakeSource::new(), false, None);
        let status = block_on(h.updates.check(Trigger::Automatic));
        assert_eq!(h.source.check_calls.load(Ordering::SeqCst), 0);
        assert!(!status.automatic);
        assert_eq!(status.last_check, None);
        assert!(!h.updates.is_due());
    }

    #[test]
    fn a_manual_check_is_consent_even_with_automatic_checks_off() {
        let h = harness(FakeSource::new().answering(Ok(None)), false, None);
        let status = block_on(h.updates.check(Trigger::Manual));
        assert_eq!(h.source.check_calls.load(Ordering::SeqCst), 1);
        assert_eq!(status.last_check.unwrap().result, CheckResult::UpToDate);
    }

    #[test]
    fn a_failed_check_is_recorded_once_and_raises_nothing_else() {
        // The 404 every check gets today. What reaches the surfaces is a status with a
        // `last_check` — the About line — and no install phase, no offer, no banner state.
        let h = harness(
            FakeSource::new().answering(Err((CheckFailure::NoRelease, "404 Not Found".into()))),
            true,
            None,
        );
        let status = block_on(h.updates.check(Trigger::Automatic));
        assert_eq!(
            status.last_check.as_ref().map(|c| c.result.clone()),
            Some(not_published_with("404 Not Found"))
        );
        assert_eq!(status.available, None);
        assert_eq!(status.install, InstallPhase::Idle);
        // Two notifications — "checking", then the result — and not one per retry, because
        // there is no retry: the next attempt is the scheduler's, a day away.
        assert_eq!(h.seen.lock().unwrap().len(), 2);
        assert!(!h.updates.is_due());
    }

    fn not_published_with(detail: &str) -> CheckResult {
        CheckResult::Failed {
            failure: CheckFailure::NoRelease,
            detail: detail.into(),
        }
    }

    #[test]
    fn an_offer_survives_a_later_failed_check_and_is_withdrawn_by_an_up_to_date_answer() {
        // A laptop that found 0.2.0 at nine and went offline at ten must still show the
        // banner; a server that later says "you are current" (the release was pulled) must
        // take it away.
        let h = harness(
            FakeSource::new()
                .answering(Ok(Some(offer("0.2.0"))))
                .answering(Err((CheckFailure::Unreachable, "offline".into())))
                .answering(Ok(None)),
            true,
            None,
        );
        assert_eq!(block_on(h.updates.check(Trigger::Manual)).available, Some(offer("0.2.0")));
        assert_eq!(block_on(h.updates.check(Trigger::Manual)).available, Some(offer("0.2.0")));
        assert_eq!(block_on(h.updates.check(Trigger::Manual)).available, None);
    }

    #[test]
    fn an_install_reports_progress_per_percent_and_ends_ready_to_restart() {
        let h = harness(
            FakeSource::new().answering(Ok(Some(offer("0.2.0")))).installing(Ok(())),
            true,
            None,
        );
        block_on(h.updates.check(Trigger::Manual));
        h.seen.lock().unwrap().clear();

        let installed = block_on(h.updates.install()).expect("installed");
        assert_eq!(installed.version, "0.2.0");
        assert_eq!(installed.bundle, fake_swapped().bundle);
        assert_eq!(installed.previous, fake_swapped().previous);

        let phases: Vec<InstallPhase> = h.seen.lock().unwrap().iter().map(|s| s.install.clone()).collect();
        // The fake reports 0, 0, 50, 50, 100: the repeats are not re-sent.
        assert_eq!(
            phases,
            vec![
                InstallPhase::Downloading { percent: None },
                InstallPhase::Downloading { percent: Some(0) },
                InstallPhase::Downloading { percent: Some(50) },
                InstallPhase::Downloading { percent: Some(100) },
                InstallPhase::Installing,
                InstallPhase::Restarting,
            ]
        );
    }

    #[test]
    fn a_rejected_download_is_shown_on_the_banner_with_whether_anything_changed() {
        // The user clicked, so this one *does* reach the screen — and "nothing was changed"
        // is only claimed when the source says the bundle is still there.
        let h = harness(
            FakeSource::new()
                .answering(Ok(Some(offer("0.2.0"))))
                .installing(Err((InstallFailure::WrongSigner, "ad-hoc".into()))),
            true,
            None,
        );
        block_on(h.updates.check(Trigger::Manual));
        assert_eq!(block_on(h.updates.install()), Err(InstallFailure::WrongSigner));
        assert_eq!(
            h.updates.status().install,
            InstallPhase::Failed {
                failure: InstallFailure::WrongSigner,
                detail: "ad-hoc".into(),
                intact: true,
            }
        );
        // And it can be tried again: a failure is not a terminal state.
        assert!(!Updates::busy(&h.updates.inner.lock().unwrap()));
    }

    #[test]
    fn a_copy_that_cannot_replace_itself_never_reaches_the_source() {
        let h = harness(FakeSource::new().answering(Ok(Some(offer("0.2.0")))), true, Some(InstallBlocker::NotABundle));
        let status = block_on(h.updates.check(Trigger::Manual));
        // The offer is still shown — the user should know a fix exists — with the blocker
        // beside it so no surface draws a button for it.
        assert_eq!(status.available, Some(offer("0.2.0")));
        assert_eq!(status.install_blocker, Some(InstallBlocker::NotABundle));
        assert_eq!(block_on(h.updates.install()), Err(InstallFailure::NotInstallable));
        assert_eq!(h.source.install_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn later_hides_the_banner_for_that_version_only() {
        let h = harness(
            FakeSource::new()
                .answering(Ok(Some(offer("0.2.0"))))
                .answering(Ok(Some(offer("0.3.0")))),
            true,
            None,
        );
        block_on(h.updates.check(Trigger::Manual));
        assert!(h.updates.dismiss().dismissed);
        // A newer release is news the user has not said "later" to.
        assert!(!block_on(h.updates.check(Trigger::Manual)).dismissed);
    }

    #[test]
    fn a_development_build_never_checks_on_its_own_and_is_never_offered_restart() {
        // The user's daily copy is a development build. Automatically, it makes no request at
        // all — so it can never raise a banner by itself — and a manual "Check for updates" may
        // say what exists but leaves the install path closed.
        let h = harness(
            FakeSource::new().answering(Ok(Some(offer("0.2.0")))),
            true,
            Some(InstallBlocker::DevelopmentBuild),
        );
        let automatic = block_on(h.updates.check(Trigger::Automatic));
        assert_eq!(h.source.check_calls.load(Ordering::SeqCst), 0, "no automatic request");
        assert_eq!(automatic.last_check, None);
        assert!(!h.updates.is_due(), "and the scheduler is never told it is due");

        let manual = block_on(h.updates.check(Trigger::Manual));
        assert_eq!(h.source.check_calls.load(Ordering::SeqCst), 1);
        assert_eq!(manual.available, Some(offer("0.2.0")));
        assert_eq!(manual.install_blocker, Some(InstallBlocker::DevelopmentBuild));
        assert_eq!(block_on(h.updates.install()), Err(InstallFailure::NotInstallable));
        assert_eq!(h.source.install_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn later_on_a_failed_install_takes_the_banner_down_and_restart_can_be_offered_again() {
        // AGENTS.md §1.1: the failed-install banner drew a "Later" that did nothing, because
        // dismissing kept the failure. Later now ends it: the offer is dismissed for the session
        // and the install is idle again, so About may offer the retry.
        let h = harness(
            FakeSource::new()
                .answering(Ok(Some(offer("0.2.0"))))
                .installing(Err((InstallFailure::Download, "reset".into()))),
            true,
            None,
        );
        block_on(h.updates.check(Trigger::Manual));
        assert_eq!(block_on(h.updates.install()), Err(InstallFailure::Download));
        let after = h.updates.dismiss();
        assert!(after.dismissed);
        assert_eq!(after.install, InstallPhase::Idle);
    }

    #[test]
    fn later_on_a_relaunch_failure_hides_the_banner_but_remembers_the_update_is_installed() {
        // After a relaunch failure the new version is already on disk. Forgetting that would put
        // "Restart to update" back in About, and pressing it would download it a second time.
        let h = harness(FakeSource::new().answering(Ok(Some(offer("0.2.0")))), true, None);
        block_on(h.updates.check(Trigger::Manual));
        h.updates.record_install_failure(InstallFailure::Relaunch, "spawn".into());
        let after = h.updates.dismiss();
        assert!(after.dismissed);
        assert!(matches!(
            after.install,
            InstallPhase::Failed { failure: InstallFailure::Relaunch, .. }
        ));
    }

    #[test]
    fn a_newer_offer_after_a_relaunch_failure_does_not_change_which_version_is_installed() {
        // 0.2.0 is swapped in and the restart fails; a later check finds 0.2.1. The offer moves
        // on, and About said "0.2.1 is installed" — the version on disk is still 0.2.0.
        let h = harness(
            FakeSource::new()
                .answering(Ok(Some(offer("0.2.0"))))
                .installing(Ok(()))
                .answering(Ok(Some(offer("0.2.1")))),
            true,
            None,
        );
        block_on(h.updates.check(Trigger::Manual));
        assert_eq!(h.updates.status().installed, None, "nothing is installed until the swap");
        block_on(h.updates.install()).expect("installed");
        h.updates.record_install_failure(InstallFailure::Relaunch, "spawn".into());

        let later = block_on(h.updates.check(Trigger::Manual));

        assert_eq!(later.available, Some(offer("0.2.1")));
        assert_eq!(later.installed.as_deref(), Some("0.2.0"));
        assert!(matches!(later.install, InstallPhase::Failed { failure: InstallFailure::Relaunch, .. }));
    }

    #[test]
    fn pressing_restart_takes_back_an_earlier_later() {
        // "Later" then "Restart to update" in About: the user has changed their mind, and the
        // banner must follow the install they started — including its failure.
        let h = harness(
            FakeSource::new()
                .answering(Ok(Some(offer("0.2.0"))))
                .installing(Err((InstallFailure::Signature, "bad".into()))),
            true,
            None,
        );
        block_on(h.updates.check(Trigger::Manual));
        assert!(h.updates.dismiss().dismissed);
        assert_eq!(block_on(h.updates.install()), Err(InstallFailure::Signature));
        assert!(!h.updates.status().dismissed);
    }

    #[test]
    fn the_default_for_automatic_checks_has_one_home() {
        // Whether checks are on by default is a product decision still being asked; this keeps
        // the answer a one-line change to `AUTO_CHECK_DEFAULT` rather than a hunt for literals.
        let def = crate::settings::schema::schema()
            .into_iter()
            .find(|d| d.key == AUTO_CHECK_KEY)
            .expect("the setting exists");
        assert_eq!(def.default, serde_json::json!(AUTO_CHECK_DEFAULT));
    }

    #[test]
    fn an_install_is_refused_while_dibs_is_already_restarting() {
        // A handover already under way (a newer build was launched, or Switch anyway) owns the
        // exit; an update must not start a second one or swap the bundle under it. Refused
        // before anything is downloaded, and said on the banner rather than dropped.
        let h = harness(
            FakeSource::new().answering(Ok(Some(offer("0.2.0")))).installing(Ok(())),
            true,
            None,
        );
        let updates = h.updates.with_restart_guard(|| true);
        block_on(updates.check(Trigger::Manual));
        assert_eq!(block_on(updates.install()), Err(InstallFailure::AlreadyRestarting));
        assert_eq!(h.source.install_calls.load(Ordering::SeqCst), 0);
        assert!(matches!(
            updates.status().install,
            InstallPhase::Failed { failure: InstallFailure::AlreadyRestarting, intact: true, .. }
        ));
    }

    // ── Installing: what was downloaded ─────────────────────────────────────────────────

    #[test]
    fn a_download_that_is_not_the_offered_release_is_refused() {
        // The feed's version and the tarball's are two claims, and only the tarball is signed.
        // Offered 0.2.0, holding 0.1.0: installing it would replace a newer copy with an older one
        // everywhere, and the next check would offer 0.2.0 again, every day.
        let refused = check_unpacked_version("0.2.0", Some("0.1.0"), "0.1.9").unwrap_err();
        assert!(refused.contains("0.2.0 was offered, but the download holds Dibs 0.1.0"), "{refused}");
        assert_eq!(check_unpacked_version("0.2.0", Some("0.2.0"), "0.1.9"), Ok(()));
        assert_eq!(check_unpacked_version("v0.2.0", Some("0.2.0\n"), "0.1.9"), Ok(()), "spelling is not identity");
        assert!(check_unpacked_version("0.2.0", None, "0.1.9").is_err(), "a bundle that will not say is refused");
        assert!(check_unpacked_version("0.2.0", Some("two"), "0.1.9").is_err());
    }

    #[test]
    fn a_download_that_is_not_newer_than_the_running_copy_is_refused() {
        // Exactly the offer, and still not an update: the same version, or an older one.
        assert!(check_unpacked_version("0.1.9", Some("0.1.9"), "0.1.9").unwrap_err().contains("not newer"));
        assert!(check_unpacked_version("0.1.1", Some("0.1.1"), "0.1.9").is_err());
        // Numeric, not lexical: 0.10.0 is after 0.9.0.
        assert_eq!(check_unpacked_version("0.10.0", Some("0.10.0"), "0.9.0"), Ok(()));
        // A release outranks its own pre-release, and a pre-release of the next version outranks
        // this release — semver's order, which is the plugin's.
        assert_eq!(check_unpacked_version("0.2.0", Some("0.2.0"), "0.2.0-beta.2"), Ok(()));
        assert_eq!(check_unpacked_version("0.2.0-beta.2", Some("0.2.0-beta.2"), "0.1.9"), Ok(()));
        assert_eq!(check_unpacked_version("0.2.0-beta.10", Some("0.2.0-beta.10"), "0.2.0-beta.9"), Ok(()));
        assert!(check_unpacked_version("0.2.0-beta.1", Some("0.2.0-beta.1"), "0.2.0").is_err());
    }

    #[test]
    fn build_metadata_is_ordered_as_the_plugin_orders_it_so_an_offer_is_never_refused_daily() {
        // The plugin offers by `semver::Version`'s order, which breaks a tie on build metadata:
        // it offered 0.2.0+2 to 0.2.0+1, and a comparison that ignored the build called it "not
        // newer" — refused, and offered again the next day, for ever.
        assert_eq!(check_unpacked_version("0.2.0+2", Some("0.2.0+2"), "0.2.0+1"), Ok(()));
        assert_eq!(check_unpacked_version("0.2.0+10", Some("0.2.0+10"), "0.2.0+9"), Ok(()), "numerically");
        assert_eq!(check_unpacked_version("0.2.0+1", Some("0.2.0+1"), "0.2.0"), Ok(()), "any build after none");
        // A bundle string without the build is still the release that was offered.
        assert_eq!(check_unpacked_version("0.2.0+2", Some("0.2.0"), "0.2.0+1"), Ok(()));
        assert!(check_unpacked_version("0.2.0+1", Some("0.2.0+1"), "0.2.0+1").is_err(), "the same build");
        assert!(check_unpacked_version("0.2.0+2", Some("0.1.9"), "0.1.0").is_err(), "another release");
    }

    // ── Installing: the swap, and what the handover is given ────────────────────────────

    #[test]
    fn an_update_hands_over_to_the_installed_bundle_with_the_moved_aside_copy_to_come_back_to() {
        // `instance::hand_over` is the only way Dibs restarts. An update replaces this very
        // bundle, so its own fallback (this build, unchanged on disk) is gone; the copy moved
        // aside is what the waiter starts again if the new version never reports capturing.
        let installed = Installed {
            version: "0.2.0".into(),
            bundle: fake_swapped().bundle,
            previous: fake_swapped().previous,
        };
        let reason = format!("installed Dibs {}", installed.version);
        let request = update_handover(&installed, &reason);
        assert_eq!(request.purpose, crate::instance::Purpose::Update);
        assert_eq!(request.successor, installed.bundle.as_path());
        assert_eq!(request.fallback, Some(installed.previous.as_path()));
        assert_eq!(request.reason, "installed Dibs 0.2.0");
        // Both are bundles `open` may be given, or hand_over refuses before stopping anything.
        crate::instance::check_bundle(request.successor).unwrap();
        crate::instance::check_bundle(request.fallback.unwrap()).unwrap();
    }

    /// A directory standing in for an `.app`, with a marker saying which version it is.
    fn bundle_with(dir: &Path, name: &str, version: &str) -> PathBuf {
        let app = dir.join(name);
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        std::fs::write(app.join("Contents/version"), version).unwrap();
        app
    }

    fn version_in(app: &Path) -> Option<String> {
        std::fs::read_to_string(app.join("Contents/version")).ok()
    }

    #[test]
    fn the_swap_moves_the_old_copy_aside_and_the_new_one_into_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let target = bundle_with(dir.path(), "Dibs.app", "0.1.0");
        let new_app = bundle_with(&dir.path().join("download"), "Dibs.app", "0.2.0");
        let previous = dir.path().join("previous/1/Dibs.app");
        swap_in(&new_app, &target, &previous).unwrap();
        assert_eq!(version_in(&target).as_deref(), Some("0.2.0"));
        assert_eq!(version_in(&previous).as_deref(), Some("0.1.0"), "kept, not deleted: it is the fallback");
        assert!(!new_app.exists());
    }

    #[test]
    fn a_swap_that_cannot_move_the_new_copy_in_leaves_the_old_one_in_place() {
        // The plugin's own swap deleted its backup on the way out of a failure like this one,
        // leaving no copy in Applications at all. Ours exchanges nothing, or renames the old
        // copy back — either way the old one is where it was.
        let dir = tempfile::tempdir().unwrap();
        let target = bundle_with(dir.path(), "Dibs.app", "0.1.0");
        let missing = dir.path().join("download/Dibs.app");
        let previous = dir.path().join("previous/1/Dibs.app");
        let err = swap_in(&missing, &target, &previous).unwrap_err();
        assert!(err.contains("could not move the new version into"), "{err}");
        assert_eq!(version_in(&target).as_deref(), Some("0.1.0"));
        assert!(!previous.exists());
    }

    #[test]
    fn the_two_rename_swap_puts_the_old_copy_back_when_the_new_one_will_not_go_in() {
        // The fallback for a volume that cannot exchange, held to the same promise.
        let dir = tempfile::tempdir().unwrap();
        let target = bundle_with(dir.path(), "Dibs.app", "0.1.0");
        let missing = dir.path().join("download/Dibs.app");
        let previous = dir.path().join("previous/1/Dibs.app");
        std::fs::create_dir_all(previous.parent().unwrap()).unwrap();
        let err = swap_by_renames(&missing, &target, &previous).unwrap_err();
        assert!(err.contains("the previous version is back"), "{err}");
        assert_eq!(version_in(&target).as_deref(), Some("0.1.0"));
        assert!(!previous.exists());
        let new_app = bundle_with(&dir.path().join("download"), "Dibs.app", "0.2.0");
        swap_by_renames(&new_app, &target, &previous).unwrap();
        assert_eq!(version_in(&target).as_deref(), Some("0.2.0"));
        assert_eq!(version_in(&previous).as_deref(), Some("0.1.0"));
    }

    /// The exchange is one step, so there is never a moment with no app at `target`; the
    /// step after it — the old copy to `previous` — is the one that can fail, and then the
    /// exchange is made again, back. The fixture is a `previous` folder this account cannot
    /// write (0555), so that rename is refused.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn when_the_old_copy_cannot_be_kept_the_exchange_is_undone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = bundle_with(dir.path(), "Dibs.app", "0.1.0");
        let new_app = bundle_with(&dir.path().join("download"), "Dibs.app", "0.2.0");
        let kept = dir.path().join("previous/1");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o555)).unwrap();
        let previous = kept.join("Dibs.app");

        let swapped = swap_in(&new_app, &target, &previous);
        std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o755)).unwrap();

        let err = swapped.unwrap_err();
        assert!(err.contains("the previous version is back"), "{err}");
        assert_eq!(version_in(&target).as_deref(), Some("0.1.0"));
        assert_eq!(version_in(&new_app).as_deref(), Some("0.2.0"), "the download is where it was");
        assert!(!previous.exists());
    }

    #[test]
    fn a_swap_that_cannot_move_the_old_copy_aside_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let new_app = bundle_with(&dir.path().join("download"), "Dibs.app", "0.2.0");
        let gone = dir.path().join("Dibs.app");
        let previous = dir.path().join("previous/1/Dibs.app");
        let err = swap_in(&new_app, &gone, &previous).unwrap_err();
        assert!(err.contains("could not move"), "{err}");
        assert_eq!(version_in(&new_app).as_deref(), Some("0.2.0"), "the download is untouched");
        assert!(!gone.exists());
    }

    #[test]
    fn a_moved_aside_copy_is_forgotten_only_when_nothing_could_still_need_it() {
        // Deleted, not trashed: it is a copy Dibs made in its own temporary folder, and the
        // Trash would collect a launchable old copy per update. But never the one this process
        // runs from (a fallback the waiter started), never in a session that installed or is
        // handing over (its own copy is the fallback right now).
        let root = Path::new("/private/var/folders/x/T/dibs-previous-version");
        let entries = vec![root.join("1"), root.join("2")];
        let new_build = Path::new("/Applications/Dibs.app/Contents/MacOS/Dibs");
        assert_eq!(forgettable(&entries, new_build, false), entries);
        let fallback = root.join("2/Dibs.app/Contents/MacOS/Dibs");
        assert_eq!(forgettable(&entries, &fallback, false), vec![root.join("1")]);
        assert!(forgettable(&entries, new_build, true).is_empty());
    }

    /// A moved-aside copy laid out for real: `<root>/<id>/Dibs.app/Contents/MacOS/Dibs`.
    fn moved_aside(root: &Path, id: &str) -> PathBuf {
        let macos = root.join(id).join("Dibs.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::write(macos.join("Dibs"), "").unwrap();
        macos.join("Dibs")
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_copy_this_process_runs_from_is_kept_whichever_way_the_temporary_folder_is_spelled() {
        // `temp_dir()` says /var/folders/…, the bundle's own path can say /private/var/folders/…
        // (`/var` is a symlink), and comparing the two as strings let the guard miss — and
        // `remove_dir_all` the directory the running copy was started from.
        let dir = tempfile::tempdir().unwrap();
        let as_var = dir.path().to_path_buf();
        let as_private = std::fs::canonicalize(&as_var).unwrap();
        assert_ne!(as_var, as_private, "the premise: this Mac spells the temporary folder two ways");
        let running = moved_aside(&as_var, "1");
        moved_aside(&as_var, "2");
        let running_private = as_private.join("1/Dibs.app/Contents/MacOS/Dibs");

        // Listed one way, running the other — both ways round.
        let listed_var = vec![as_var.join("1"), as_var.join("2")];
        assert_eq!(forgettable(&listed_var, &running_private, false), vec![as_var.join("2")]);
        let listed_private = vec![as_private.join("1"), as_private.join("2")];
        assert_eq!(forgettable(&listed_private, &running, false), vec![as_private.join("2")]);
    }

    #[test]
    fn a_copy_running_from_where_an_update_moved_it_aside_is_never_offered_an_install() {
        // After an update fails to start, the waiter brings back the moved-aside copy. Offered an
        // update there, it would install into that temporary place, not Applications. It is told
        // what it is and to reinstall instead.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("previous-version");
        let exe = moved_aside(&root, "1");
        let decide = |exe: &Path| {
            install_blocker_for(exe, BuildProfile::Release, BundleVolume::SameAsTemporary, &[root.as_path()])
        };
        assert_eq!(decide(&exe), Err(InstallBlocker::PreviousVersionCopy));
        assert_eq!(
            decide(Path::new("/Applications/Dibs.app/Contents/MacOS/Dibs")),
            Ok(PathBuf::from("/Applications/Dibs.app"))
        );
        // And with the two spellings of the temporary folder mixed, as a real launch can.
        #[cfg(target_os = "macos")]
        {
            let canonical = std::fs::canonicalize(&exe).unwrap();
            assert_eq!(decide(&canonical), Err(InstallBlocker::PreviousVersionCopy));
        }
    }

    #[test]
    fn the_moved_aside_copy_goes_beside_the_history_when_that_is_the_bundles_volume() {
        // Under Application Support it is out of reach of dirhelper, which prunes the temporary
        // folder; the bundle tree keeps its build-date mtimes, so a fallback running for days from
        // $TMPDIR could lose files. Only if it is the same volume, though — the move is a rename.
        let support = Path::new("/Users/me/Library/Application Support/com.ataiva.dibs/previous-version");
        let temp = Path::new("/private/var/folders/x/T/dibs-previous-version");
        assert_eq!(previous_root_for(Some(7), Some(7), support, temp), support);
        assert_eq!(previous_root_for(Some(7), Some(9), support, temp), temp);
        assert_eq!(previous_root_for(None, Some(7), support, temp), temp);
    }

    #[cfg(unix)]
    #[test]
    fn only_real_directories_are_listed_for_deleting_never_a_link() {
        // `read_dir` follows a symlinked root, and `remove_dir_all` on an entry that is a link
        // to somewhere else would empty that somewhere else. The blob sweep skips links for the
        // same reason (`store::clips`); so does this.
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("keep")).unwrap();

        let root = dir.path().join("previous-version.noindex");
        std::fs::create_dir_all(root.join("1/Dibs.app")).unwrap();
        symlink(&elsewhere, root.join("2")).unwrap();
        std::fs::write(root.join("stray-file"), "").unwrap();
        assert_eq!(previous_versions_in(std::slice::from_ref(&root)), vec![root.join("1")]);

        // A root that is itself a link is not listed at all.
        let linked_root = dir.path().join("linked-root");
        symlink(&elsewhere, &linked_root).unwrap();
        assert!(previous_versions_in(&[linked_root]).is_empty());
        assert!(elsewhere.join("keep").is_dir());
    }

    #[test]
    fn the_moved_aside_copies_are_kept_where_spotlight_does_not_look() {
        // Spotlight lists `.app` bundles under Application Support; a `.noindex` directory is
        // the documented way to keep it out, so the previous version is never offered by name.
        for root in previous_version_roots(Path::new("/Users/me/Library/Application Support/com.ataiva.dibs")) {
            assert!(root.to_string_lossy().ends_with(".noindex"), "{}", root.display());
        }
    }

    #[test]
    fn the_moved_aside_copy_outlives_everything_the_waiter_could_need_it_for() {
        // The waiter may wait for this process to exit, then for the successor to report, then
        // a grace period, before it starts the fallback. Forgetting before all three have passed
        // could delete the copy it is about to open.
        use crate::instance::{GRACE, PREDECESSOR_EXIT_DEADLINE, READY_TIMEOUT};
        assert!(FORGET_PREVIOUS_AFTER > PREDECESSOR_EXIT_DEADLINE + READY_TIMEOUT + GRACE);
    }

    // ── What release.sh publishes, read by the plugin that will read it ─────────────────

    #[test]
    fn the_latest_json_release_sh_writes_is_one_the_plugin_reads_for_both_kinds_of_mac() {
        // `scripts/lib/fixtures/latest.json` is byte-for-byte what `release-manifest.mjs`
        // writes (its own test pins that), so this parses the real output with the real
        // deserializer. If the two disagree — a renamed key, a non-RFC-3339 date, an Intel Mac
        // with no entry — every installed copy would fail its check with `BadResponse` the day a
        // release went out, and nothing before then would notice.
        let release: tauri_plugin_updater::RemoteRelease =
            serde_json::from_str(include_str!("../../../scripts/lib/fixtures/latest.json")).unwrap();
        assert_eq!(release.version.to_string(), "0.2.0");
        let tarball = "https://github.com/ao/dibs-homebrew-tap/releases/download/v0.2.0/Dibs.app.tar.gz";
        // The plugin looks up `darwin-<arch>-app` first and then `darwin-<arch>`; the second is
        // what we write, once per architecture, both pointing at the one universal tarball.
        for target in ["darwin-aarch64", "darwin-x86_64"] {
            assert_eq!(release.download_url(target).unwrap().as_str(), tarball, "{target}");
            assert_eq!(
                release.signature(target).unwrap(),
                include_str!("../../../scripts/lib/fixtures/payload.txt.sig").trim(),
                "{target}: the signature is the .sig file's text, which is what the plugin decodes"
            );
        }
        assert!(release.pub_date.is_some(), "a pub_date that did not parse would be an error, not None");
    }

    #[test]
    fn the_update_endpoint_carries_nothing_about_this_mac() {
        // The setting's tooltip says not even the running version is sent. That is true only
        // while the endpoint has no `{{current_version}}`, `{{target}}`, `{{arch}}` or
        // `{{bundle_type}}` in it — the plugin substitutes all four — so the promise is pinned
        // to the file that could break it.
        let conf: serde_json::Value = serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
        let endpoints = conf["plugins"]["updater"]["endpoints"].as_array().unwrap();
        assert_eq!(endpoints.len(), 1, "release.sh derives the one base URL from the one endpoint");
        let endpoint = endpoints[0].as_str().unwrap();
        assert!(endpoint.starts_with("https://"), "{endpoint}");
        assert!(!endpoint.contains("{{") && !endpoint.contains("%7B%7B"), "{endpoint}");
        assert!(!endpoint.contains('?'), "no query string either: {endpoint}");
    }

    #[test]
    fn the_wire_shape_is_what_the_surface_reads() {
        // Pinned because the TypeScript side switches on these strings; a renamed variant
        // would render as "unknown" rather than fail to compile.
        let status = UpdateStatus {
            current_version: "0.1.0".into(),
            automatic: true,
            checking: false,
            last_check: Some(LastCheck {
                at_ms: 5,
                result: CheckResult::Failed {
                    failure: CheckFailure::NoRelease,
                    detail: "404".into(),
                },
            }),
            available: None,
            install: InstallPhase::Downloading { percent: Some(3) },
            installed: Some("0.2.0".into()),
            install_blocker: Some(InstallBlocker::ReadOnlyVolume),
            dismissed: false,
        };
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["currentVersion"], "0.1.0");
        assert_eq!(json["lastCheck"]["atMs"], 5);
        assert_eq!(json["lastCheck"]["result"]["kind"], "failed");
        assert_eq!(json["lastCheck"]["result"]["failure"], "noRelease");
        assert_eq!(json["install"]["state"], "downloading");
        assert_eq!(json["install"]["percent"], 3);
        assert_eq!(json["installBlocker"], "readOnlyVolume");
        assert_eq!(json["installed"], "0.2.0");
    }
}
