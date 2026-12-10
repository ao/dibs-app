//! "Launch at login": `general.launchAtLogin`, carried to tauri-plugin-autostart.
//!
//! The setting was in the schema, the switch in General, a promise in the Permissions pane and
//! a LaunchAgent in the cask's uninstall — and nothing read it. The plugin was registered
//! (`lib.rs`) and never called, so the switch saved a value and did nothing (AGENTS.md §1.1).
//!
//! The plugin's macOS launcher (`MacosLauncher::LaunchAgent`, through `auto-launch` 0.5.0) writes
//! `~/Library/LaunchAgents/<name>.plist`, labelled `<name>`, whose one program argument is the
//! running executable, canonicalised — so **which copy writes it is the decision**, and it is the
//! pure half here ([`standing_of`], [`step`]):
//!
//! - An installed copy ([`Standing::Owner`]) keeps the agent pointed at itself at every launch,
//!   so a copy of Dibs moved to another folder, or replaced by an update, starts from where
//!   it is.
//! - A development build ([`Standing::OnRequest`]) writes it only when its own switch is
//!   flipped. Every worktree build shares the installed copy's `settings.json`; one that
//!   rewrote the agent at launch would start a stale build directory at the next login.
//! - A copy that is not where it will be next time ([`Standing::Never`]): the previous version
//!   an update moved aside (which a later launch deletes), a translocated or disk-image copy, a
//!   bare `target/debug/dibs`. It never points the login item at itself.
//!
//! And nobody touches it while `settings.json` could not be read: the switch then reads as its
//! default, off, and an installed copy would delete the user's login item for it.
//!
//! `<name>` is [`LABEL`], `com.ataiva.dibs`, which `lib.rs` tells the plugin — not the plugin's
//! default, the product name, which would make it "Dibs". Fixed, for three reasons:
//!
//! - it is a reverse-DNS label, as launchd's own are, with no space in it — the default would put
//!   one in the label and in the file's name;
//! - no other vendor's agent is called that, where a product name is a word anyone may use;
//! - a later rename cannot orphan it, as the one at 0.5.0 orphaned the agent 0.4.1 wrote under its
//!   product name.
//!
//! The cask's `uninstall launchctl:` and `zap` name [`LABEL`]'s agent and no other, and this
//! module's tests hold them to it: a label and file name that follow a product name are what the
//! plugin gives any app of that name, and Homebrew removes by name (review S2).
//!
//! `ProcessType` is left unset — the plugin writes the file, in its one fixed shape, so launchd
//! applies its default ("light resource limits") to the app when it starts at login. Setting
//! `Interactive` would mean writing the agent here instead; not done until a copy started at
//! login is measured to be slower than one opened by hand.

use crate::settings::Settings;
use crate::updates::{BuildProfile, InstallBlocker};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The schema key (`settings/schema.rs`).
pub const KEY: &str = "general.launchAtLogin";

/// The login item's launchd label, and its file's name: `~/Library/LaunchAgents/com.ataiva.dibs.plist`.
/// Told to the plugin in `lib.rs` (`.app_name`), and pinned by `tests/identity.rs`: a copy that
/// wrote another would leave this one behind, starting the app at login twice.
pub const LABEL: &str = "com.ataiva.dibs";

/// Whether this copy may point the login item at itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// An installed release: the copy the login item should start.
    Owner,
    /// A development build: only when the user flips the switch in it.
    OnRequest,
    /// Not where it will be at the next login: never.
    Never,
}

/// Why the login item is being looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Launch,
    /// The user flipped the switch.
    Changed,
}

/// What to do to the login item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Enable,
    Disable,
    Leave,
}

/// [`Standing`] from what the updater decides about the same executable: `blocker` is
/// `updates::install_blocker_for` asked as if this were a release (so the path alone decides),
/// and `profile` is the one this process was really compiled in.
pub fn standing_of(blocker: &Result<PathBuf, InstallBlocker>, profile: BuildProfile) -> Standing {
    let installed = match blocker {
        // Copies that cannot update themselves can still start at login from where they are.
        Ok(_) | Err(InstallBlocker::OtherVolume | InstallBlocker::NotWritable) => true,
        // A bundle in a Cargo `target/…/bundle/` directory.
        Err(InstallBlocker::DevelopmentBuild) => false,
        Err(
            InstallBlocker::NotABundle
            | InstallBlocker::Translocated
            | InstallBlocker::ReadOnlyVolume
            | InstallBlocker::PreviousVersionCopy,
        ) => return Standing::Never,
    };
    if installed && profile == BuildProfile::Release {
        Standing::Owner
    } else {
        Standing::OnRequest
    }
}

/// What to do, given the setting, the program the agent on disk starts (`None`: no agent), this
/// executable, its standing and why it is asking. An agent already pointed here is left alone,
/// so a launch writes nothing it does not have to.
pub fn step(wanted: bool, registered: Option<&str>, exe: &str, standing: Standing, trigger: Trigger) -> Step {
    let may_write = match standing {
        Standing::Owner => true,
        Standing::OnRequest => trigger == Trigger::Changed,
        Standing::Never => false,
    };
    if !may_write {
        return Step::Leave;
    }
    match (wanted, registered) {
        (true, Some(program)) if program == exe => Step::Leave,
        (true, _) => Step::Enable,
        (false, Some(_)) => Step::Disable,
        (false, None) => Step::Leave,
    }
}

/// Whether the agent can name `exe` at all. `auto-launch` 0.5.0 writes the path into the plist
/// unescaped (`format!("<string>{}</string>", …)`), so a `&` or a `<` in it — a folder called
/// "Tom & Jerry" — makes a file that is not a property list, and launchd skips it at login with
/// nothing on screen. Refused, and said, rather than written broken.
pub fn agent_can_hold(exe: &str) -> bool {
    !exe.contains(['&', '<'])
}

/// `~/Library/LaunchAgents/<name>.plist` — where `auto-launch` 0.5.0 writes the agent
/// (`AutoLaunch::get_file`), and what the cask's `zap` names. `name` is [`LABEL`].
pub fn agent_path(home: &Path, name: &str) -> PathBuf {
    home.join("Library").join("LaunchAgents").join(format!("{name}.plist"))
}

/// The program an agent `auto-launch` wrote starts: the first `<string>` of its
/// `ProgramArguments`. Read from the text, because it is our own file in the plugin's one fixed
/// shape — not a general plist. A file of another shape reads as some other program or none,
/// which is never the one a test of it looks for.
pub fn registered_program(plist: &str) -> Option<String> {
    let after = plist.split_once("<key>ProgramArguments</key>")?.1;
    let array = after.split_once("<array>")?.1.split_once("</array>")?.0;
    let program = array.split_once("<string>")?.1.split_once("</string>")?.0;
    Some(program.to_string())
}

/// Whether a login item is registered, for the safe mode to hold the switch at: [`LABEL`]'s, the
/// one this app writes. Unheld, the switch read as its default, off, at a launch in the safe mode;
/// the safe mode's first change wrote that into the new settings file; and the next launch took it
/// for the user's choice and removed the login item, with nothing on screen (review M1). Not any
/// other file: a label that is not this one is another app's (review S3).
pub fn registered_for_hold(home: &Path) -> bool {
    agent_path(home, LABEL).exists()
}

/// In the safe mode, hold `general.launchAtLogin` at whether a login item is registered
/// ([`registered_for_hold`]) — for the session, and in the new settings file the safe mode's first
/// change starts, so the next launch does not delete the login item for the switch's default
/// (`Settings::hold_in_safe_mode`). Nothing on an ordinary launch. `home`: `$HOME`.
///
/// Called in `setup` as the settings are loaded, before anything can change one. In [`apply`] it
/// came too late: `apply` runs once the launch has reported capturing ([`after_ready`]), and a
/// change made before then — "Resume capturing", which the safe mode's own alert asks for — wrote
/// the new file without it (review M1).
pub fn hold_in_safe_mode(settings: &Settings, home: Option<&Path>) {
    if settings.unreadable().is_some() {
        let registered = home.is_some_and(registered_for_hold);
        settings.hold_in_safe_mode(KEY, registered.into());
    }
}

/// This copy's standing, decided once — it runs `df` and `mount` on macOS.
static STANDING: OnceLock<(Standing, String)> = OnceLock::new();

fn standing_and_exe(app_config_dir: &Path) -> &'static (Standing, String) {
    STANDING.get_or_init(|| compute(app_config_dir))
}

fn compute(app_config_dir: &Path) -> (Standing, String) {
    {
        // Canonical, as the plugin canonicalises the path it writes.
        let exe = std::env::current_exe().map(|exe| std::fs::canonicalize(&exe).unwrap_or(exe));
        let Ok(exe) = exe else {
            return (Standing::Never, String::new());
        };
        #[cfg(target_os = "macos")]
        let volume = crate::updates::bundle_of(&exe)
            .map_or(crate::updates::BundleVolume::SameAsTemporary, |b| crate::updates::macos::bundle_volume(&b));
        #[cfg(not(target_os = "macos"))]
        let volume = crate::updates::BundleVolume::SameAsTemporary;
        let roots = crate::updates::previous_version_roots(app_config_dir);
        let roots: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
        let blocker = crate::updates::install_blocker_for(&exe, BuildProfile::Release, volume, &roots);
        (standing_of(&blocker, BuildProfile::CURRENT), exe.display().to_string())
    }
}

/// At launch, once `instance::started` has told a waiting predecessor this launch is capturing:
/// the login item brought into line with the setting ([`apply`]), on a thread of its own, because
/// deciding this copy's [`Standing`] runs `df` and `mount`. Not before: a launch the handover's
/// waiter gives up on, replaced by the build before it, would have pointed the login item at
/// itself. What cannot be done is logged, as it was by the first-launch tidy-up this was a step
/// of; changing the switch says it on screen.
pub fn after_ready(app: &tauri::AppHandle) {
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("dibs-login-item".into()).spawn(move || {
        use tauri::Manager;
        let Some(state) = app.try_state::<crate::ipc::commands::AppState>() else {
            return;
        };
        let settings = state.settings.clone();
        if let Some(said) = apply(&app, &settings, Trigger::Launch) {
            tracing::warn!("{said}");
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("could not start bringing the login item into line: {e}");
    }
}

/// Bring the login item into line with the setting, as far as this copy may. `Some` is a
/// sentence for the settings pane: the switch moved and the login item did not.
pub fn apply(app: &tauri::AppHandle, settings: &Settings, trigger: Trigger) -> Option<String> {
    use tauri_plugin_autostart::ManagerExt;

    // While `settings.json` could not be read, `general.launchAtLogin` reads as its default,
    // off — and an installed copy would delete the user's login item at launch for it. So it is
    // left alone; the switch was held at whether one is registered as the settings were loaded
    // ([`hold_in_safe_mode`]).
    if settings.unreadable().is_some() {
        return (trigger == Trigger::Changed).then(|| {
            "Saved for now, but Dibs could not read its settings file, so it leaves the login \
             item as it is until it can."
                .to_string()
        });
    }
    let app_config_dir = crate::data_dir::current(app).ok()?;
    let (standing, exe) = standing_and_exe(&app_config_dir);
    let wanted = settings.get_bool(KEY).unwrap_or(false);
    let agent = std::env::var_os("HOME").map(|home| agent_path(Path::new(&home), LABEL));
    let registered = agent
        .as_deref()
        .and_then(|agent| std::fs::read_to_string(agent).ok())
        .map(|plist| registered_program(&plist).unwrap_or_default());

    let done = match step(wanted, registered.as_deref(), exe, *standing, trigger) {
        Step::Leave => {
            if trigger == Trigger::Changed && *standing == Standing::Never {
                return Some(
                    "Saved, but this copy of Dibs is not an installed app, so it does not change \
                     the login item. The installed copy applies it when it next starts."
                        .into(),
                );
            }
            return None;
        }
        Step::Enable if !agent_can_hold(exe) => {
            let said = format!(
                "Saved, but the login item cannot start Dibs from {exe}: a “&” or “<” in the path \
                 is something it cannot hold. Move Dibs to Applications and switch this on again."
            );
            tracing::warn!("{said}");
            return Some(said);
        }
        Step::Enable => app.autolaunch().enable(),
        Step::Disable => app.autolaunch().disable(),
    };
    match done {
        Ok(()) => {
            tracing::info!("launch at login {}: {exe}", if wanted { "on" } else { "off" });
            None
        }
        Err(e) => {
            tracing::warn!("could not change the login item: {e}");
            Some(format!("Saved, but the login item could not be changed: {e}"))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // Here, inside `mod tests`, and not as a `#[cfg(test)]` item beside the code: the network census
    // (tests/network_calls.rs) reads everything outside a test module as production code, and the
    // plist's DOCTYPE names a URL that is no connection of the app's.
    /// The agent `auto-launch` 0.5.0's `enable` writes for `label` and `program`, byte for byte
    /// (its `macos.rs`, with no argument after the program, which is how this app calls it): what
    /// [`registered_program`] reads.
    pub(crate) fn auto_launch_plist(label: &str, program: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n  <dict>\n  \
             <key>Label</key>\n  <string>{label}</string>\n  <key>ProgramArguments</key>\n  \
             <array><string>{program}</string></array>\n  <key>RunAtLoad</key>\n  <true/>\n  </dict>\n</plist>"
        )
    }

    const APP: &str = "/Applications/Dibs.app/Contents/MacOS/Dibs";

    /// The switch did nothing at all. Now an installed copy turns the agent on and off with it,
    /// and points it at itself whenever it is pointed anywhere else — a moved or updated copy.
    #[test]
    fn an_installed_copy_keeps_the_login_item_pointed_at_itself_and_in_step_with_the_switch() {
        let at = |wanted, registered| step(wanted, registered, APP, Standing::Owner, Trigger::Launch);
        assert_eq!(at(true, None), Step::Enable);
        assert_eq!(at(true, Some(APP)), Step::Leave, "nothing to write");
        assert_eq!(at(true, Some("/Users/me/Applications/Dibs.app/Contents/MacOS/Dibs")), Step::Enable);
        assert_eq!(at(false, Some(APP)), Step::Disable);
        assert_eq!(at(false, None), Step::Leave);
        assert_eq!(step(true, None, APP, Standing::Owner, Trigger::Changed), Step::Enable);
    }

    /// Every worktree build shares the installed copy's settings. One that rewrote the agent at
    /// launch would have the next login start a build directory; the previous version an update
    /// moved aside would have it start a copy a later launch deletes.
    #[test]
    fn a_development_build_writes_it_only_when_asked_and_a_temporary_copy_never_does() {
        let elsewhere = Some("/Users/me/src/dibs/src-tauri/target/debug/bundle/macos/Dibs.app/Contents/MacOS/Dibs");
        assert_eq!(step(true, None, APP, Standing::OnRequest, Trigger::Launch), Step::Leave);
        assert_eq!(step(false, Some(APP), APP, Standing::OnRequest, Trigger::Launch), Step::Leave);
        assert_eq!(step(true, elsewhere, APP, Standing::OnRequest, Trigger::Changed), Step::Enable);
        for trigger in [Trigger::Launch, Trigger::Changed] {
            assert_eq!(step(true, None, APP, Standing::Never, trigger), Step::Leave);
            assert_eq!(step(false, Some(APP), APP, Standing::Never, trigger), Step::Leave);
        }
    }

    #[test]
    fn which_copy_may_own_the_login_item_follows_where_it_runs_from() {
        use BuildProfile::{Debug, Release};
        let ok = Ok(PathBuf::from("/Applications/Dibs.app"));
        assert_eq!(standing_of(&ok, Release), Standing::Owner);
        assert_eq!(standing_of(&Err(InstallBlocker::OtherVolume), Release), Standing::Owner, "an external drive");
        assert_eq!(standing_of(&Err(InstallBlocker::NotWritable), Release), Standing::Owner, "an admin's install");
        assert_eq!(standing_of(&ok, Debug), Standing::OnRequest, "dev-bundle.sh's build");
        assert_eq!(standing_of(&Err(InstallBlocker::DevelopmentBuild), Release), Standing::OnRequest);
        for never in [
            InstallBlocker::PreviousVersionCopy,
            InstallBlocker::Translocated,
            InstallBlocker::ReadOnlyVolume,
            InstallBlocker::NotABundle,
        ] {
            assert_eq!(standing_of(&Err(never), Release), Standing::Never, "{never:?}");
        }
    }

    /// Review M1: a launch that finds `settings.json` unreadable reads the switch as its default,
    /// off. Unheld, the safe mode's first change wrote that into the new settings file, and the next
    /// launch, which could read it, took "off" for the user's choice and removed the login item. So
    /// the switch is held at whether Dibs's own login item is there. A file under another label is
    /// another app's, even one under the name the plugin would give this app by default (review S3).
    #[test]
    fn a_safe_mode_launch_holds_the_switch_at_whether_dibs_s_own_login_item_is_there() {
        use crate::settings::Settings;
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("Library/LaunchAgents")).unwrap();
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let product = conf["productName"].as_str().unwrap();
        let others = auto_launch_plist(product, "/Applications/Other.app/Contents/MacOS/Other");
        std::fs::write(agent_path(home.path(), product), others).unwrap();
        assert!(!registered_for_hold(home.path()), "another app's login item is held for");
        std::fs::write(agent_path(home.path(), LABEL), auto_launch_plist(LABEL, APP)).unwrap();
        assert!(registered_for_hold(home.path()), "Dibs's own login item is not held for");

        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("settings.json"), b"{,}").unwrap();
        let safe = Settings::load(data.path());
        assert!(safe.unreadable().is_some(), "the premise: the safe mode");
        hold_in_safe_mode(&safe, Some(home.path()));
        safe.set("clipboard.sortBy", serde_json::json!("numberOfCopies")).unwrap();

        // The next launch reads the new file, and must not remove the login item for it.
        let next = Settings::load(data.path());
        assert!(next.unreadable().is_none());
        let wanted = next.get_bool(KEY).unwrap_or(false);
        assert!(wanted, "the safe mode wrote the switch off over the user's login item");
        assert_eq!(step(wanted, Some(APP), APP, Standing::Owner, Trigger::Launch), Step::Leave);
    }

    /// Review M1: the hold was placed by `apply`, which runs only once the launch has reported
    /// capturing (`after_ready`), after the safe mode's alert has asked for "Resume capturing", so a
    /// change made first wrote the new settings file without it. It is placed as the settings are
    /// loaded, before anything can change one; and nothing on an ordinary launch.
    #[test]
    fn the_safe_mode_hold_is_placed_as_the_settings_are_loaded() {
        let lib = include_str!("lib.rs");
        let load = lib.find("settings::Settings::load(&config_dir)").expect("setup loads the settings");
        let hold = lib.find("login_item::hold_in_safe_mode(").expect("setup holds the switch");
        let alert = lib.find("startup::warn(startup::for_settings(").expect("the safe mode's alert");
        assert_eq!(lib.matches("login_item::hold_in_safe_mode(").count(), 1);
        assert!(load < hold && hold < alert, "the hold is not between the load and the safe mode's alert");
        let between = &lib[load..hold];
        for change in [".set(", ".set_many(", "set_paused"] {
            assert!(!between.contains(change), "a setting can change before the hold: {change}");
        }

        // A login item the safe mode would hold the switch on for, so "not held" is the hold's
        // own doing: Dibs's own.
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("Library/LaunchAgents")).unwrap();
        std::fs::write(agent_path(home.path(), LABEL), auto_launch_plist(LABEL, APP)).unwrap();
        let data = tempfile::tempdir().unwrap();
        assert!(registered_for_hold(home.path()), "the premise: a login item to hold for");
        let ordinary = crate::settings::Settings::load(data.path());
        hold_in_safe_mode(&ordinary, Some(home.path()));
        assert_eq!(ordinary.get_bool(KEY), Some(false), "an ordinary launch is not held");
    }

    /// The login item points at the copy that writes it, so a launch the handover's waiter gives up
    /// on — one that never reported capturing, replaced by the build before it — must not have
    /// pointed it at itself first. Every call comes after `instance::started` has told the waiter
    /// this launch is capturing, as it did when it was a step of the first-launch tidy-up.
    #[test]
    fn the_login_item_is_brought_into_line_only_after_the_launch_reports_capturing() {
        let lib = include_str!("lib.rs");
        let started = lib.find("instance::started(app.handle());").expect("setup reports capturing");
        let calls: Vec<usize> = lib.match_indices("login_item::after_ready(app.handle())").map(|(at, _)| at).collect();
        assert!(!calls.is_empty(), "setup never brings the login item into line");
        assert!(calls.iter().all(|&at| at > started), "the login item is written before the launch reports capturing");
    }

    #[test]
    fn a_path_the_agent_would_write_broken_is_refused() {
        // `auto-launch` does not escape the path, so the plist it wrote for this one would not
        // parse, and launchd would skip it at every login without a word.
        assert!(!agent_can_hold("/Volumes/Tom & Jerry/Dibs.app/Contents/MacOS/Dibs"));
        assert!(!agent_can_hold("/Users/me/<odd>/Dibs.app/Contents/MacOS/Dibs"));
        assert!(agent_can_hold("/Users/me/My Apps/Dibs.app/Contents/MacOS/Dibs"), "a space is text");
        assert!(agent_can_hold("/Users/o'brien/Applications/Dibs \"2\".app/Contents/MacOS/Dibs"), "quotes are text");
    }

    #[test]
    fn the_program_is_read_from_the_agent_the_plugin_writes() {
        // `auto-launch` 0.5.0's `enable`, verbatim.
        let plist = auto_launch_plist(LABEL, APP);
        assert_eq!(registered_program(&plist).as_deref(), Some(APP), "not the Label's string");
        assert_eq!(registered_program("<plist></plist>"), None);
    }

    /// The cask's `uninstall launchctl:` and `zap` name an agent; they must name the one the
    /// plugin writes — labelled and filed under [`LABEL`] — or `brew uninstall` leaves a login
    /// item that starts nothing. And no other: a label and file name that follow a product name
    /// are what the plugin gives any app of that name, and Homebrew unloads the label and deletes
    /// the plist of that name from every LaunchAgents and LaunchDaemons folder, case-insensitively —
    /// so naming one took another app's login item (review S2). Nor the plugin's default, the
    /// product name: a cask still naming that would mean something still expects the default, and
    /// it unloads and zaps a file nobody writes.
    #[test]
    fn the_casks_uninstall_names_the_agent_the_plugin_writes() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let product = conf["productName"].as_str().unwrap();
        let cask = include_str!("../../packaging/homebrew/Casks/dibs.rb");
        assert_eq!(cask.matches("launchctl:").count(), 1, "one launchctl stanza");
        assert!(
            cask.contains(&format!("uninstall launchctl: \"{LABEL}\",")),
            "the cask unloads other labels, or not this one"
        );

        // Every login item the zap deletes, by the path in its quotes.
        let zap = &cask[cask.find("zap trash:").expect("the cask has a zap")..];
        let agents: Vec<&str> = zap
            .lines()
            .filter_map(|line| line.trim().strip_prefix('"')?.split('"').next())
            .filter(|path| path.starts_with("~/Library/LaunchAgents/"))
            .collect();
        let ours = agent_path(Path::new("~"), LABEL).display().to_string();
        assert_eq!(agents, [ours.as_str()], "the cask zaps another login item, or not this one");

        let default = agent_path(Path::new("~"), product);
        assert!(!cask.contains(&default.display().to_string()), "the cask names the plugin's default, {}", default.display());
    }

    /// Why the label is fixed rather than the plugin's default (the module's docs): the default
    /// is the product name, which has a space in it and is a word another vendor may use, and
    /// changes whenever the product does — which is how 0.4.1's agent was orphaned. A relationship
    /// with the product's name, so a rename that copied it back into the label fails here.
    #[test]
    fn the_login_item_is_a_reverse_dns_label_and_not_the_product_name() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let product = conf["productName"].as_str().unwrap();
        assert_ne!(LABEL, product);
        assert!(!LABEL.contains(char::is_whitespace), "{LABEL}");
        assert!(LABEL.split('.').count() >= 3 && LABEL.split('.').all(|part| !part.is_empty()), "{LABEL}");
        assert_eq!(
            agent_path(Path::new("/Users/me"), LABEL),
            PathBuf::from(format!("/Users/me/Library/LaunchAgents/{LABEL}.plist")),
            "the file is named for the label, as launchd expects"
        );
    }
}
