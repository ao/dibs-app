//! The effectful half of `updates`: tauri-plugin-updater behind [`UpdateSource`], the check that
//! a download is signed by the same identity as the running copy, and the swap that installs it.
//! The restart is not here: an installed update hands over through `crate::instance::hand_over`,
//! the only way Dibs restarts itself (`ipc::commands::install_update`).
//!
//! Thin on purpose. Everything that is a decision — when to check, whether this copy can be
//! replaced, what a failure means, how the swap is undone — is in `mod.rs` with its tests; what
//! is left here is calls.
//!
//! ## What is used of tauri-plugin-updater 2.12.0, read from its source
//!
//! `Updater::check` and `Update::download`: the second streams the tarball into memory over
//! `reqwest` and verifies its minisign signature against `plugins.updater.pubkey`. **Not
//! `Update::install`**, which renames the running `.app` into a temporary directory and deletes
//! it on return — success or failure — so it leaves no copy for the handover to fall back to,
//! and a failure between its two renames leaves no copy in Applications at all. Instead the
//! tarball is unpacked once, under `std::env::temp_dir()`, the signer check and the version check
//! (`super::check_unpacked_version`) run on those files, and those same files are swapped into
//! place by `super::swap_in` — one atomic exchange with the running copy, which is then moved
//! aside, and the exchange undone if that move fails.
//!
//! **Nothing in that path sets `com.apple.quarantine`**: `reqwest` writes no file; the tarball is
//! written by Dibs, which does not opt into quarantine (below); and the bundler's tarball,
//! written by the `tar` crate, records no extended attributes for `/usr/bin/tar` to restore —
//! so even a tar that carried an archive's quarantine over to what it extracts would have none
//! to carry. A quarantine flag is only ever added by a process that opts in (browsers, Mail,
//! AirDrop, Homebrew), so an update installed this way is never quarantined and Gatekeeper never
//! assesses it — which is what lets a self-signed, un-notarised build update itself at all.
//! `docs/distribution.md` has the rest.
//!
//! The other half of that argument is about Dibs, not the plugin, and it is what a future
//! change could break without touching this file: macOS quarantines *every* file an app writes
//! when its Info.plist sets `LSFileQuarantineEnabled` or the app is sandboxed. Neither is true —
//! the bundle's Info.plist has no such key and the signature carries no entitlements at all — and
//! turning on the App Sandbox would quietly make every update refuse to open.

use super::{InstallFailure, InstallStep, Offer, Swapped, UpdateSource};
use super::CheckFailure;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Error as UpdaterError, Update, UpdaterExt};

/// A check is one small JSON file; thirty seconds is generous and bounds a hung connection.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// The tarball is ~15 MB. Ten minutes covers a slow hotel connection and still ends.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Set the moment this process starts swapping an update in. From then on its moved-aside copy
/// is the handover's fallback — or, if the handover could not start, the bundle this very
/// process is running from — so nothing in this session may forget it.
static INSTALLED_THIS_SESSION: AtomicBool = AtomicBool::new(false);

pub struct PluginSource {
    app: AppHandle,
    /// The plugin's `Update` from the last check — it carries the URL and signature the
    /// install needs, and `latest.json` is not fetched a second time to rebuild it.
    pending: Mutex<Option<Update>>,
    /// The running `.app`, when there is one (see `install_blocker_for`).
    bundle: Option<PathBuf>,
    /// Dibs's own data directory, beside which a moved-aside copy is kept when it can be
    /// (`super::previous_root_for`).
    app_config_dir: PathBuf,
    /// What asks a failed check's status code again (`super::endpoint_status`): the one HTTP
    /// adapter. `None` if it could not be built, and then a non-2xx stays "no release".
    probe: Option<std::sync::Arc<dyn crate::ai::provider::HttpTransport>>,
}

impl PluginSource {
    pub fn new(app: AppHandle, bundle: Option<PathBuf>, app_config_dir: PathBuf) -> Self {
        let probe = crate::ai::transport::ReqwestTransport::new()
            .map(|t| std::sync::Arc::new(t) as std::sync::Arc<dyn crate::ai::provider::HttpTransport>)
            .map_err(|e| tracing::warn!("updates: no client to ask a failed check's status with: {e}"))
            .ok();
        Self {
            app,
            pending: Mutex::new(None),
            bundle,
            app_config_dir,
            probe,
        }
    }
}

/// The device a path is on, for "is this the same volume" without a `df`.
fn device_of(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|metadata| metadata.dev())
}

#[async_trait::async_trait]
impl UpdateSource for PluginSource {
    async fn check(&self) -> Result<Option<Offer>, (CheckFailure, String)> {
        let updater = self
            .app
            .updater_builder()
            .timeout(CHECK_TIMEOUT)
            .build()
            .map_err(|e| (super::check_failure_of(&e), e.to_string()))?;
        let (failure, said) = match updater.check().await {
            Ok(Some(update)) => {
                let offer = Offer {
                    version: update.version.clone(),
                    notes: update.body.clone(),
                };
                *self.pending.lock().unwrap() = Some(update);
                return Ok(Some(offer));
            }
            Ok(None) => {
                *self.pending.lock().unwrap() = None;
                return Ok(None);
            }
            // Read into owned values here, so the plugin's error is not held across the await below.
            Err(e) => (super::check_failure_of(&e), e.to_string()),
        };
        // Every non-2xx is `ReleaseNotFound`, with the status logged and dropped — and a 404 waits
        // a day where a 503 or a 429 should not. So only then, the status is asked for.
        if failure != CheckFailure::NoRelease || self.probe.is_none() {
            return Err((failure, said));
        }
        let status = self.endpoint_status().await;
        let detail = match status {
            Some(code) => format!("{said} (HTTP {code})"),
            None => format!("{said} (no answer on a second request)"),
        };
        Err((super::check_failure_for_status(status), detail))
    }

    async fn install(
        &self,
        version: &str,
        progress: &(dyn Fn(InstallStep) + Send + Sync),
    ) -> Result<Swapped, (InstallFailure, String)> {
        let Some(bundle) = self.bundle.clone() else {
            return Err((InstallFailure::NotInstallable, "not running from an app bundle".into()));
        };
        let pending = self.pending.lock().unwrap().clone();
        let Some(mut update) = pending.filter(|u| u.version == version) else {
            return Err((
                InstallFailure::Install,
                format!("no download is pending for {version} — check for updates again"),
            ));
        };
        update.timeout = Some(DOWNLOAD_TIMEOUT);

        let mut received: u64 = 0;
        let bytes = update
            .download(
                |chunk, total| {
                    received = received.saturating_add(chunk as u64);
                    progress(InstallStep::Downloading {
                        percent: percent_of(received, total),
                    });
                },
                || {},
            )
            .await
            .map_err(|e| (classify_install(&e), e.to_string()))?;

        progress(InstallStep::Installing);
        // The old copy goes to a directory of its own beside the history, or under the
        // temporary folder when the history is on another volume (`super::previous_root_for`):
        // a rename either way, out of Applications and in a `.noindex` directory so Spotlight
        // does not list it, and kept as the handover's fallback until a later launch forgets it.
        let [support_root, temp_root] = super::previous_version_roots(&self.app_config_dir);
        let root = super::previous_root_for(
            bundle.parent().and_then(device_of),
            device_of(&self.app_config_dir),
            &support_root,
            &temp_root,
        );
        let previous = root
            .join(uuid::Uuid::now_v7().to_string())
            .join(bundle.file_name().unwrap_or_else(|| "Dibs.app".as_ref()));
        // Off the async runtime: unpacking 30 MB and running `codesign --deep` take seconds.
        let offered = version.to_string();
        tauri::async_runtime::spawn_blocking(move || {
            let scratch = Scratch::new().map_err(|e| (InstallFailure::Install, e.to_string()))?;
            let new_app = unpack_and_check(&bytes, &bundle, &scratch.path)?;
            // The signature says who published the tarball, not which release it is.
            super::check_unpacked_version(&offered, bundle_version(&new_app).as_deref(), env!("CARGO_PKG_VERSION"))
                .map_err(|e| (InstallFailure::WrongVersion, e))?;
            // Asked again here, not only when the install began: a newer build launched during
            // the download starts a handover that owns the exit, and swapping the bundle under
            // it would hand it a successor that is not the build it was asked for.
            if crate::instance::is_handing_over() {
                return Err((
                    InstallFailure::AlreadyRestarting,
                    "a handover to another build began during the download".into(),
                ));
            }
            INSTALLED_THIS_SESSION.store(true, Ordering::SeqCst);
            super::swap_in(&new_app, &bundle, &previous).map_err(|e| (InstallFailure::Install, e))?;
            // What the plugin's own install did last: a fresh mtime on the bundle, so Finder and
            // LaunchServices show the new version rather than a cached one. The bundle directory
            // only — the executable keeps its own, which `instance::decide` compares.
            let _ = Command::new("/usr/bin/touch").arg("-c").arg(&bundle).status();
            Ok(Swapped { bundle, previous })
        })
        .await
        .map_err(|e| (InstallFailure::Install, e.to_string()))?
    }

    fn bundle_intact(&self) -> bool {
        self.bundle
            .as_deref()
            .is_some_and(|bundle| bundle.join("Contents/Info.plist").is_file())
    }
}

impl PluginSource {
    /// The status code of the update endpoint, asked once more ([`super::endpoint_status`]),
    /// within the check's own timeout. `None` without a transport, as without an answer.
    async fn endpoint_status(&self) -> Option<u16> {
        let endpoint = {
            let config = self.app.config();
            config.plugins.0.get("updater")?.get("endpoints")?.get(0_usize)?.as_str()?.to_string()
        };
        let transport = self.probe.as_ref()?;
        tokio::time::timeout(CHECK_TIMEOUT, super::endpoint_status(transport.as_ref(), &endpoint))
            .await
            .ok()
            .flatten()
    }
}

fn classify_install(error: &UpdaterError) -> InstallFailure {
    match error {
        UpdaterError::Minisign(_)
        | UpdaterError::Base64(_)
        | UpdaterError::SignatureUtf8(_)
        | UpdaterError::SignedVersionMismatch { .. }
        | UpdaterError::MissingSignedVersion => InstallFailure::Signature,
        UpdaterError::Reqwest(_) | UpdaterError::Network(_) => InstallFailure::Download,
        _ => InstallFailure::Install,
    }
}

/// `received` of `total`, as a whole percent; `None` with no `Content-Length`.
fn percent_of(received: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|t| *t > 0)?;
    Some((received.min(total).saturating_mul(100) / total) as u8)
}

// ── The same-signer check ─────────────────────────────────────────────────────────────────────

/// The requirement the running copy was granted Accessibility under, if it has a stable one.
///
/// `codesign -d -r-` prints `designated => identifier "com.ataiva.dibs" and certificate leaf =
/// H"…"` for a certificate-signed bundle. An ad-hoc copy's requirement is its own `cdhash`,
/// which no other build can ever satisfy and which no grant survives anyway — so for it there
/// is nothing to preserve and this returns `None`.
fn pinnable_requirement(codesign_output: &str) -> Option<String> {
    let requirement = codesign_output
        .lines()
        .find_map(|line| line.trim().strip_prefix("designated => "))?
        .trim();
    (requirement.contains("certificate") || requirement.contains("anchor"))
        .then(|| requirement.to_string())
}

/// Refuse a download whose app is not code-signed by the identity this copy was granted
/// Accessibility under.
///
/// The minisign check above proves the tarball came from whoever holds the update key. It does
/// not prove the app inside is signed by **Dibs Signing**: a release built on a machine without
/// the identity comes out ad-hoc signed (Tauri's bundler signs nothing without one, and the
/// linker's ad-hoc signature is all that is left). Installing that would keep every feature
/// except paste-back, which would stop working with nothing on screen to say why — the exact
/// failure the brief for this module was written around. `scripts/release.sh` refuses to
/// publish such a build; this is the same rule at the other end, for the release that slips.
///
/// Unpacks into `scratch` and returns the `.app` it checked, so the files installed are the
/// files that passed — not a second extraction of the same bytes.
fn unpack_and_check(tarball: &[u8], running: &Path, scratch: &Path) -> Result<PathBuf, (InstallFailure, String)> {
    let io = |e: std::io::Error| (InstallFailure::Install, e.to_string());

    let archive = scratch.join("update.app.tar.gz");
    let unpacked = scratch.join("unpacked");
    std::fs::write(&archive, tarball).map_err(io)?;
    std::fs::create_dir(&unpacked).map_err(io)?;
    run("/usr/bin/tar", &["-xzf".as_ref(), archive.as_os_str(), "-C".as_ref(), unpacked.as_os_str()])
        .map_err(|e| (InstallFailure::Install, format!("could not unpack the update: {e}")))?;
    let new_app = std::fs::read_dir(&unpacked)
        .map_err(io)?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        // `._Dibs.app` is an AppleDouble sidecar a Finder-made archive can carry; skip it.
        // Whichever `.app` it is, by its extension alone: the release's is `Dibs.app`, the
        // running copy's may be named anything, and nothing here splits a name at its space.
        .find(|path| {
            path.extension().is_some_and(|ext| ext == "app")
                && !path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("._"))
        })
        .ok_or_else(|| (InstallFailure::Install, "the update contains no .app".to_string()))?;

    let running_requirement = run("/usr/bin/codesign", &["-d".as_ref(), "-r-".as_ref(), running.as_os_str()])
        .ok()
        .and_then(|out| pinnable_requirement(&out));
    check_signer(&new_app, running_requirement.as_deref())?;
    Ok(new_app)
}

/// The `CFBundleShortVersionString` of the `.app` at `app` — the version Cargo stamped into the
/// bundle — read with PlistBuddy, as `install.sh` reads it. `None` when there is none to read.
fn bundle_version(app: &Path) -> Option<String> {
    let plist = app.join("Contents/Info.plist");
    run(
        "/usr/libexec/PlistBuddy",
        &["-c".as_ref(), "Print :CFBundleShortVersionString".as_ref(), plist.as_os_str()],
    )
    .ok()
    .map(|out| out.trim().to_string())
    .filter(|v| !v.is_empty())
}

/// `codesign --verify --deep --strict`, and with a requirement, `-R =<requirement>` too.
///
/// Its own function so the argument can be tested both ways: a malformed `-R` makes codesign
/// refuse everything, which would be indistinguishable from a wrong signer and would stop every
/// update. `-R` and `=…` are two arguments; `-R=…` would hand codesign `==…`, a syntax error.
fn check_signer(new_app: &Path, requirement: Option<&str>) -> Result<(), (InstallFailure, String)> {
    let mut verify: Vec<OsString> = vec!["--verify".into(), "--deep".into(), "--strict".into()];
    if let Some(requirement) = requirement {
        verify.push("-R".into());
        verify.push(format!("={requirement}").into());
    }
    verify.push(new_app.as_os_str().to_owned());
    let args: Vec<&std::ffi::OsStr> = verify.iter().map(OsString::as_os_str).collect();
    run("/usr/bin/codesign", &args).map(|_| ()).map_err(|e| {
        (
            InstallFailure::WrongSigner,
            match requirement {
                Some(requirement) => format!("the new app does not satisfy `{requirement}`: {e}"),
                None => format!("the new app's signature is not valid: {e}"),
            },
        )
    })
}

/// Which [`super::BundleVolume`] `path` is on.
///
/// `df -P` names the mount point (through `statfs`, so `/Applications` resolves to the Data
/// volume it is firmlinked onto) for the bundle and for `std::env::temp_dir()`, and `mount` says
/// how the bundle's is mounted. The decisions are pure functions in `mod.rs` with real output as
/// their fixtures; any tool failing answers "same as temporary", so the worst case is an install
/// that fails at the swap with "nothing was changed".
pub(crate) fn bundle_volume(path: &Path) -> super::BundleVolume {
    let mount_point_of = |path: &Path| {
        run("/bin/df", &["-P".as_ref(), path.as_os_str()])
            .ok()
            .and_then(|df| super::mount_point_in_df_output(&df))
    };
    let bundle_mount = mount_point_of(path);
    let read_only = bundle_mount
        .as_deref()
        .is_some_and(|point| run("/sbin/mount", &[]).is_ok_and(|mounts| super::mount_is_read_only(&mounts, point)));
    super::classify_volume(bundle_mount.as_deref(), mount_point_of(&std::env::temp_dir()).as_deref(), read_only)
}

/// A temporary directory removed on drop. `tempfile` is a dev-dependency only here.
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("dibs-update-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&path)?;
        Ok(Self { path })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Our own scratch copy of a download, never anything the user made.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Run a system tool to completion; its combined output on success, the reason otherwise.
fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.success() {
        Ok(text)
    } else {
        Err(format!("{} ({})", text.trim(), output.status))
    }
}

// ── Wiring ────────────────────────────────────────────────────────────────────────────────────

/// Build the updater, manage it as `Arc<Updates>`, start the schedule, and arrange for the copies
/// earlier updates moved aside to be forgotten. Called once from `lib.rs`'s macOS setup, after
/// capture has started.
pub fn start(app: &AppHandle, settings: std::sync::Arc<crate::settings::Settings>) {
    use std::sync::Arc;

    // Resolved, so every comparison below — with the moved-aside roots, with Cargo's layout —
    // sees one spelling of the path (`/private/var`, not `/var`).
    let app_config_dir = crate::data_dir::current(app).unwrap_or_else(|_| std::env::temp_dir());
    let roots = super::previous_version_roots(&app_config_dir);
    let target = std::env::current_exe()
        .map(|exe| std::fs::canonicalize(&exe).unwrap_or(exe))
        .map_err(|_| super::InstallBlocker::NotABundle)
        .and_then(|exe| {
            let volume = super::bundle_of(&exe)
                .map_or(super::BundleVolume::SameAsTemporary, |bundle| bundle_volume(&bundle));
            let roots: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
            super::install_blocker_for(&exe, super::BuildProfile::CURRENT, volume, &roots)
        })
        // Last: every blocker above is a truer sentence for a copy that also cannot be written.
        .and_then(|bundle| {
            if super::can_replace(&bundle) {
                Ok(bundle)
            } else {
                Err(super::InstallBlocker::NotWritable)
            }
        });
    let blocker = target.as_ref().err().copied();
    if let Some(blocker) = blocker {
        tracing::info!("updates: this copy cannot replace itself ({blocker:?})");
    }
    let source = Arc::new(PluginSource::new(app.clone(), target.ok(), app_config_dir));
    let emitter = app.clone();
    let updates = Arc::new(super::Updates::new(
        source,
        settings,
        app.package_info().version.to_string(),
        blocker,
        move |status| {
            crate::ipc::events::emit(
                &emitter,
                crate::ipc::events::DibsEvent::UPDATE_STATUS,
                status.clone(),
            )
        },
    )
    // A handover already under way owns the exit; an install must not start another.
    .with_restart_guard(crate::instance::is_handing_over));
    app.manage(updates.clone());
    // A development build never checks on its own (`Updates::schedules_checks` refuses too);
    // not spawning the loop at all keeps it from even waking.
    if blocker != Some(super::InstallBlocker::DevelopmentBuild) {
        super::spawn_scheduler(updates);
    }

    let args: Vec<String> = std::env::args().collect();
    let fallback_launch = crate::instance::is_waiters_fallback(&args);
    let forgetting = std::thread::Builder::new().name("dibs-forget-previous".into()).spawn(move || {
        std::thread::sleep(super::FORGET_PREVIOUS_AFTER);
        forget_previous_versions(&roots, fallback_launch);
    });
    if let Err(e) = forgetting {
        tracing::warn!("updates: could not schedule forgetting previous versions: {e}");
    }
}

/// Delete the copies earlier updates moved aside, once nothing can still need them
/// ([`super::forgettable`]).
///
/// Deleted rather than trashed: each is a copy Dibs made itself, in its own data directory or
/// its temporary folder, never something the user made or put there, and the Trash would
/// otherwise collect a launchable old copy on every update — one Spotlight could still offer.
/// The release it came from is still downloadable.
fn forget_previous_versions(roots: &[PathBuf], fallback_launch: bool) {
    let entries = super::previous_versions_in(roots);
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let keep_all =
        fallback_launch || INSTALLED_THIS_SESSION.load(Ordering::SeqCst) || crate::instance::is_handing_over();
    for entry in super::forgettable(&entries, &exe, keep_all) {
        match std::fs::remove_dir_all(&entry) {
            Ok(()) => tracing::info!("updates: forgot the previous version at {}", entry.display()),
            Err(e) => tracing::warn!("updates: could not remove {}: {e}", entry.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_certificate_signed_copy_pins_its_own_requirement_and_an_ad_hoc_one_pins_nothing() {
        // The output `codesign -d -r-` gave for last session's hand-signed universal build.
        let signed = "Executable=/Volumes/Dibs/Dibs.app/Contents/MacOS/Dibs\n\
                      designated => identifier \"com.ataiva.dibs\" and certificate leaf = H\"b20f65407a56828ca8b51722fe6c39fe00b7f573\"\n";
        assert_eq!(
            pinnable_requirement(signed).as_deref(),
            Some("identifier \"com.ataiva.dibs\" and certificate leaf = H\"b20f65407a56828ca8b51722fe6c39fe00b7f573\"")
        );
        // An ad-hoc signature's requirement is its own hash. Pinning it would refuse every
        // future release forever, and there is no grant to protect.
        let ad_hoc = "designated => cdhash H\"0123456789abcdef0123456789abcdef01234567\"\n";
        assert_eq!(pinnable_requirement(ad_hoc), None);
        assert_eq!(pinnable_requirement("code object is not signed at all"), None);
    }

    #[test]
    fn progress_is_a_whole_percent_and_absent_without_a_length() {
        assert_eq!(percent_of(0, Some(200)), Some(0));
        assert_eq!(percent_of(100, Some(200)), Some(50));
        assert_eq!(percent_of(250, Some(200)), Some(100), "never past 100");
        assert_eq!(percent_of(10, None), None);
        assert_eq!(percent_of(10, Some(0)), None, "a zero length is not a division");
    }

    /// The bundle's name as the release names it, `productName` in `tauri.conf.json`.
    const APP: &str = "Dibs.app";

    /// An ad-hoc-signed `com.ataiva.dibs` around a copy of `/usr/bin/true`: a real Mach-O with a
    /// modern signature, built with nothing but the system's own tools, so the pin can be tested
    /// on any Mac with no compiler and no keychain. Named exactly as the release names it, so
    /// `codesign` and `tar` are handed the shipped name in every test that uses it.
    fn ad_hoc_app(dir: &Path) -> PathBuf {
        let app = dir.join(APP);
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::copy("/usr/bin/true", app.join("Contents/MacOS/Dibs")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict>\
             <key>CFBundleExecutable</key><string>Dibs</string>\
             <key>CFBundleIdentifier</key><string>com.ataiva.dibs</string>\
             <key>CFBundlePackageType</key><string>APPL</string></dict></plist>",
        )
        .unwrap();
        let signed = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&app)
            .output()
            .unwrap();
        assert!(signed.status.success(), "{}", String::from_utf8_lossy(&signed.stderr));
        app
    }

    #[test]
    fn the_signer_pin_accepts_an_app_its_requirement_covers() {
        // The positive half the pin never had: a malformed `-R` argument — a stray `=`, lost
        // quoting — makes codesign refuse *everything*, which would look exactly like a wrong
        // signer and stop every update. `identifier "com.ataiva.dibs"` is a requirement an
        // ad-hoc app can satisfy, so this proves the argument itself is well formed.
        let dir = tempfile::tempdir().unwrap();
        let app = ad_hoc_app(dir.path());
        assert_eq!(check_signer(&app, Some("identifier \"com.ataiva.dibs\"")), Ok(()));
    }

    #[test]
    fn the_signer_pin_refuses_an_app_its_requirement_does_not_cover() {
        let dir = tempfile::tempdir().unwrap();
        let app = ad_hoc_app(dir.path());
        let err = check_signer(&app, Some("identifier \"com.ataiva.dibs\" and anchor apple")).unwrap_err();
        assert_eq!(err.0, InstallFailure::WrongSigner);
        assert!(err.1.contains("anchor apple"), "the detail names the requirement: {}", err.1);
    }

    #[test]
    fn the_signer_check_pins_the_running_copys_own_requirement_end_to_end() {
        // Calculator stands in for "the running copy": a certificate-signed bundle every Mac
        // has. Its requirement is read with `codesign -d -r-`, pinned, and an app it does not
        // cover is refused for that reason — the whole path `install` takes, with no fixture.
        let calculator = Path::new("/System/Applications/Calculator.app");
        let out = run("/usr/bin/codesign", &["-d".as_ref(), "-r-".as_ref(), calculator.as_os_str()]).unwrap();
        assert_eq!(
            pinnable_requirement(&out).as_deref(),
            Some("identifier \"com.apple.calculator\" and anchor apple")
        );
        let dir = tempfile::tempdir().unwrap();
        ad_hoc_app(dir.path());
        let tarball = dir.path().join("t.tar.gz");
        assert!(Command::new("/usr/bin/tar")
            .env("COPYFILE_DISABLE", "1")
            .args(["-czf", tarball.to_str().unwrap(), "-C", dir.path().to_str().unwrap(), APP])
            .status()
            .unwrap()
            .success());
        let scratch = tempfile::tempdir().unwrap();
        let err = unpack_and_check(&std::fs::read(&tarball).unwrap(), calculator, scratch.path()).unwrap_err();
        assert_eq!(err.0, InstallFailure::WrongSigner);
        assert!(err.1.contains("com.apple.calculator"), "{}", err.1);
    }

    #[test]
    fn the_volume_probe_tells_the_three_kinds_of_volume_apart_on_this_mac() {
        // Run for real, on volumes every Mac has. `/Applications` is a firmlink onto the Data
        // volume, where the temporary folder is too — the one place the swap works.
        // `/System` is on the sealed, read-only root (and `/` is a prefix of everything, which
        // is why a path-prefix match against the mount table gets /Applications wrong).
        // Preboot is writable and a different volume: the stand-in for an external drive.
        use super::super::BundleVolume;
        assert_eq!(bundle_volume(Path::new("/Applications")), BundleVolume::SameAsTemporary);
        assert_eq!(bundle_volume(Path::new("/System/Applications")), BundleVolume::ReadOnly);
        assert_eq!(bundle_volume(Path::new("/System/Volumes/Preboot")), BundleVolume::Elsewhere);
        assert_eq!(
            bundle_volume(Path::new("/nowhere/at/all")),
            BundleVolume::SameAsTemporary,
            "unknown fails towards installable"
        );
    }

    #[test]
    fn the_bundle_version_is_read_from_the_apps_own_info_plist() {
        // What `check_unpacked_version` is given: the version the bundle says it is, not the one
        // the feed said it would be.
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Dibs.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict>\
             <key>CFBundleShortVersionString</key><string>0.1.1</string></dict></plist>",
        )
        .unwrap();
        assert_eq!(bundle_version(&app).as_deref(), Some("0.1.1"));
        assert_eq!(bundle_version(&dir.path().join("Missing.app")), None);
    }

    #[test]
    fn the_signer_check_refuses_an_archive_that_holds_no_app() {
        // The one end-to-end path a unit test can take without a signing identity: a real
        // tarball, really unpacked, with nothing in it to install.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README"), "not an app").unwrap();
        let tarball = dir.path().join("t.tar.gz");
        let status = Command::new("/usr/bin/tar")
            .env("COPYFILE_DISABLE", "1")
            .args(["-czf", tarball.to_str().unwrap(), "-C", dir.path().to_str().unwrap(), "README"])
            .status()
            .unwrap();
        assert!(status.success());
        let bytes = std::fs::read(&tarball).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let err = unpack_and_check(&bytes, Path::new("/Applications/Dibs.app"), scratch.path()).unwrap_err();
        assert_eq!(err.0, InstallFailure::Install);
        assert!(err.1.contains("no .app"), "{}", err.1);
    }

    #[test]
    fn the_signer_check_refuses_an_unsigned_app() {
        // An `.app` with no signature at all must not pass, pinned requirement or not.
        let dir = tempfile::tempdir().unwrap();
        let macos = dir.path().join("Dibs.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::write(macos.join("Dibs"), "#!/bin/sh\n").unwrap();
        std::fs::write(
            dir.path().join("Dibs.app/Contents/Info.plist"),
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict>\
             <key>CFBundleExecutable</key><string>Dibs</string>\
             <key>CFBundleIdentifier</key><string>com.ataiva.dibs</string></dict></plist>",
        )
        .unwrap();
        let tarball = dir.path().join("t.tar.gz");
        assert!(Command::new("/usr/bin/tar")
            .env("COPYFILE_DISABLE", "1")
            .args(["-czf", tarball.to_str().unwrap(), "-C", dir.path().to_str().unwrap(), "Dibs.app"])
            .status()
            .unwrap()
            .success());
        let bytes = std::fs::read(&tarball).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let err = unpack_and_check(&bytes, Path::new("/nonexistent/Dibs.app"), scratch.path()).unwrap_err();
        assert_eq!(err.0, InstallFailure::WrongSigner, "{}", err.1);
    }
}
