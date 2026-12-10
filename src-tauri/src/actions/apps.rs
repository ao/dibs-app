//! The application launcher — "I should see apps when I type".
//!
//! ## Why applications are not in the `Registry`
//!
//! The 23 built-ins are a `static` table of pure text transforms: fixed at compile
//! time, tiny, and unconditionally offered whenever the context supports their kind.
//! Applications are none of those things — they are read off the filesystem, there
//! are several hundred of them, and the set changes while Dibs runs. So they enter
//! the palette as an [`ActionSource`] ([`AppCatalog`]) that [`ranking::rank_all`]
//! consults alongside the registry, and `super::ActionSource`'s own docs give the
//! three registry properties that made that the only honest option.
//!
//! The short version of the alternative, which was rejected: registering one action
//! per app would need `Arc<Registry>` to become a lock that every keystroke
//! contends on, would turn two same-named bundles in two search paths into a
//! `RegistryError::DuplicateId` that aborts the rest of the registration, and would
//! put every application into [`ranking::catalog_descriptors`] — which the ⌘K panel
//! fetches whole on open and then narrows locally. That last one is the decisive
//! one: registry membership cannot depend on the filter, and "show me apps only
//! once I have typed something" is a membership rule.
//!
//! ## A launch is `ActionKind::Global`
//!
//! Of the three frozen kinds it is the only one that reads correctly:
//!
//! * Not `Clip`: launching Safari does not operate on the selected clip. (Opening a
//!   clip's *file* in an app does, and that is `file.open` in
//!   [`super::builtin::DEFERRED`] — a different action.)
//! * Not `Query`: `Query` means the typed text is the action's **argument**, and so
//!   a `Query` action survives a fuzzy miss ([`ranking::MatchTier::QueryFallback`]).
//!   For a launch the typed text is the action's **name**: "saf" names Safari.
//!   Making apps `Query` would have two absurd consequences — every one of six
//!   hundred applications would survive any filter that matched nothing, and
//!   `ActionContext::supports` would hide all of them the moment the filter was
//!   empty.
//! * `Global` — "operates on nothing in particular" — is exactly right. The object
//!   is not taken from the palette; it is bound into the action instance, the same
//!   way `case.upper`'s verb is bound into its row. `bucket_for` therefore keeps app
//!   frecency in the global bucket, which is correct: how often you launch Slack has
//!   nothing to do with which clip happened to be highlighted.
//!
//! ## A successful launch returns `Close`
//!
//! [`ActionResult`] is frozen and has no "I launched something" variant. `Close` is
//! not a fallback, it is the right answer: the observable effect on Dibs's own UI
//! is that the palette must get out of the way of the application now taking focus.
//! The others are all wrong, one of them dangerously:
//!
//! * `NewClip` / `ReplaceClip` — `ipc::commands::run_action` writes the clipboard
//!   for both, so launching Safari would overwrite whatever the user had copied
//!   with the word "Safari". In a clipboard manager.
//! * `Toast` / `None` — leave the panel open, floating over the app just launched.
//!
//! No new variant is requested. See the handover report for the argument.
//!
//! ## Discovery: directory reads, no subprocess, no Spotlight
//!
//! [`discover`] is `read_dir` and `stat`, nothing else. A launcher built on `mdfind`
//! inherits every "Spotlight is reindexing" bug, and one built on a subprocess
//! inherits fork cost and environment surprises on a path that runs at startup.
//! `enumeration_never_shells_out` pins it.
//!
//! Discovery never runs on the keystroke path: [`AppCatalog::new`] does no I/O, and
//! [`AppCatalog::refresh`] is a blocking call the caller schedules (at startup, and
//! when [`AppCatalog::is_stale`] says the snapshot has aged past [`STALE_AFTER`]).
//! `candidates` only ever reads the snapshot. A refresh builds its replacement
//! *outside* the lock, so a keystroke never waits on a directory walk.

use super::{permission_name, Action, ActionContext, ActionError, ActionSource, Grants, Result};
use crate::contracts::{ActionKind, ActionResult, Permission};
use async_trait::async_trait;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

/// The id namespace every launch action lives in.
///
/// One namespace, so an id is recognisable on sight in a log or a frecency row, and
/// so the panel can group. `Registry::register`'s id rules also mean the *verb* half
/// may not contain a `.` — which is why [`slug`] exists and why a bundle called
/// `Node.js.app` still produces a registrable id.
pub const NAMESPACE: &str = "app";

/// The icon name a launch row carries, for the panel to map to a glyph.
pub const ICON: &str = "app";

/// The glyph of an application another one keeps for the user in its `Contents/Applications` —
/// Finder's AirDrop, Recents, Network, Computer and iCloud Drive windows. The field puts a System
/// Settings pane of the same name ahead of one (`settingsPanes/sections.ts`): `network` means the
/// Network pane, not a Finder window (re-check #15).
pub const WINDOW_ICON: &str = "window";

/// A window a root bundle keeps that only opens another one it keeps: Finder's "All My Files" opens
/// Recents, so it is one window under two names, and listing both is a duplicate (re-check #15).
const SAME_WINDOW_AS_ANOTHER: &[&str] = &["All My Files"];

/// How deep below a search path a bundle may sit.
///
/// `/Applications/Utilities/Terminal.app` is depth 2 and must be found;
/// `/Applications/Adobe/Photoshop 2026/Photoshop.app` is depth 3 and is how vendor
/// installers really lay themselves out. Deeper than that is a support directory,
/// not an application the user thinks of as installed — and a bound also means a
/// symlink cycle terminates rather than hanging startup.
pub const MAX_DEPTH: usize = 3;

/// How long a snapshot is considered fresh.
///
/// Not a setting: it is not a preference anyone has an opinion about, and the cost
/// of being wrong is one stale row for at most five minutes. Applications appear
/// when something is installed or updated, which is rare enough that polling on
/// panel-open at this interval is indistinguishable from watching the filesystem —
/// see the report for why there is no FSEvents watcher.
pub const STALE_AFTER: Duration = Duration::from_secs(5 * 60);

/// How much of an `Info.plist` is read when looking for a display name.
///
/// Some bundles ship a 100 KB plist. The keys we want are near the top in every
/// real one, and a launcher must not read megabytes to learn 600 short strings.
const PLIST_READ_CAP: u64 = 64 * 1024;

/// What a launch declares, and therefore what it refuses without.
///
/// `Shell`, not `Fs(bundle_path)`. Two reasons, and the second is the one that
/// matters:
///
/// * What the action *does* is ask the OS to start a program. That is the same
///   capability `json.jq` wants for the user's own `jq` binary, and
///   `DEFERRED`'s `file.open` already names `shell` for handing a path to Launch
///   Services.
/// * `Fs` is scoped per path, so declaring it would mean six hundred distinct
///   permissions — one per installed app — for a user to grant. That is not a
///   security boundary, it is a prompt fatigue generator, and the grant a user
///   actually wants to reason about is "may Dibs start applications", once.
static LAUNCH_NEEDS: &[Permission] = &[Permission::Shell];

// ─── Launching ───────────────────────────────────────────────────────────────

/// Asking the OS to open an application bundle.
///
/// A trait for the usual two reasons — a test must be able to assert that a launch
/// was attempted without any application appearing on the tester's screen, and a
/// refused launch must be assertable as "the launcher was never called" rather than
/// "nothing visible happened". It is also the seam through which the macOS-native
/// implementation should arrive; see [`LaunchServices`].
pub trait AppLauncher: Send + Sync {
    /// Start the application bundle at `bundle`.
    ///
    /// Must return promptly: this is called from an action `run`, and the panel is
    /// waiting on the result to know to close. Implementations must not block on
    /// the launched application.
    fn launch(&self, bundle: &Path) -> std::result::Result<(), String>;
}

/// The path of the `open(1)` binary. Absolute, and never resolved through `PATH`.
const OPEN_BINARY: &str = "/usr/bin/open";

/// Launch through `/usr/bin/open`, which hands the bundle to Launch Services.
///
/// **This is the stopgap, and it is deliberately the loud kind.** The correct call
/// is `NSWorkspace.openApplicationAtURL:configuration:completionHandler:`, which is
/// `objc2` code and therefore belongs in `platform/macos/` behind a trait in
/// `platform/mod.rs` — both orchestrator-owned, and the architecture test exists to
/// stop this module reaching for `objc2` directly. The report asks for that trait;
/// when it lands, this type is deleted and `AppCatalog` is handed the platform
/// implementation instead. Nothing else changes, which is the point of the seam.
///
/// Meanwhile the honesty is at least complete: spawning a program is precisely the
/// capability [`LAUNCH_NEEDS`] declares, so the permission a user grants is the
/// thing that actually happens.
///
/// Notes on the implementation, both of which are bugs if you skip them:
///
/// * The child is reaped on a detached thread. `open` exits as soon as Launch
///   Services has the request, and an unreaped child is a zombie for the life of the
///   process — one per launch, forever. Waiting inline instead would hold the panel
///   open for as long as `open` takes.
/// * stdio is `null`. `open`'s own diagnostics would otherwise land in Dibs's
///   stdout, interleaved with `tracing` output.
pub struct LaunchServices;

impl AppLauncher for LaunchServices {
    fn launch(&self, bundle: &Path) -> std::result::Result<(), String> {
        use std::process::{Command, Stdio};

        // `bundle` always comes from `discover`, so it is absolute and cannot be
        // read as an option by `open`'s argument parser.
        let mut child = Command::new(OPEN_BINARY)
            .arg(bundle)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("could not ask the system to open the application: {e}"))?;

        std::thread::spawn(move || {
            let _ = child.wait();
        });

        Ok(())
    }
}

// ─── Discovery ───────────────────────────────────────────────────────────────

/// One application bundle found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredApp {
    /// `app.<slug>`, from the bundle's filename. The frecency key.
    pub id: String,
    /// The name shown in the palette: the bundle's filename without `.app`.
    ///
    /// This is not a cheap approximation of the display name — it is what Finder
    /// itself shows for a bundle. `CFBundleDisplayName` is frequently *different*
    /// and *not* what the user sees (Visual Studio Code's is "Code"), so using it
    /// as the title would rename apps out from under the person searching for them.
    pub name: String,
    /// A second name to search, when `Info.plist` disagrees with the filename.
    /// Never shown; only fuzzy-matched. See [`display_name`].
    pub alias: Option<String>,
    pub path: PathBuf,
}

/// The directories searched when the user has not said otherwise.
///
/// Order is precedence: the first bundle found for a given [`slug`] wins, so a
/// user's own copy in `/Applications` beats a system one. `~/Applications` is last
/// because it is the rarest and the least likely to be the one meant.
pub fn default_search_paths() -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
        // The two places DIBS-010 measured and nothing reached: twelve utilities —
        // Keychain Access, Archive Utility, Directory Utility, Feedback Assistant and
        // the rest — plus Finder, which lives alone as a bundle rather than inside a
        // directory of them.
        //
        // `/System/Library/CoreServices` itself is deliberately NOT here. It holds
        // around a hundred agents and helpers — `AccessibilityUIServer`,
        // `AddPrinter`, `AddressBookUrlForwarder` — that nobody thinks of as an
        // installed application, and this walk reads no `LSUIElement` key to tell
        // them apart. Two precise roots beat one root plus a filter that would need
        // a binary-plist parse per bundle.
        PathBuf::from("/System/Library/CoreServices/Applications"),
        PathBuf::from("/System/Library/CoreServices/Finder.app"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        paths.push(PathBuf::from(home).join("Applications"));
    }
    paths
}

/// Expand a leading `~` against `$HOME`.
///
/// Search paths are a user-editable setting, and a user typing `~/Applications`
/// into a text field means their home directory. `PathBuf` does not, and would
/// silently look for a directory literally named `~`.
pub fn expand_tilde(raw: &str) -> PathBuf {
    let Some(rest) = raw.strip_prefix('~') else {
        return PathBuf::from(raw);
    };
    match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home).join(rest.trim_start_matches('/')),
        None => PathBuf::from(raw),
    }
}

/// The search paths to use, given whatever a `launcher.searchPaths` setting holds.
///
/// The two decisions here belong with the launcher rather than with the IPC layer
/// that reads the setting:
///
/// * A `~` is expanded (see [`expand_tilde`]), because a text field is where a user
///   types one.
/// * An **empty** list means the defaults, not "no applications". A user who clears
///   the list is telling the settings UI nothing in particular; a launcher that
///   answered by silently finding zero applications would look broken with no way
///   to tell why.
pub fn search_paths_from_setting(configured: Option<Vec<String>>) -> Vec<PathBuf> {
    let paths: Vec<PathBuf> = configured
        .unwrap_or_default()
        .iter()
        .map(|raw| raw.trim())
        .filter(|raw| !raw.is_empty())
        .map(expand_tilde)
        .collect();

    if paths.is_empty() {
        default_search_paths()
    } else {
        paths
    }
}

/// Every application bundle under `roots`, de-duplicated by id.
///
/// Pure filesystem reads (see the module docs). Unreadable directories are skipped
/// rather than failing the walk: `/Applications` on a managed Mac can contain a
/// directory the user cannot enter, and one of those must not cost the user every
/// other application.
pub fn discover(roots: &[PathBuf]) -> Vec<DiscoveredApp> {
    let mut found = Vec::new();
    let mut seen = HashMap::new();
    for root in roots {
        // A root may *be* a bundle rather than hold them. `/System/Library/CoreServices`
        // keeps Finder beside a hundred agents, so the only way to reach Finder without
        // reaching them is to name its bundle — and `walk` would read_dir straight into
        // `Contents/` and find nothing, which is how a root can look configured and
        // deliver zero applications.
        if root.extension().is_some_and(|ext| ext == "app") {
            if let Some(app) = bundle_at(root) {
                if let Some(app) = claim_id(app, &mut seen) {
                    found.push(app);
                }
                // And the applications a root bundle keeps for the user in its own
                // `Contents/Applications`, one level deep and nowhere else inside it: Finder's
                // AirDrop, Recents, Network, Computer and iCloud Drive windows (System Settings
                // from the field, design §7) — the OS's own list, less the one that is another's
                // second name (`SAME_WINDOW_AS_ANOTHER`).
                let mut windows = Vec::new();
                walk(&root.join("Contents").join("Applications"), MAX_DEPTH, &mut windows, &mut seen);
                found.extend(windows.into_iter().filter(|w| !SAME_WINDOW_AS_ANOTHER.contains(&w.name.as_str())));
            }
            continue;
        }
        walk(root, 1, &mut found, &mut seen);
    }
    found
}

/// Keep same-named installations as one application without collapsing distinct names whose
/// punctuation happens to produce the same [`slug`].
fn claim_id(mut app: DiscoveredApp, seen: &mut HashMap<String, String>) -> Option<DiscoveredApp> {
    let base = app.id.clone();
    let encoded_name = hex::encode(app.name.as_bytes());
    let mut collision = 0u32;

    loop {
        match seen.get(&app.id) {
            None => {
                seen.insert(app.id.clone(), app.name.clone());
                return Some(app);
            }
            Some(name) if name == &app.name => return None,
            Some(_) => {
                // The first row keeps the readable id. A distinct name gets its exact UTF-8
                // bytes, not a probabilistic short hash, so two installed apps cannot share the
                // frecency key merely because spaces, dots and dashes all slug to `-`.
                collision += 1;
                app.id = if collision == 1 {
                    format!("{base}-{encoded_name}")
                } else {
                    format!("{base}-{encoded_name}-{collision}")
                };
            }
        }
    }
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<DiscoveredApp>, seen: &mut HashMap<String, String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    // Sorted, because `read_dir` order is whatever the filesystem feels like and
    // de-duplication is first-one-wins. Without this, which of two same-named
    // bundles owns the id — and therefore the learned ranking — could change
    // between runs on the same machine.
    //
    // Sorted as `PathBuf`s rather than as names, so a filename that is not valid
    // UTF-8 is still opened by its real bytes. Rebuilding the path from a
    // `to_string_lossy` name would look right and then fail to open.
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();

    for path in paths {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        // `.DS_Store`, `.localized`, and anything else the user is not meant to see.
        if name.starts_with('.') {
            continue;
        }

        // A *file* called `Foo.app` is not a bundle; a bundle is a directory. This
        // also skips the `.app` symlinks some installers leave behind pointing at a
        // deleted target, since `is_dir` follows the link.
        if !path.is_dir() {
            continue;
        }

        if name.ends_with(".app") {
            if let Some(app) = bundle_at(&path).and_then(|app| claim_id(app, seen)) {
                out.push(app);
            }
            // Never descend into a bundle. `Xcode.app` contains dozens of nested
            // `.app`s under `Contents/`, none of which a user thinks of as an
            // installed application — that is how a launcher ends up offering
            // "Simulator Trampoline".
            continue;
        }

        if depth < MAX_DEPTH {
            walk(&path, depth + 1, out, seen);
        }
    }
}

/// A bundle, if `path` really is one.
///
/// `Contents/Info.plist` must exist. That is the definition of a bundle rather than
/// a directory someone named `Backup.app`, and it is the file the display name comes
/// from, so it is being opened anyway.
fn bundle_at(path: &Path) -> Option<DiscoveredApp> {
    let info = path.join("Contents").join("Info.plist");
    if !info.is_file() {
        return None;
    }

    // `file_stem` splits at the *last* dot, so `Node.js.app` yields `Node.js`.
    let name = path.file_stem()?.to_string_lossy().into_owned();
    if name.is_empty() {
        return None;
    }

    let alias = display_name(&info).filter(|alias| alias != &name);

    Some(DiscoveredApp {
        id: format!("{NAMESPACE}.{}", slug(&name)),
        name,
        alias,
        path: path.to_path_buf(),
    })
}

/// An application name as the verb half of an action id.
///
/// Must satisfy `Registry::register`: non-empty, and no `.` (which would make the
/// id look like a three-part namespace and be rejected). Lowercased so the id is
/// stable if a bundle is re-cased on a case-insensitive filesystem.
///
/// Non-ASCII letters are kept, not stripped: an id is a key, not a URL, and
/// stripping them would collapse every CJK-named application onto one id.
pub fn slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        // The readable base for a name made entirely of punctuation. `claim_id` adds the
        // original name's bytes when another distinct punctuation-only app has the same base,
        // so this never makes an installed application disappear.
        return "unnamed".to_owned();
    }
    trimmed.to_owned()
}

/// `CFBundleDisplayName`, or `CFBundleName`, from an **XML** `Info.plist`.
///
/// ## How far this goes, and why it stops there
///
/// Most shipped bundles store `Info.plist` as a *binary* plist, which needs a real
/// parser — a dependency this stream may not add. So this reads the XML ones, and
/// returns `None` for the rest.
///
/// That partial coverage is safe precisely because the result is only ever a
/// [`DiscoveredApp::alias`] — an extra fuzzy haystack — never the row's title. An
/// app whose plist is binary is still findable by the exact name Finder shows for
/// it; an app whose plist is XML is *additionally* findable by the name inside it.
/// The behaviour is "sometimes one more way to find something", which is not a
/// behaviour anyone can be confused by. Had this fed the title, the same partial
/// coverage would mean some rows renamed themselves and others did not.
///
/// Full localisation is further still: the localised name lives in
/// `Contents/Resources/<lang>.lproj/InfoPlist.strings`, which means picking a locale
/// and parsing a second (usually binary) file per bundle. The report says what a
/// `plist` dependency would buy.
fn display_name(info_plist: &Path) -> Option<String> {
    let text = read_plist_text(info_plist)?;
    xml_string_for_key(&text, "CFBundleDisplayName")
        .or_else(|| xml_string_for_key(&text, "CFBundleName"))
}

/// The first [`PLIST_READ_CAP`] bytes of `path`, if it is not a binary plist.
fn read_plist_text(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;

    // The magic first, so a binary plist costs 8 bytes rather than 64 KB. Most
    // bundles are binary, and this runs several hundred times per refresh.
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic).ok()?;
    if &magic == b"bplist00" {
        return None;
    }

    let mut rest = Vec::new();
    file.take(PLIST_READ_CAP).read_to_end(&mut rest).ok()?;

    let mut bytes = magic.to_vec();
    bytes.extend_from_slice(&rest);
    // Lossy rather than strict: a plist with one bad byte should not cost the alias
    // for the whole bundle, and the keys we want are ASCII.
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The `<string>` value following `<key>{key}</key>`.
///
/// A scan rather than an XML parse, because the shape being looked for is fixed and
/// pulling in an XML stack to read one key would be the tail wagging the dog.
///
/// The value must be the tag *immediately* after the key. Searching forward for the
/// first `<string>` instead would reach straight past an `<array>` or a `<true/>`
/// and name the application after some unrelated value further down the dict —
/// which is how a scanner ends up calling an app by its version number.
pub(crate) fn xml_string_for_key(xml: &str, key: &str) -> Option<String> {
    let needle = format!("<key>{key}</key>");
    let after = xml[xml.find(&needle)? + needle.len()..].trim_start();

    let body = after.strip_prefix("<string>")?;
    let end = body.find("</string>")?;
    let value = decode_entities(body[..end].trim());

    (!value.is_empty()).then_some(value)
}

/// The five XML entities, plus the numeric apostrophe that shows up in real plists.
///
/// `&amp;` is replaced last. Doing it first would turn `&amp;lt;` — a literal
/// "&lt;" — into a `<`, which is the classic double-decode bug.
pub(crate) fn decode_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    raw.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

// ─── The action ──────────────────────────────────────────────────────────────

/// Launch one application.
///
/// The title is the app's name — "Safari", not "Launch Safari". A palette that mixes
/// verbs and nouns is what every launcher people like does, and prefixing a verb
/// would both read oddly next to Finder and make the fuzzy match worse for the
/// characters the user actually types.
pub struct LaunchApp {
    id: String,
    name: String,
    /// Owned, and 0 or 1 long. See `Action::keywords`'s docs for why the trait
    /// returns a `Vec`: this string is read off disk, so it cannot be `'static`.
    aliases: Vec<String>,
    path: PathBuf,
    launcher: Arc<dyn AppLauncher>,
    /// Kept in another application's `Contents/Applications` (Finder's windows): [`WINDOW_ICON`].
    window: bool,
}

impl LaunchApp {
    pub fn new(app: DiscoveredApp, launcher: Arc<dyn AppLauncher>) -> Self {
        let window = app.path.parent().is_some_and(|dir| dir.ends_with("Contents/Applications"));
        Self {
            id: app.id,
            name: app.name,
            aliases: app.alias.into_iter().collect(),
            path: app.path,
            launcher,
            window,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[async_trait]
impl Action for LaunchApp {
    fn id(&self) -> &str {
        &self.id
    }

    fn title(&self) -> &str {
        &self.name
    }

    fn keywords(&self) -> Vec<&str> {
        self.aliases.iter().map(String::as_str).collect()
    }

    fn icon(&self) -> Option<&str> {
        Some(if self.window { WINDOW_ICON } else { ICON })
    }

    fn kind(&self) -> ActionKind {
        // See the module docs. Not `Query`, and the reason is not stylistic.
        ActionKind::Global
    }

    fn needs(&self) -> &[Permission] {
        LAUNCH_NEEDS
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        // Checked again here, having already been checked by `run_checked`.
        //
        // Not defensive clutter: `run` is a `pub` method on a `pub` trait, so a
        // future caller can reach it without going through the registry's checks —
        // and this is the one action in the crate whose side effect leaves the
        // process. The check belongs at the point of effect as well as at the gate.
        if !ctx.grants().allows(&Permission::Shell) {
            return Err(ActionError::PermissionDenied {
                id: self.id.clone(),
                needed: permission_name(&Permission::Shell),
            });
        }

        // The snapshot can be up to `STALE_AFTER` old, so the bundle may have been
        // deleted since. Saying so beats `open` failing silently in a subprocess
        // whose output goes nowhere.
        if !self.path.is_dir() {
            return Err(ActionError::Failed(format!(
                "{} is no longer installed where Dibs found it",
                self.name
            )));
        }

        self.launcher
            .launch(&self.path)
            .map_err(ActionError::Failed)?;

        // Frozen contract, and the right answer: see the module docs.
        Ok(ActionResult::Close)
    }
}

// ─── The catalogue ───────────────────────────────────────────────────────────

/// The applications Dibs knows about, as an [`ActionSource`].
///
/// Holds one immutable snapshot behind an `RwLock`. Everything on the keystroke path
/// takes the read lock and clones one `Arc`; [`AppCatalog::refresh`] builds the
/// replacement list *before* taking the write lock, so a walk of `/Applications`
/// can never be something a keystroke waits on.
pub struct AppCatalog {
    search_paths: RwLock<Vec<PathBuf>>,
    launcher: Arc<dyn AppLauncher>,
    /// The user's consent, from settings. Also the gate on [`Self::grants`]: with
    /// launching off, the catalogue is empty *and* grants nothing, so there is no
    /// state in which a `Shell` grant exists without an application to spend it on.
    enabled: AtomicBool,
    /// Whether a background walk started by [`Self::refresh_if_stale`] is still
    /// running, so a burst of bulk reads starts **one** walk and not one each.
    ///
    /// Needed because [`Self::is_stale`] stays `true` for the whole duration of the
    /// walk that is about to clear it: the flag is the only thing that distinguishes
    /// "nobody is fixing this" from "someone already is". Without it the Launcher's
    /// own cold-open retry ladder — three re-asks while the first walk has not
    /// landed — multiplied one walk of several hundred `read_dir` calls by four.
    walking: AtomicBool,
    snapshot: RwLock<Snapshot>,
}

/// Clears [`AppCatalog::walking`] however the walk ends, panic included.
struct WalkInProgress<'a>(&'a AppCatalog);

impl Drop for WalkInProgress<'_> {
    fn drop(&mut self) {
        self.0.release_walk();
    }
}

#[derive(Clone)]
struct Snapshot {
    actions: Arc<Vec<Arc<dyn Action>>>,
    /// The same applications as *nouns*, for the verbs about them.
    ///
    /// Kept alongside `actions` rather than recovered from them, because an
    /// `Arc<dyn Action>` cannot be downcast back to a [`LaunchApp`] to read its path —
    /// and adding `Any` to the `Action` trait to make it possible would buy one
    /// lookup at the cost of letting any caller reach inside any action.
    ///
    /// This is the *only* way a path reaches an app verb, which is what bounds
    /// `app.trash` to bundles the catalogue actually found. See
    /// `ipc::commands::action_context`.
    nouns: Arc<Vec<super::AppNoun>>,
    /// `None` until the first refresh, which is what makes a never-refreshed
    /// catalogue *stale* rather than merely empty — an empty snapshot and "no
    /// applications installed" must not look the same to the scheduler.
    refreshed_at: Option<SystemTime>,
}

impl AppCatalog {
    /// An empty catalogue. **Does no I/O**, so it is safe to build during Tauri's
    /// `setup` — where several hundred directory reads would delay the first window.
    pub fn new(search_paths: Vec<PathBuf>, launcher: Arc<dyn AppLauncher>, enabled: bool) -> Self {
        Self {
            search_paths: RwLock::new(search_paths),
            launcher,
            enabled: AtomicBool::new(enabled),
            walking: AtomicBool::new(false),
            snapshot: RwLock::new(Snapshot {
                actions: super::no_candidates(),
                nouns: no_nouns(),
                refreshed_at: None,
            }),
        }
    }

    /// The catalogue Dibs ships with: the standard search paths, launching through
    /// Launch Services, and no I/O until someone calls [`Self::refresh`].
    pub fn standard(enabled: bool) -> Self {
        Self::new(default_search_paths(), Arc::new(LaunchServices), enabled)
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Turn launching on or off.
    ///
    /// Switching it off clears the snapshot rather than only hiding it: a disabled
    /// launcher must not keep several hundred `Arc`s and paths in memory, and a
    /// re-enable should re-read the disk rather than serve whatever was installed
    /// last time.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
        if !enabled {
            *self.snapshot.write().unwrap() = Snapshot {
                actions: super::no_candidates(),
                nouns: no_nouns(),
                refreshed_at: None,
            };
        }
    }

    /// Replace the search paths and mark the snapshot stale.
    ///
    /// Stale rather than cleared, so the palette keeps working until the next
    /// refresh finishes instead of going blank the instant a setting is edited.
    pub fn set_search_paths(&self, paths: Vec<PathBuf>) {
        *self.search_paths.write().unwrap() = paths;
        self.snapshot.write().unwrap().refreshed_at = None;
    }

    pub fn search_paths(&self) -> Vec<PathBuf> {
        self.search_paths.read().unwrap().clone()
    }

    /// Whether the snapshot should be rebuilt.
    ///
    /// `true` before the first refresh, and once the last one is older than
    /// [`STALE_AFTER`]. The caller decides *when* to ask — on panel open, not per
    /// keystroke — and must run [`Self::refresh`] off the UI path.
    pub fn is_stale(&self, now: SystemTime) -> bool {
        match self.snapshot.read().unwrap().refreshed_at {
            None => true,
            Some(at) => now
                .duration_since(at)
                // A clock that went backwards is not a reason to stop refreshing.
                .map_or(true, |age| age >= STALE_AFTER),
        }
    }

    /// Start a background walk **if** the snapshot has aged out and nobody is
    /// already walking. Returns whether this call started one.
    ///
    /// The thing a bulk read of the catalogue should call. It is one method rather
    /// than three lines at each call site because every caller needs the same three
    /// refusals and the third one is easy to leave out:
    ///
    /// - **not stale** — nothing to do;
    /// - **launching switched off** — [`Self::refresh`] would return 0 without
    ///   walking, but [`Self::set_enabled`] clears `refreshed_at`, so a disabled
    ///   catalogue is stale *permanently* and the naive version spawns a thread on
    ///   every single read, forever, for a user who turned the feature off;
    /// - **a walk already running** — [`Self::is_stale`] is still `true` for the
    ///   whole duration of the walk that is about to clear it, so "stale" on its own
    ///   says nothing about whether anyone is already fixing it.
    ///
    /// Off the caller's thread, always: the walk is hundreds of `read_dir` and `open`
    /// calls and the caller is answering a panel that is already open. It answers
    /// from the snapshot it has and the next read picks up the new one.
    ///
    /// The one overlap this does **not** close: a direct [`Self::refresh`] — the
    /// startup walk in `lib.rs` and the one `launcher.searchPaths` triggers — does
    /// not take the flag, so it can run alongside one walk started here. That is
    /// bounded (it happens at most once per launch or per settings edit) and
    /// unchanged from before; the unbounded case was the burst, and the burst is
    /// what the flag answers.
    pub fn refresh_if_stale(self: &Arc<Self>, now: SystemTime) -> bool {
        if !self.claim_walk(now) {
            return false;
        }

        let catalog = Arc::clone(self);
        std::thread::spawn(move || {
            // A guard rather than a store after the call: `refresh` unwraps lock
            // guards, and a poisoned lock here would otherwise leave `walking` true
            // for the life of the process — a launcher that silently stopped noticing
            // newly installed applications. `panic = "unwind"` in `Cargo.toml` is what
            // makes the guard run (and is set there for the capture loop, same reason).
            let _release = WalkInProgress(&catalog);
            catalog.refresh(SystemTime::now());
        });
        true
    }

    /// The whole decision [`Self::refresh_if_stale`] makes, minus the thread: may
    /// this caller walk the disk, and has it now taken the right to?
    ///
    /// Separated from the spawn so that it can be *tested*. The claim is the part
    /// that has to be atomic and is therefore the part worth asserting, and a test
    /// that tried to assert it by racing a real walk would be asserting the speed of
    /// a `TempDir` instead: the walk this guards finishes in microseconds on a fixture
    /// and takes tens of milliseconds on a real `/Applications`.
    ///
    /// Every caller that gets `true` must eventually [`Self::release_walk`], which is
    /// why the only production caller hands that duty to a `Drop` guard.
    fn claim_walk(&self, now: SystemTime) -> bool {
        if !self.is_enabled() || !self.is_stale(now) {
            return false;
        }
        // `compare_exchange` rather than a load-then-store, because the whole point is
        // a burst: two reads arriving in the same millisecond would both read `false`.
        self.walking
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Give up the right to walk, so the next stale read can take it.
    fn release_walk(&self) {
        self.walking.store(false, Ordering::Release);
    }

    /// Walk the search paths and replace the snapshot. Returns how many
    /// applications are now offered.
    ///
    /// **Blocking**, by design: it is hundreds of `read_dir` and `open` calls. Run
    /// it on a background task — or let [`Self::refresh_if_stale`] decide whether it
    /// is needed at all. Doing the walk before taking the write lock is what keeps
    /// `candidates` from ever waiting on it.
    pub fn refresh(&self, now: SystemTime) -> usize {
        if !self.is_enabled() {
            return 0;
        }

        let paths = self.search_paths();
        let discovered = discover(&paths);
        // Nouns first, from the same walk. Two passes over one list rather than two
        // walks: the second walk could disagree with the first, and a verb operating on
        // a bundle the launcher row does not point at is the one failure mode a
        // destructive verb must not have.
        let nouns: Vec<super::AppNoun> = discovered
            .iter()
            .map(|app| super::AppNoun {
                id: app.id.clone(),
                name: app.name.clone(),
                path: app.path.clone(),
            })
            .collect();
        let actions: Vec<Arc<dyn Action>> = discovered
            .into_iter()
            .map(|app| Arc::new(LaunchApp::new(app, self.launcher.clone())) as Arc<dyn Action>)
            .collect();
        let count = actions.len();

        *self.snapshot.write().unwrap() = Snapshot {
            actions: Arc::new(actions),
            nouns: Arc::new(nouns),
            refreshed_at: Some(now),
        };

        count
    }

    /// One application as a verb's noun, by the id its launcher row carries.
    ///
    /// The only route from an id to a path, and therefore the boundary that keeps
    /// `app.trash` pointed at applications: `None` for anything the catalogue did not
    /// find, and `None` while launching is switched off — a user who has turned the
    /// launcher off has not asked for verbs about applications either.
    pub fn noun(&self, id: &str) -> Option<super::AppNoun> {
        if !self.is_enabled() {
            return None;
        }
        self.snapshot
            .read()
            .unwrap()
            .nouns
            .iter()
            .find(|noun| noun.id == id)
            .cloned()
    }

    /// Every application, for browsing rather than searching.
    ///
    /// Deliberately *not* `ActionSource::candidates`, which answers an empty filter
    /// with nothing. That rule is right for the ⌘K palette — pressing `→` on a clip
    /// must offer six verbs, not six hundred applications — and wrong for a mode
    /// whose entire job is showing applications, where it left ⌘3 looking broken on
    /// arrival.
    ///
    /// Two entry points rather than a flag, because the two callers want genuinely
    /// different things and a boolean parameter would make every call site read as
    /// a question about implementation instead of intent.
    ///
    /// This is now also the *only* list the Launcher reads: the webview fetches it once
    /// per mode entry and narrows it locally (`src/surfaces/clipboard/launcherIpc.ts`,
    /// `filterApps`), so a keystroke in Apps mode no longer crosses IPC at all. The
    /// snapshot's order is still the answer — frecency descending then title, applied by
    /// `ranking::unfiltered_descriptors` — and the client preserves it inside each match
    /// tier rather than re-deriving a score it cannot see.
    pub fn browse(&self) -> Arc<Vec<Arc<dyn Action>>> {
        if !self.is_enabled() {
            return super::no_candidates();
        }
        self.snapshot.read().unwrap().actions.clone()
    }

    /// How many applications the current snapshot holds.
    pub fn len(&self) -> usize {
        self.snapshot.read().unwrap().actions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The shared empty noun list — the same one-allocation trick as `no_candidates`.
fn no_nouns() -> Arc<Vec<super::AppNoun>> {
    static EMPTY: std::sync::LazyLock<Arc<Vec<super::AppNoun>>> =
        std::sync::LazyLock::new(|| Arc::new(Vec::new()));
    EMPTY.clone()
}

impl ActionSource for AppCatalog {
    /// Nothing until something has been typed.
    ///
    /// This is the membership rule that makes an app catalogue a source rather than
    /// a registry. An application row is only ever reached by *naming* it: there is
    /// no "browse all applications" mode in a clipboard palette, and an empty filter
    /// is the palette's most common state — the panel opens that way, usually with a
    /// clip selected and six verbs to show. Offering six hundred applications there
    /// would bury the feature this application is for.
    fn candidates(&self, filter: &str) -> Arc<Vec<Arc<dyn Action>>> {
        if filter.trim().is_empty() || !self.is_enabled() {
            return super::no_candidates();
        }
        self.snapshot.read().unwrap().actions.clone()
    }

    fn get(&self, id: &str) -> Option<Arc<dyn Action>> {
        if !self.is_enabled() {
            return None;
        }
        // Linear over the snapshot, like `Registry::get`. Several hundred pointer
        // comparisons happen once per *invocation*, not per keystroke.
        self.snapshot
            .read()
            .unwrap()
            .actions
            .iter()
            .find(|a| a.id() == id)
            .cloned()
    }

    /// `Shell`, and only while launching is enabled.
    ///
    /// Scoped to this source, which is the whole reason `ActionSource::grants`
    /// exists: `ipc::commands` builds every context with `Grants::none()`, and if it
    /// granted `Shell` for a launch by looking at the *context* instead of the
    /// *source*, the next registry action to declare `Shell` — `json.jq`, which runs
    /// an arbitrary binary over clipboard content — would silently inherit it.
    fn grants(&self) -> Grants {
        if self.is_enabled() {
            Grants::none().grant(Permission::Shell)
        } else {
            Grants::none()
        }
    }
}

// ─── Bundle ids, for Settings' lists of apps ─────────────────────────────────
//
// `clipboard.ignoredApps` and `sync.excludeApps` store bundle ids — `com.apple.Terminal` — and a
// person knows an application by its name and its icon. Settings offers the applications found
// where the launcher looks, by name, and stores the id each one's `Info.plist` declares
// (`src/surfaces/settings/controls/AppListEditor.tsx`).

/// One installed application, as Settings' app lists offer it. Crosses IPC (`list_installed_apps`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledApp {
    /// `app.<slug>`: the launcher's id for the same bundle, which `get_app_icon` takes.
    pub id: String,
    /// What Finder shows: the bundle's filename without `.app` ([`DiscoveredApp::name`]).
    pub name: String,
    /// `CFBundleIdentifier`: what the setting stores, and what capture and sync compare.
    pub bundle_id: String,
}

/// The largest `Info.plist` read for its bundle id. A bigger one is refused unread: a real one is a
/// few kilobytes, and this runs once per bundle under the search paths.
const INFO_PLIST_MAX_BYTES: u64 = 1024 * 1024;

/// The bundle's `CFBundleIdentifier`, from `Contents/Info.plist` (XML or binary), or `None`.
///
/// A bounded read of a regular file: a symlinked, oversized or unreadable plist, one without the
/// key, and an identifier that is not one (anything outside `A–Z a–z 0–9 . - _`, or over 255
/// bytes) all answer `None`, and that bundle is not offered.
pub fn bundle_identifier(bundle: &Path) -> Option<String> {
    let info = bundle.join("Contents").join("Info.plist");
    let meta = fs::symlink_metadata(&info).ok()?;
    if !meta.file_type().is_file() || meta.len() > INFO_PLIST_MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(&info).ok()?.take(INFO_PLIST_MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > INFO_PLIST_MAX_BYTES {
        return None;
    }
    let value = plist::Value::from_reader(std::io::Cursor::new(bytes)).ok()?;
    let id = value.as_dictionary()?.get("CFBundleIdentifier")?.as_string()?.trim();
    let shaped = !id.is_empty()
        && id.len() <= 255
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    shaped.then(|| id.to_owned())
}

/// Every application under `roots` that declares a bundle id, by name, each id once.
///
/// [`discover`]'s walk and precedence — so each `id` is the launcher's own for that bundle — less
/// the windows a root bundle keeps (Finder's AirDrop, Recents…), which nobody copies from. Two
/// copies of one application are one entry: the first found, as the launcher's precedence says.
///
/// **Blocking**: a walk of the search paths and one small read per bundle. Called off the main
/// thread (`ipc::commands::list_installed_apps`).
pub fn installed_apps(roots: &[PathBuf]) -> Vec<InstalledApp> {
    let mut seen = HashSet::new();
    let mut out: Vec<InstalledApp> = discover(roots)
        .into_iter()
        .filter(|app| !app.path.parent().is_some_and(|dir| dir.ends_with("Contents/Applications")))
        .filter_map(|app| {
            let bundle_id = bundle_identifier(&app.path)?;
            seen.insert(bundle_id.clone()).then_some(InstalledApp { id: app.id, name: app.name, bundle_id })
        })
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)));
    out
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Fixtures for this module's tests and `ranking`'s.

    use super::*;
    use std::sync::Mutex;

    /// An [`AppLauncher`] that records instead of launching.
    ///
    /// The recording is the assertion: "a refused launch does not launch" can only
    /// be checked by looking at what the launcher was asked to do, and a fake that
    /// merely returned `Ok` would let a missing permission check pass every test.
    #[derive(Default)]
    pub struct RecordingLauncher {
        launched: Mutex<Vec<PathBuf>>,
        fail_with: Option<String>,
    }

    impl RecordingLauncher {
        pub fn new() -> Self {
            Self::default()
        }

        /// A launcher whose every attempt fails, for the "the OS said no" path.
        pub fn failing(message: &str) -> Self {
            Self {
                launched: Mutex::new(Vec::new()),
                fail_with: Some(message.to_owned()),
            }
        }

        pub fn launched(&self) -> Vec<PathBuf> {
            self.launched.lock().unwrap().clone()
        }
    }

    impl AppLauncher for RecordingLauncher {
        fn launch(&self, bundle: &Path) -> std::result::Result<(), String> {
            self.launched.lock().unwrap().push(bundle.to_path_buf());
            match &self.fail_with {
                Some(message) => Err(message.clone()),
                None => Ok(()),
            }
        }
    }

    /// Write a bundle at `root/<name>.app` with a valid `Contents/Info.plist`.
    ///
    /// `display_name` is written as an XML `CFBundleDisplayName` when given, which is
    /// how the "the plist disagrees with the filename" case is exercised without a
    /// real application.
    pub fn bundle(root: &Path, name: &str, display_name: Option<&str>) -> PathBuf {
        let path = root.join(format!("{name}.app"));
        let contents = path.join("Contents");
        fs::create_dir_all(&contents).unwrap();

        let body = match display_name {
            Some(display) => format!(
                "<key>CFBundleExecutable</key>\n\t<string>{name}</string>\n\
                 \t<key>CFBundleDisplayName</key>\n\t<string>{display}</string>"
            ),
            None => format!("<key>CFBundleExecutable</key>\n\t<string>{name}</string>"),
        };
        fs::write(
            contents.join("Info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <plist version=\"1.0\">\n<dict>\n\t{body}\n</dict>\n</plist>\n"
            ),
        )
        .unwrap();

        path
    }

    /// A catalogue over `roots` that records launches, already refreshed.
    pub fn catalog(roots: &[&Path]) -> (Arc<AppCatalog>, Arc<RecordingLauncher>) {
        let launcher = Arc::new(RecordingLauncher::new());
        let catalog = Arc::new(AppCatalog::new(
            roots.iter().map(|p| p.to_path_buf()).collect(),
            launcher.clone(),
            true,
        ));
        catalog.refresh(SystemTime::UNIX_EPOCH);
        (catalog, launcher)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::actions::test_support::block_on;
    use crate::actions::Registry;
    use tempfile::TempDir;

    fn names(apps: &[DiscoveredApp]) -> Vec<&str> {
        apps.iter().map(|a| a.name.as_str()).collect()
    }

    fn granted() -> ActionContext {
        ActionContext::global().with_grants(Grants::none().grant(Permission::Shell))
    }

    // ── discovery ─────────────────────────────────────────────────────────

    #[test]
    fn an_empty_search_path_yields_no_applications() {
        // The state a fresh container, a stripped VM, or a user whose
        // `~/Applications` does not exist is in. It must be an empty list, not a
        // panic and not an error that costs the other search paths.
        let dir = TempDir::new().unwrap();

        assert!(discover(&[dir.path().to_path_buf()]).is_empty());
    }

    #[test]
    fn a_search_path_that_does_not_exist_is_skipped_rather_than_failing_the_walk() {
        // `~/Applications` is absent on most Macs, and it is in the default list.
        let dir = TempDir::new().unwrap();
        bundle(dir.path(), "Real", None);

        let found = discover(&[
            PathBuf::from("/nonexistent-search-path-for-tests"),
            dir.path().to_path_buf(),
        ]);

        assert_eq!(names(&found), ["Real"]);
    }

    #[test]
    fn a_file_is_never_mistaken_for_a_bundle_even_when_it_is_named_dot_app() {
        // A downloaded `Foo.app` that is really a file, or a `README.txt` sitting in
        // `/Applications`. A bundle is a *directory*; treating a file as one would
        // put an unlaunchable row in the palette.
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("Impostor.app"), b"not a bundle").unwrap();
        fs::write(dir.path().join("README.txt"), b"notes").unwrap();

        assert!(discover(&[dir.path().to_path_buf()]).is_empty());
    }

    #[test]
    fn a_directory_named_dot_app_without_an_info_plist_is_not_a_bundle() {
        // `Contents/Info.plist` is what distinguishes a bundle from a folder
        // someone happened to name `Backup.app`.
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("Backup.app")).unwrap();

        assert!(discover(&[dir.path().to_path_buf()]).is_empty());
    }

    #[test]
    fn a_bundle_nested_in_a_subdirectory_is_found() {
        // `/Applications/Utilities/Terminal.app` is where several of the
        // applications a user reaches for most actually live.
        let dir = TempDir::new().unwrap();
        let utilities = dir.path().join("Utilities");
        fs::create_dir(&utilities).unwrap();
        bundle(&utilities, "Terminal", None);
        bundle(dir.path(), "Safari", None);

        let found = discover(&[dir.path().to_path_buf()]);

        assert_eq!(names(&found), ["Safari", "Terminal"], "{found:#?}");
    }

    #[test]
    fn the_walk_never_descends_into_a_bundle() {
        // This is the one that matters most for a real machine: `Xcode.app` contains
        // dozens of nested `.app`s under `Contents/`, and a launcher that offered
        // "Simulator Trampoline" alongside "Xcode" would be visibly broken on the
        // first keystroke.
        let dir = TempDir::new().unwrap();
        let xcode = bundle(dir.path(), "Xcode", None);
        let nested = xcode.join("Contents").join("Applications");
        fs::create_dir_all(&nested).unwrap();
        bundle(&nested, "Simulator Trampoline", None);

        let found = discover(&[dir.path().to_path_buf()]);

        assert_eq!(names(&found), ["Xcode"]);
    }

    #[test]
    fn a_vendor_installer_layout_three_levels_down_is_still_found() {
        // `/Applications/Adobe/Photoshop 2026/Photoshop.app` is how several
        // commercial installers really lay themselves out, and it is why MAX_DEPTH
        // is 3 rather than the 2 that `Utilities` alone would need.
        let dir = TempDir::new().unwrap();
        let nested = dir.path().join("Adobe").join("Photoshop 2026");
        fs::create_dir_all(&nested).unwrap();
        bundle(&nested, "Photoshop", None);

        assert_eq!(names(&discover(&[dir.path().to_path_buf()])), ["Photoshop"]);
    }

    #[test]
    fn a_bundle_deeper_than_the_depth_limit_is_not_offered() {
        // The bound is what stops a symlink cycle hanging startup, and what keeps a
        // support directory full of helper bundles out of the palette. Asserted so
        // that raising MAX_DEPTH is a decision rather than an accident.
        let dir = TempDir::new().unwrap();
        let deep = dir.path().join("a").join("b").join("c").join("d");
        fs::create_dir_all(&deep).unwrap();
        bundle(&deep, "TooDeep", None);

        assert!(discover(&[dir.path().to_path_buf()]).is_empty());
    }

    #[test]
    fn a_dot_directory_is_not_searched() {
        // `.localized` sits in `/Applications` on every Mac, and dot-directories are
        // by definition not things the user is shown.
        let dir = TempDir::new().unwrap();
        let hidden = dir.path().join(".Trash");
        fs::create_dir(&hidden).unwrap();
        bundle(&hidden, "Deleted", None);

        assert!(discover(&[dir.path().to_path_buf()]).is_empty());
    }

    #[test]
    fn two_bundles_with_the_same_name_produce_one_row_and_the_first_path_wins() {
        // The id is the frecency key, so two rows sharing one would pool a user's
        // learned ranking across two different applications. Search-path order is
        // precedence, and it has to be *stable* — hence the sorted walk.
        let first = TempDir::new().unwrap();
        let second = TempDir::new().unwrap();
        bundle(first.path(), "Firefox", None);
        bundle(second.path(), "Firefox", None);

        let found = discover(&[first.path().to_path_buf(), second.path().to_path_buf()]);

        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(found[0].path.starts_with(first.path()));
    }

    #[test]
    fn distinct_bundle_names_that_share_a_slug_are_both_discovered() {
        // Spaces, punctuation and dots all become `-` in an action id. That internal spelling
        // must not make one installed application disappear merely because another distinct
        // Finder name happens to collapse to the same slug.
        let dir = TempDir::new().unwrap();
        bundle(dir.path(), "Foo Bar", None);
        bundle(dir.path(), "Foo-Bar", None);

        let found = discover(&[dir.path().to_path_buf()]);

        assert_eq!(names(&found), ["Foo Bar", "Foo-Bar"]);
        assert_ne!(found[0].id, found[1].id, "two rows cannot share a frecency key");
    }

    // ── names ─────────────────────────────────────────────────────────────

    #[test]
    fn a_display_name_that_differs_from_the_filename_becomes_a_searchable_alias() {
        // Visual Studio Code's `CFBundleDisplayName` is "Code" while Finder shows
        // "Visual Studio Code". Both are names people type, so both must match — and
        // the *title* stays the one Finder shows, because renaming a row out from
        // under the person searching for it is worse than not knowing the alias.
        let dir = TempDir::new().unwrap();
        bundle(dir.path(), "Visual Studio Code", Some("Code"));

        let found = discover(&[dir.path().to_path_buf()]);

        assert_eq!(found[0].name, "Visual Studio Code");
        assert_eq!(found[0].alias.as_deref(), Some("Code"));
    }

    #[test]
    fn a_display_name_equal_to_the_filename_is_not_stored_twice() {
        // The common case. A duplicate haystack would cost a nucleo pass per app per
        // keystroke and buy nothing.
        let dir = TempDir::new().unwrap();
        bundle(dir.path(), "Safari", Some("Safari"));

        assert_eq!(discover(&[dir.path().to_path_buf()])[0].alias, None);
    }

    #[test]
    fn a_binary_info_plist_costs_the_alias_but_never_the_application() {
        // Most shipped bundles are binary plists, and parsing those needs a
        // dependency this stream may not add. The app must still be discovered and
        // still be findable by the name Finder shows.
        let dir = TempDir::new().unwrap();
        let app = dir.path().join("Binary.app");
        fs::create_dir_all(app.join("Contents")).unwrap();
        fs::write(
            app.join("Contents").join("Info.plist"),
            b"bplist00\xd1\x01\x02_\x10\x13CFBundleDisplayName",
        )
        .unwrap();

        let found = discover(&[dir.path().to_path_buf()]);

        assert_eq!(names(&found), ["Binary"]);
        assert_eq!(found[0].alias, None);
    }

    #[test]
    fn an_escaped_display_name_is_decoded_rather_than_shown_raw() {
        let dir = TempDir::new().unwrap();
        bundle(dir.path(), "Bars", Some("Pubs &amp; Bars"));

        assert_eq!(
            discover(&[dir.path().to_path_buf()])[0].alias.as_deref(),
            Some("Pubs & Bars")
        );
    }

    #[test]
    fn a_key_whose_value_is_not_a_string_yields_no_alias() {
        // `<key>CFBundleDisplayName</key><array>…` — refuse rather than reach past
        // it and pick up whatever unrelated `<string>` comes next, which is how a
        // scanner ends up naming an app after its executable or its version.
        let xml = "<key>CFBundleDisplayName</key><array><string>Wrong</string></array>\
                   <key>CFBundleName</key><string>Right</string>";

        assert_eq!(xml_string_for_key(xml, "CFBundleDisplayName"), None);
        assert_eq!(
            xml_string_for_key(xml, "CFBundleName").as_deref(),
            Some("Right")
        );
    }

    #[test]
    fn an_absent_key_is_none_rather_than_an_empty_string() {
        assert_eq!(
            xml_string_for_key("<key>CFBundleName</key><string>Only</string>", "NoSuchKey"),
            None
        );
    }

    // ── ids ───────────────────────────────────────────────────────────────

    #[test]
    fn every_discovered_id_is_one_the_registry_would_accept() {
        // `Registry::register` rejects an id whose verb half contains a `.`, and
        // `Node.js.app` is a real application. An id that cannot be registered is
        // also an id that cannot be a frecency key or resolved on the run path, so
        // this is checked against the real registry rather than by eye.
        let dir = TempDir::new().unwrap();
        for name in ["Node.js", "  Spaced  Out  ", "Café Player", "1Password 7"] {
            bundle(dir.path(), name, None);
        }

        let found = discover(&[dir.path().to_path_buf()]);
        assert_eq!(found.len(), 4, "{found:#?}");

        let mut registry = Registry::new();
        for app in found {
            let id = app.id.clone();
            registry
                .register(Arc::new(LaunchApp::new(
                    app,
                    Arc::new(RecordingLauncher::new()),
                )))
                .unwrap_or_else(|e| panic!("{id} was rejected: {e}"));
        }
    }

    #[test]
    fn a_slug_is_lowercase_dash_separated_and_never_contains_a_dot() {
        assert_eq!(slug("Node.js"), "node-js");
        assert_eq!(slug("Visual Studio Code"), "visual-studio-code");
        assert_eq!(slug("  Spaced  Out  "), "spaced-out");
        // Non-ASCII letters survive: stripping them would collapse every
        // CJK-named application onto one id.
        assert_eq!(slug("日本語"), "日本語");
        // A name made only of punctuation still has to produce a legal verb.
        assert_eq!(slug("!!!"), "unnamed");
    }

    // ── the action ────────────────────────────────────────────────────────

    #[test]
    fn launching_declares_shell_and_nothing_else() {
        // The permission a user grants must be the thing that actually happens.
        // `Fs` per bundle would be six hundred prompts describing the wrong risk.
        let dir = TempDir::new().unwrap();
        let (catalog, _) = catalog(&[dir.path()]);
        let app = LaunchApp::new(
            DiscoveredApp {
                id: "app.test".into(),
                name: "Test".into(),
                alias: None,
                path: dir.path().to_path_buf(),
            },
            Arc::new(RecordingLauncher::new()),
        );

        assert_eq!(app.needs().to_vec(), [Permission::Shell]);
        assert_eq!(app.kind(), ActionKind::Global);
        assert_eq!(catalog.grants().first_missing(app.needs()), None);
    }

    #[test]
    fn a_launch_without_the_shell_grant_refuses_and_launches_nothing() {
        // The assertion that matters is the second one. A permission check that
        // returned an error *after* starting the application would read as correct
        // in a test that only looked at the `Err`.
        let dir = TempDir::new().unwrap();
        let launcher = Arc::new(RecordingLauncher::new());
        let bundle_path = bundle(dir.path(), "Safari", None);
        let app = LaunchApp::new(
            DiscoveredApp {
                id: "app.safari".into(),
                name: "Safari".into(),
                alias: None,
                path: bundle_path,
            },
            launcher.clone(),
        );

        let result = block_on(app.run(&ActionContext::global()));

        assert!(
            matches!(
                result,
                Err(ActionError::PermissionDenied { ref needed, .. }) if needed == "shell"
            ),
            "{result:?}"
        );
        assert!(
            launcher.launched().is_empty(),
            "the application was started despite the refusal"
        );
    }

    #[test]
    fn the_registry_check_refuses_a_launch_before_the_action_is_reached() {
        // `run_checked` is the gate every caller goes through, and `ipc::commands`
        // builds every context with `Grants::none()`. So the refusal must happen
        // there too, not only inside `LaunchApp::run`.
        let dir = TempDir::new().unwrap();
        let launcher = Arc::new(RecordingLauncher::new());
        let catalog = AppCatalog::new(vec![dir.path().to_path_buf()], launcher.clone(), true);
        bundle(dir.path(), "Safari", None);
        catalog.refresh(SystemTime::UNIX_EPOCH);

        let action = catalog
            .get("app.safari")
            .expect("Safari was not catalogued");
        let result = block_on(crate::actions::run_checked(
            action.as_ref(),
            &ActionContext::global(),
        ));

        assert!(
            matches!(result, Err(ActionError::PermissionDenied { .. })),
            "{result:?}"
        );
        assert!(launcher.launched().is_empty());
    }

    #[test]
    fn a_granted_launch_closes_the_panel_rather_than_touching_the_clipboard() {
        // `ipc::commands::run_action` writes the clipboard for `NewClip` and
        // `ReplaceClip`, so either would overwrite what the user had copied with the
        // name of the app they just opened. `Close` is also simply what a launcher
        // should do: get out of the way.
        let dir = TempDir::new().unwrap();
        let launcher = Arc::new(RecordingLauncher::new());
        let path = bundle(dir.path(), "Safari", None);
        let app = LaunchApp::new(
            DiscoveredApp {
                id: "app.safari".into(),
                name: "Safari".into(),
                alias: None,
                path: path.clone(),
            },
            launcher.clone(),
        );

        let result = block_on(app.run(&granted()));

        assert_eq!(result, Ok(ActionResult::Close));
        assert_eq!(launcher.launched(), [path]);
    }

    #[test]
    fn launching_an_application_that_has_been_deleted_says_so_and_starts_nothing() {
        // The snapshot can be five minutes old. `open` on a missing bundle would
        // fail inside a subprocess whose output is discarded, so the user would see
        // the panel close and nothing happen.
        let dir = TempDir::new().unwrap();
        let launcher = Arc::new(RecordingLauncher::new());
        let app = LaunchApp::new(
            DiscoveredApp {
                id: "app.gone".into(),
                name: "Gone".into(),
                alias: None,
                path: dir.path().join("Gone.app"),
            },
            launcher.clone(),
        );

        let result = block_on(app.run(&granted()));

        match result {
            Err(ActionError::Failed(message)) => assert!(
                message.contains("Gone") && message.contains("no longer installed"),
                "unhelpful message: {message}"
            ),
            other => panic!("expected a Failed, got {other:?}"),
        }
        assert!(launcher.launched().is_empty());
    }

    #[test]
    fn an_operating_system_refusal_is_reported_rather_than_swallowed() {
        let dir = TempDir::new().unwrap();
        let launcher = Arc::new(RecordingLauncher::failing("Launch Services said no"));
        let path = bundle(dir.path(), "Broken", None);
        let app = LaunchApp::new(
            DiscoveredApp {
                id: "app.broken".into(),
                name: "Broken".into(),
                alias: None,
                path,
            },
            launcher,
        );

        assert_eq!(
            block_on(app.run(&granted())),
            Err(ActionError::Failed("Launch Services said no".into()))
        );
    }

    // ── the catalogue ─────────────────────────────────────────────────────

    #[test]
    fn a_new_catalogue_reads_no_directories_until_it_is_refreshed() {
        // Constraint: discovery must never happen on the keystroke path. A
        // catalogue that discovered lazily on the first `candidates` call would do
        // several hundred `read_dir`s inside a keystroke, which is exactly the
        // sub-300ms budget the ⌘K panel has for everything.
        let dir = TempDir::new().unwrap();
        bundle(dir.path(), "Safari", None);
        let catalog = AppCatalog::new(
            vec![dir.path().to_path_buf()],
            Arc::new(RecordingLauncher::new()),
            true,
        );

        assert!(catalog.is_empty(), "constructing the catalogue did I/O");
        assert!(catalog.candidates("saf").is_empty(), "a query did I/O");
        assert!(catalog.get("app.safari").is_none());

        assert_eq!(catalog.refresh(SystemTime::UNIX_EPOCH), 1);
        assert_eq!(catalog.candidates("saf").len(), 1);
    }

    #[test]
    fn an_empty_filter_offers_nothing_however_many_applications_are_installed() {
        // The membership rule that makes this a source rather than a registry. The
        // panel opens with an empty filter and a clip selected; its six verbs must
        // not be buried under every application on the machine.
        let dir = TempDir::new().unwrap();
        for name in ["Safari", "Mail", "Notes"] {
            bundle(dir.path(), name, None);
        }
        let (catalog, _) = catalog(&[dir.path()]);

        assert_eq!(catalog.len(), 3);
        assert!(catalog.candidates("").is_empty());
        assert!(
            catalog.candidates("   ").is_empty(),
            "whitespace is not a search"
        );
        assert_eq!(catalog.candidates("a").len(), 3);
    }

    #[test]
    fn a_disabled_catalogue_offers_nothing_and_grants_nothing() {
        // Both halves, because either one alone is a bug: offering rows that refuse
        // themselves, or holding a Shell grant with nothing to spend it on.
        let dir = TempDir::new().unwrap();
        bundle(dir.path(), "Safari", None);
        let (catalog, _) = catalog(&[dir.path()]);
        assert_eq!(catalog.candidates("saf").len(), 1);

        catalog.set_enabled(false);

        assert!(catalog.candidates("saf").is_empty());
        assert!(catalog.get("app.safari").is_none());
        assert_eq!(catalog.refresh(SystemTime::UNIX_EPOCH), 0);
        assert_eq!(
            catalog.grants().first_missing(LAUNCH_NEEDS),
            Some(&Permission::Shell),
            "a disabled launcher still granted Shell"
        );
    }

    #[test]
    fn a_catalogue_is_stale_before_its_first_refresh_and_again_once_it_ages() {
        // Stale-before-first-refresh is what makes the startup refresh happen at
        // all: an empty snapshot and "no applications installed" must not look the
        // same to whoever schedules the walk.
        let dir = TempDir::new().unwrap();
        let catalog = AppCatalog::new(
            vec![dir.path().to_path_buf()],
            Arc::new(RecordingLauncher::new()),
            true,
        );
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);

        assert!(catalog.is_stale(start));

        catalog.refresh(start);

        assert!(!catalog.is_stale(start + STALE_AFTER - Duration::from_secs(1)));
        assert!(catalog.is_stale(start + STALE_AFTER));
    }

    #[test]
    fn a_clock_that_went_backwards_does_not_wedge_the_catalogue_as_fresh() {
        // `duration_since` errors when `now` precedes the refresh, which happens
        // after an NTP correction or a sleep across a timezone change. Treating that
        // as "fresh forever" would leave a user with a launcher that never sees a
        // newly installed app until they restart.
        let dir = TempDir::new().unwrap();
        let catalog = AppCatalog::new(
            vec![dir.path().to_path_buf()],
            Arc::new(RecordingLauncher::new()),
            true,
        );
        let later = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        catalog.refresh(later);

        assert!(catalog.is_stale(later - Duration::from_secs(60)));
    }

    // ── the background walk a bulk read starts ────────────────────────────

    /// A stale catalogue over `root`, never refreshed, launching enabled.
    fn unwalked(root: &Path, enabled: bool) -> Arc<AppCatalog> {
        Arc::new(AppCatalog::new(
            vec![root.to_path_buf()],
            Arc::new(RecordingLauncher::new()),
            enabled,
        ))
    }

    /// Wait up to a second for the background walk to land. Returns whether it did.
    fn settled(catalog: &Arc<AppCatalog>) -> bool {
        for _ in 0..100 {
            if !catalog.is_empty() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn a_bulk_read_of_a_stale_catalogue_walks_the_disk_in_the_background() {
        // The behaviour `ipc::commands::list_apps` depends on: install something while
        // Dibs is running, open the Launcher, and the new application is there on the
        // next entry. Without this the Launcher shows the launch-time snapshot for the
        // life of the process, which show-all made highly visible — before, you would
        // have blamed search.
        let dir = TempDir::new().unwrap();
        bundle(dir.path(), "Safari", None);
        let catalog = unwalked(dir.path(), true);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);

        assert!(catalog.is_empty(), "nothing is walked by `new`");
        assert!(catalog.refresh_if_stale(now), "a stale catalogue starts a walk");

        assert!(settled(&catalog), "the background walk never landed");
        assert_eq!(catalog.len(), 1);
        // And the walk recorded itself, so the next read does not repeat it. `refresh`
        // stamps `SystemTime::now()` rather than the `now` passed above, which is why
        // this asks with a real clock reading.
        let landed = SystemTime::now();
        assert!(!catalog.is_stale(landed));
        assert!(!catalog.refresh_if_stale(landed));

        // …and once it ages out, a walk is possible **again**. The claim the first walk
        // took has to be given back, and the only thing that gives it back is a `Drop`
        // guard on a detached thread — so without this line the flag could stick on
        // for the life of the process and the catalogue would silently stop noticing
        // anything ever installed again, with every other assertion here still green.
        assert!(
            catalog.refresh_if_stale(landed + STALE_AFTER),
            "the first walk never gave the claim back"
        );
    }

    #[test]
    fn a_burst_of_bulk_reads_starts_one_walk_and_not_one_each() {
        // The cold-open case, and the reason the flag exists rather than a bare
        // `is_stale` check: `is_stale` stays true for the whole duration of the walk
        // that is about to clear it, so three re-asks arriving while the first walk is
        // still running all see "stale" and all spawn. The Launcher's own retry ladder
        // is exactly that burst.
        let dir = TempDir::new().unwrap();
        let catalog = unwalked(dir.path(), true);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);

        // Through `claim_walk`, which is the decision without the thread: a test that
        // tried to arrive *during* a real walk would be asserting the speed of a
        // `TempDir`. The first caller takes the right to walk…
        assert!(catalog.claim_walk(now), "the first stale read may walk");
        // …and while it holds it, the next one is refused even though the catalogue is
        // still stale, which it is — that is the whole distinction the flag draws.
        assert!(catalog.is_stale(now), "still stale, because no walk has landed");
        assert!(
            !catalog.claim_walk(now),
            "a second walk was started while one was already running"
        );
        assert!(
            !catalog.refresh_if_stale(now),
            "`refresh_if_stale` spawned a thread against a refused claim"
        );

        // Positive control: the same stale catalogue and the same `now`, with the walk
        // finished — so the refusals above are the flag and not the staleness.
        catalog.release_walk();
        assert!(catalog.refresh_if_stale(now));
    }

    #[test]
    fn a_launcher_switched_off_starts_no_walk_at_all() {
        // `set_enabled(false)` clears `refreshed_at`, so a disabled catalogue is stale
        // *for ever*. A bulk read that only checked staleness would spawn a thread on
        // every call for the life of the process — for a user who turned the feature
        // off — and `refresh` would walk nothing each time.
        let dir = TempDir::new().unwrap();
        bundle(dir.path(), "Safari", None);
        let catalog = unwalked(dir.path(), false);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);

        assert!(catalog.is_stale(now), "never refreshed, so stale");
        assert!(!catalog.refresh_if_stale(now), "a disabled launcher walked the disk");

        // Positive control on the same catalogue: consent is the only difference.
        catalog.set_enabled(true);
        assert!(catalog.refresh_if_stale(now));
        assert!(settled(&catalog));
    }

    #[test]
    fn a_fresh_catalogue_is_left_alone() {
        let dir = TempDir::new().unwrap();
        bundle(dir.path(), "Safari", None);
        let catalog = unwalked(dir.path(), true);
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        catalog.refresh(start);

        assert!(!catalog.refresh_if_stale(start + Duration::from_secs(1)));
        // Positive control: past `STALE_AFTER` the same catalogue does walk again.
        assert!(catalog.refresh_if_stale(start + STALE_AFTER));
    }

    #[test]
    fn changing_the_search_paths_marks_the_catalogue_stale_without_emptying_it() {
        // Going blank the instant a setting is edited would make the palette look
        // broken for as long as the next walk takes.
        let first = TempDir::new().unwrap();
        let second = TempDir::new().unwrap();
        bundle(first.path(), "Safari", None);
        bundle(second.path(), "Mail", None);
        let (catalog, _) = catalog(&[first.path()]);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        catalog.refresh(now);

        catalog.set_search_paths(vec![second.path().to_path_buf()]);

        assert!(catalog.is_stale(now));
        assert_eq!(
            catalog.candidates("saf").len(),
            1,
            "went blank on a setting change"
        );

        catalog.refresh(now);

        assert_eq!(catalog.candidates("mail").len(), 1);
        assert!(!catalog.is_stale(now));
    }

    #[test]
    fn a_refresh_replaces_the_snapshot_rather_than_appending_to_it() {
        // An uninstalled application must stop being offered. Appending would make
        // the palette grow monotonically for the life of the process.
        let dir = TempDir::new().unwrap();
        let app = bundle(dir.path(), "Temporary", None);
        let (catalog, _) = catalog(&[dir.path()]);
        assert_eq!(catalog.len(), 1);

        fs::remove_dir_all(&app).unwrap();
        catalog.refresh(SystemTime::UNIX_EPOCH);

        assert_eq!(catalog.len(), 0);
    }

    #[test]
    fn expanding_a_tilde_is_not_left_to_pathbuf() {
        // A user typing `~/Applications` into a settings field means their home
        // directory; `PathBuf::from` means a directory literally called `~`, and
        // would silently find nothing.
        let home = std::env::var("HOME").expect("HOME is set on any developer machine");

        assert_eq!(
            expand_tilde("~/Applications"),
            PathBuf::from(&home).join("Applications")
        );
        assert_eq!(
            expand_tilde("/Applications"),
            PathBuf::from("/Applications")
        );
    }

    #[test]
    fn an_empty_search_path_setting_means_the_defaults_rather_than_no_applications() {
        // A user who clears the list in the settings UI has said nothing in
        // particular. Answering with zero applications would look like a broken
        // launcher, with nothing on screen to explain why.
        assert_eq!(
            search_paths_from_setting(Some(Vec::new())),
            default_search_paths()
        );
        assert_eq!(search_paths_from_setting(None), default_search_paths());
        // A key missing from the schema entirely lands here too, which is exactly
        // the state before `launcher.searchPaths` is appended to it.
        assert_eq!(
            search_paths_from_setting(Some(vec!["  ".into()])),
            default_search_paths()
        );
    }

    #[test]
    fn a_configured_search_path_is_tilde_expanded_and_replaces_the_defaults() {
        let home = std::env::var("HOME").unwrap();

        let paths = search_paths_from_setting(Some(vec![
            "~/Developer/Apps".into(),
            "/Volumes/Extra/Applications".into(),
            String::new(),
        ]));

        assert_eq!(
            paths,
            [
                PathBuf::from(&home).join("Developer/Apps"),
                PathBuf::from("/Volumes/Extra/Applications"),
            ]
        );
    }

    #[test]
    fn the_default_search_paths_are_the_five_places_macos_puts_a_launchable_application() {
        let paths = default_search_paths();

        assert!(paths.contains(&PathBuf::from("/Applications")));
        assert!(paths.contains(&PathBuf::from("/System/Applications")));
        // The two places DIBS-010 measured and nothing reached: 12 utilities and Finder.
        // `/System/Library/CoreServices` itself is deliberately NOT a root — it holds
        // ~100 agents and helpers (`AccessibilityUIServer`, `AddPrinter`, …) that no
        // user thinks of as installed applications, and this walk has no `LSUIElement`
        // filter to tell them apart.
        assert!(paths.contains(&PathBuf::from("/System/Library/CoreServices/Applications")));
        assert!(paths.contains(&PathBuf::from("/System/Library/CoreServices/Finder.app")));
        assert!(
            !paths.contains(&PathBuf::from("/System/Library/CoreServices")),
            "the whole of CoreServices would bury the palette in agents"
        );
        assert_eq!(
            paths[0],
            PathBuf::from("/Applications"),
            "order is precedence for de-duplication, and /Applications wins"
        );
        let home_last = paths.last().unwrap().to_string_lossy().ends_with("/Applications")
            && paths.last().unwrap() != &PathBuf::from("/Applications")
            && paths.last().unwrap() != &PathBuf::from("/System/Applications");
        assert!(
            home_last || std::env::var_os("HOME").is_none(),
            "~/Applications stays last: {paths:?}"
        );
    }

    #[test]
    fn a_root_that_is_itself_a_bundle_registers_that_bundle() {
        let dir = TempDir::new().unwrap();
        let path = bundle(dir.path(), "Finder", None);

        let found = discover(std::slice::from_ref(&path));

        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].name, "Finder");
        assert_eq!(found[0].path, path);
    }

    /// Finder keeps its sidebar's windows as bundles in `Contents/Applications` — AirDrop,
    /// Recents, Network, Computer, iCloud Drive — and a root that is a bundle brings them, one
    /// level deep: never a bundle nested further in, never the rest of `Contents`.
    #[test]
    fn a_root_bundle_brings_the_applications_it_keeps_for_the_user() {
        let dir = TempDir::new().unwrap();
        let finder = bundle(dir.path(), "Finder", None);
        let windows = finder.join("Contents/Applications");
        fs::create_dir_all(&windows).unwrap();
        let airdrop = bundle(&windows, "AirDrop", None);
        bundle(&airdrop.join("Contents/Applications"), "Nested", None);
        bundle(&windows.join("Folder"), "Deeper", None);
        bundle(&finder.join("Contents/Helpers"), "Helper", None);

        // "All My Files" opens Recents, which Finder lists too: one window, one row (re-check #15).
        bundle(&windows, "All My Files", None);

        let found = discover(std::slice::from_ref(&finder));
        let names: Vec<&str> = found.iter().map(|a| a.name.as_str()).collect();

        assert_eq!(names, ["Finder", "AirDrop"]);
        // A window another application keeps says so — its row's glyph is `window`, so the field
        // can put a System Settings pane of the same name ahead of it (`settingsPanes/sections.ts`).
        let (catalog, _) = catalog(&[finder.as_path()]);
        let icon = |name: &str| catalog.candidates(name).iter().find(|a| a.title() == name).and_then(|a| a.icon().map(str::to_owned));
        assert_eq!(icon("AirDrop").as_deref(), Some(WINDOW_ICON));
        assert_eq!(icon("Finder").as_deref(), Some(ICON));
        // A folder of bundles is not a root bundle: its bundles' insides stay unwalked.
        assert!(discover(&[windows]).iter().all(|a| a.name != "Nested"));
    }

    #[test]
    fn a_bundle_root_that_is_not_a_bundle_finds_nothing_rather_than_panicking() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("NotReally.app");
        fs::create_dir_all(&path).unwrap(); // no Contents/Info.plist

        assert!(discover(&[path]).is_empty());
    }

    /// Reads **the OS layout, not this repository** — `/System/Library/CoreServices`
    /// is where macOS has kept Finder since before this project existed, so this is
    /// machine state of the most stable kind (§11.64) and it is named as such rather
    /// than hidden behind `#[ignore]`. It exists because the first search anybody ran
    /// against the first signed build was `finder`, and it found nothing.
    #[test]
    fn the_defaults_reach_finder_and_keychain_access_on_this_mac() {
        let finder = Path::new("/System/Library/CoreServices/Finder.app");
        if !finder.is_dir() {
            eprintln!("skipped: {} is absent on this machine", finder.display());
            return;
        }

        let found = discover(&default_search_paths());
        let names: Vec<&str> = found.iter().map(|a| a.name.as_str()).collect();

        assert!(names.contains(&"Finder"), "no Finder in {} apps", found.len());
        // Finder's windows, from its own `Contents/Applications` (design §7).
        if Path::new("/System/Library/CoreServices/Finder.app/Contents/Applications/AirDrop.app").is_dir() {
            for window in ["AirDrop", "Recents", "Network", "Computer", "iCloud Drive"] {
                assert!(names.contains(&window), "no {window} in {} apps", found.len());
            }
        }
        // The one whose absence this project has already paid for: the signing
        // certificate had to be made by hand in an application the launcher could
        // not find (DIBS-010).
        assert!(
            names.contains(&"Keychain Access"),
            "no Keychain Access in {} apps",
            found.len()
        );
    }

    // ── against the real machine ──────────────────────────────────────────

    #[test]
    #[ignore = "depends on what is installed on this Mac"]
    fn the_real_applications_folders_produce_a_plausible_catalogue() {
        // Every other test here runs against fixtures, which is what makes them
        // meaningful. This one is the counterweight: fixtures cannot tell you that
        // `Contents/Info.plist` is really where it is expected to be, that
        // `Xcode.app`'s nested bundles really are excluded, or that a Mac's own
        // `/System/Applications` really is readable. Run it by hand after touching
        // the walk; it prints what it found so the output can be eyeballed.
        let found = discover(&default_search_paths());

        for app in &found {
            println!("{:<40} {}  {:?}", app.name, app.id, app.alias);
        }
        println!("{} applications", found.len());

        assert!(found.len() > 10, "only found {}", found.len());
        assert!(
            found.iter().all(|a| a.path.join("Contents").is_dir()),
            "something without a Contents/ directory was catalogued"
        );
        assert!(
            !found.iter().any(|a| a.name.is_empty()),
            "an application with no name was catalogued"
        );
    }

    // ── the constraint that is invisible in review ─────────────────────────

    #[test]
    fn enumeration_never_shells_out() {
        // A launcher that enumerates through `mdfind` inherits every "Spotlight is
        // reindexing" bug, and one that shells out inherits fork cost and
        // environment surprises on a path that runs at startup. Both are one
        // convenient line away at all times, and neither is visible in a diff that
        // looks like it is only touching discovery — so it is asserted the same way
        // `tests/architecture.rs` asserts the native-API boundary.
        //
        // The one permitted subprocess is `LaunchServices`, which spawns
        // `/usr/bin/open` and declares `Permission::Shell` for exactly that.
        let source = fs::read_to_string("src/actions/apps.rs").expect("wrong cwd?");

        // Only real code, and only above the tests. The module docs *name* the APIs
        // this forbids, and the test's own list is written out below — a lint that
        // fires on the sentence explaining it is worse than no lint
        // (`tests/architecture.rs` says the same in its own comment).
        let code: String = source
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default()
            .lines()
            .filter(|line| {
                let t = line.trim();
                !(t.starts_with("//") || t.starts_with('*') || t.starts_with("/*"))
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            code.contains("fn discover"),
            "the source split found no code to check"
        );

        for forbidden in [
            "mdfind",
            "mdls",
            "NSMetadataQuery",
            "sh -c",
            "Command::new(\"",
        ] {
            assert!(
                !code.contains(forbidden),
                "`{forbidden}` appeared in the launcher; enumeration must be \
                 directory reads (see the module docs)"
            );
        }
        assert_eq!(
            code.matches("Command::new").count(),
            1,
            "there is exactly one subprocess in this module, and it is \
             LaunchServices::launch"
        );
        assert_eq!(
            code.matches("OPEN_BINARY").count(),
            2,
            "the only spawn must go through the absolute OPEN_BINARY path, never \
             a PATH lookup"
        );
    }

    // ── bundle ids, for Settings' lists of apps ─────────────────────────────

    /// A bundle at `root/<name>.app` whose `Info.plist` is `plist`, verbatim.
    fn bundle_with_plist(root: &Path, name: &str, plist: &[u8]) -> PathBuf {
        let path = root.join(format!("{name}.app"));
        fs::create_dir_all(path.join("Contents")).unwrap();
        fs::write(path.join("Contents").join("Info.plist"), plist).unwrap();
        path
    }

    fn xml_plist(bundle_id: &str) -> Vec<u8> {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n\
             \t<key>CFBundleExecutable</key>\n\t<string>x</string>\n\
             \t<key>CFBundleIdentifier</key>\n\t<string>{bundle_id}</string>\n</dict>\n</plist>\n"
        )
        .into_bytes()
    }

    #[test]
    fn installed_apps_are_offered_by_name_with_the_bundle_id_their_plist_declares() {
        let dir = TempDir::new().unwrap();
        bundle_with_plist(dir.path(), "Terminal", &xml_plist("com.apple.Terminal"));
        // Most shipped bundles keep a BINARY Info.plist: read too.
        let mut dict = plist::Dictionary::new();
        dict.insert("CFBundleIdentifier".into(), plist::Value::String("com.agilebits.onepassword7".into()));
        let mut binary = Vec::new();
        plist::Value::Dictionary(dict).to_writer_binary(&mut binary).unwrap();
        assert!(binary.starts_with(b"bplist00"));
        bundle_with_plist(dir.path(), "1Password 7", &binary);
        // No identifier at all: a bundle, so the launcher has it, but nothing to store.
        bundle(dir.path(), "Nameless", None);

        let apps = installed_apps(&[dir.path().to_path_buf()]);
        assert_eq!(
            apps,
            vec![
                InstalledApp { id: "app.1password-7".into(), name: "1Password 7".into(), bundle_id: "com.agilebits.onepassword7".into() },
                InstalledApp { id: "app.terminal".into(), name: "Terminal".into(), bundle_id: "com.apple.Terminal".into() },
            ]
        );
        // The launcher's own ids, so `get_app_icon` resolves them.
        let launcher_ids: Vec<String> = discover(&[dir.path().to_path_buf()]).into_iter().map(|a| a.id).collect();
        assert!(apps.iter().all(|a| launcher_ids.contains(&a.id)));
    }

    #[test]
    fn a_plist_that_is_not_a_small_regular_file_with_a_real_identifier_is_not_read() {
        let dir = TempDir::new().unwrap();
        // Over the cap: refused from its size, unread.
        let mut big = xml_plist("com.example.big");
        big.extend(std::iter::repeat_n(b' ', INFO_PLIST_MAX_BYTES as usize));
        bundle_with_plist(dir.path(), "Big", &big);
        // Not an identifier: a path, a space, a newline.
        bundle_with_plist(dir.path(), "Odd", &xml_plist("../../etc/passwd"));
        bundle_with_plist(dir.path(), "Spaced", &xml_plist("com.example two"));
        // Not a plist.
        bundle_with_plist(dir.path(), "Garbage", b"\x00\x01 not a plist");
        // A symlinked Info.plist, even to a good one.
        let good = dir.path().join("good.plist");
        fs::write(&good, xml_plist("com.example.linked")).unwrap();
        let linked = dir.path().join("Linked.app").join("Contents");
        fs::create_dir_all(&linked).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&good, linked.join("Info.plist")).unwrap();

        assert_eq!(installed_apps(&[dir.path().to_path_buf()]), vec![]);
        // The positive control: the same bundle, with a good plist, is read.
        bundle_with_plist(dir.path(), "Fine", &xml_plist("com.example.fine"));
        assert_eq!(installed_apps(&[dir.path().to_path_buf()]).len(), 1);
    }

    #[test]
    fn one_application_in_two_places_is_offered_once_and_a_finder_window_never() {
        let first = TempDir::new().unwrap();
        let second = TempDir::new().unwrap();
        bundle_with_plist(first.path(), "Safari", &xml_plist("com.apple.Safari"));
        bundle_with_plist(second.path(), "Safari Copy", &xml_plist("com.apple.Safari"));
        // A root that is a bundle keeps windows in `Contents/Applications` (Finder's AirDrop…).
        let finder = bundle_with_plist(first.path(), "Finder", &xml_plist("com.apple.finder"));
        bundle_with_plist(&finder.join("Contents").join("Applications"), "AirDrop", &xml_plist("com.apple.finder.Open-AirDrop"));

        let apps = installed_apps(&[first.path().to_path_buf(), second.path().to_path_buf(), finder.clone()]);
        let ids: Vec<&str> = apps.iter().map(|a| a.bundle_id.as_str()).collect();
        assert_eq!(ids, vec!["com.apple.finder", "com.apple.Safari"]);
        assert_eq!(apps[1].name, "Safari", "the first found wins, as the launcher's precedence says");
        // The window really is found by the launcher's walk, so leaving it out is this filter's doing.
        assert!(discover(&[finder]).iter().any(|a| a.name == "AirDrop"));
    }
}
