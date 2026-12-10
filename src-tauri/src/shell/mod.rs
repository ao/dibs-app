//! Shell commands from the one field — `!cmd` runs it, and the runs are a history you can search,
//! pin, re-run and follow up on (`next`'s G7).
//!
//! ## Off until the user turns it on
//!
//! `shell.enabled` defaults to false, and every entry point here asks [`enabled`] first. A command
//! runs with Dibs's privacy grants — macOS attributes a child process's file and camera access to
//! the app that started it — and the switch's dialog says exactly that before it is on.
//!
//! ## The safety rules, and where each one is kept
//!
//! 1. *Nothing runs without ↵ on a fully visible command* — the field draws hidden characters as
//!    marks (`src/surfaces/clipboard/shell/visible.ts`); `classify` counts them, and calls out long
//!    runs of blanks. Code the field does not show — a clip or an earlier run's output piped into
//!    a shell, the clipboard run by `pbpaste | sh`, a saved command's arguments — is returned by
//!    [`Shell::arm`] in full ([`ShellUnseen`]) to be shown above the command before its second ↵,
//!    and one too long to show is not run at all.
//! 2. *A pasted, clipped, AI-written or multi-line command needs a second ↵* — the first ↵ is
//!    [`Shell::arm`], which issues a one-shot token bound to the exact command, folder, stdin,
//!    arguments and unseen text; [`Shell::start`] and [`Shell::open_terminal`] refuse without it
//!    ([`ShellError::NeedsConfirmation`]), and a token for anything else ([`ShellError::Changed`]).
//!    Where a command came from never gets better: the stored provenance of the same command text
//!    wins over the panel's ([`Shell::effective_provenance`]).
//! 3. *ClickFix lures are named in red* and 4. *destructive commands are flagged by local rules* —
//!    [`classify`], every pipeline segment, through `xargs` and `sh -c`. Never an LLM.
//! 5. *Interactive commands go to the terminal; stdin is `/dev/null`* — [`classify`] names them,
//!    [`Shell::start`] refuses them, ⌘T is [`terminal`].
//! 6. *The enable dialog says commands run with Dibs's privacy grants* — a dialog of macOS's own
//!    ([`Confirmer`], [`Shell::enable`]), not the webview's: `set_setting` refuses to turn the
//!    switch on ([`refuses_setting`]), and turning it off stops what runs ([`Shell::disabled`]).
//! 7. *Only the login shell's environment* — [`env`], applied by [`run`] after `env_clear`.
//! 8. *Secrets out of history; ⌥S does not record; stdin never stored; 30 days; 0600; never
//!    synced; output to Ask only on ⌘↵; none kept of a run given a clip since hidden* — [`store`],
//!    [`secrets`] and [`forget_output_given`]; the UI sends to Ask.
//! 9. *Output keeps the panel's screen-capture exclusion* — it is drawn in the panel, which is
//!    excluded (`surfaces::Surfaces::apply_capture_exclusion`), and nowhere else.
//! 10. *Always reaped, the group killed, no zombies* — [`run`], which keeps a run going while a
//!     background job holds its process group ([`ShellEvent::Background`]).
//!
//! ## The pieces
//!
//! [`run`] is a generic runner (a later "script commands" feature reuses it); [`env`] the login
//! environment; [`classify`], [`secrets`], [`output`] pure judgements; [`store`] `commands.db`;
//! [`cwd`] the folder chip; [`terminal`] ⌘T; [`history`] the opt-in Atuin and `$HISTFILE`
//! suggestions. [`Shell`] is the service the IPC commands call.

pub mod classify;
pub mod cwd;
pub mod env;
pub mod history;
pub mod output;
pub mod run;
pub mod secrets;
pub mod store;
pub mod terminal;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::settings::Settings;
use classify::{ShellProvenance, ShellVerdict};
use cwd::{CwdProbe, ShellCwd, ShellCwdOrigin};
use env::{Identity, LoginEnv, ShellEnvSource};
use run::{Control, Event, RunResult, ShellExit, ShellStream};
use store::{RunRecord, ShellHistoryEntry, ShellRunDetail, ShellStore};

pub const KEY_ENABLED: &str = "shell.enabled";
pub const KEY_LOAD_ALIASES: &str = "shell.loadAliases";
pub const KEY_TIMEOUT: &str = "shell.timeoutSecs";
pub const KEY_IMPORT_HISTORY: &str = "shell.importHistory";
/// `clipboard.clearHistoryOnQuit`, which erases this history with the clips'.
pub const KEY_CLEAR_ON_QUIT: &str = "clipboard.clearHistoryOnQuit";

/// Commands running at once, at most. A fifth is refused rather than queued: a command that
/// starts on its own a minute after ↵ is one nobody is watching.
pub const MAX_CONCURRENT: usize = 4;
/// Bytes held per stream from each end: 1 MB a run in all, stdout and stderr together.
pub const HELD_HEAD: usize = 256 * 1024;
pub const HELD_TAIL: usize = 256 * 1024;
/// A run that took longer than this, and finished with the panel hidden, says so in a notification.
pub const NOTIFY_AFTER: Duration = Duration::from_secs(10);
/// Finished runs whose whole held output stays in memory, for ↵ and ⌘C at full length.
pub const FINISHED_KEPT: usize = 16;
/// The largest stdin a command is handed.
pub const MAX_STDIN: usize = 64 * 1024 * 1024;

/// The longest text shown in full as code the field does not show ([`ShellUnseen`]). Longer is not
/// run: "shown in full" has to be true.
pub const MAX_UNSEEN: usize = 64 * 1024;
/// An arming lasts this long — a second ↵ ten minutes on is a new decision…
pub const ARM_TTL: Duration = Duration::from_secs(600);
/// …and comes at least this long after the first, so one held ↵ is not two.
pub const ARM_MIN_AGE: Duration = Duration::from_millis(300);
/// Tokens held at once; the oldest go first.
const MAX_ARMED: usize = 32;
/// Expansion tokens held at once; the oldest go first. A token is consumed by one run and expires
/// with the same reading window as a second-Enter token.
const MAX_EXPANSIONS: usize = 32;
/// The 30-day purge while Dibs stays open: first a minute after launch, then hourly.
pub const MAINTAIN_FIRST: Duration = Duration::from_secs(60);
pub const MAINTAIN_EVERY: Duration = Duration::from_secs(60 * 60);

/// What the native dialog says before shell commands are on (safety rule 6).
pub const ENABLE_TITLE: &str = "Turn on shell commands?";
pub const ENABLE_MESSAGE: &str = "Commands you run from Dibs run as you, with Dibs's privacy permissions: \
anything you have allowed Dibs — Accessibility, Full Disk Access, your files and folders — a command can use too.\n\n\
They get your login shell's environment and none of Dibs's own (no AI keys, no AWS credentials). Dibs never types \
a password. Their history, and 30 days of their output, are kept in commands.db as plain text only your account can \
read, with secrets taken out; hiding a clip takes out the output of every command it was given to. It is never synced, and \
Erase everything erases it.";
pub const ENABLE_OK: &str = "Turn On";

/// The namespace of the shell's own ⌘K verbs ("Pipe into command…").
pub const VERB_NAMESPACE: &str = "shell";

/// The shells running in this process, by the folder their `commands.db` is in — what an erase of
/// the whole history finds them by ([`erase_with_history`]).
static LIVE: Mutex<Vec<(PathBuf, std::sync::Weak<Shell>)>> = Mutex::new(Vec::new());

/// Record `shell` as the one whose history is in its `config_dir` (`lib.rs`, once it is built).
pub fn register_live(shell: &Arc<Shell>) {
    let Some(dir) = shell.deps.config_dir.clone() else { return };
    let mut live = lock(&LIVE);
    live.retain(|(_, weak)| weak.strong_count() > 0);
    live.push((dir, Arc::downgrade(shell)));
}

/// The shell's half of every erase of the whole history (`store::trash`'s last step — "Erase
/// everything now", both quit doors' "Clear history when Dibs quits", and the launch that
/// finishes one a logout cut short): with a shell running here, [`Shell::erase`] — what runs is
/// stopped and keeps nothing, this session's output and pending tokens go, `commands.db` is
/// emptied; with none (at launch, before the shell is built), its files are deleted, damaged
/// copies included.
pub fn erase_with_history(dir: &Path) -> Result<(), ShellError> {
    let running = running_in(dir);
    if running.is_empty() {
        return erase_history_files(dir);
    }
    for shell in running {
        shell.erase()?;
    }
    Ok(())
}

/// Remove an unopened shell history. This is used only by controls that explicitly promise to
/// erase all command history; ordinary open keeps refusing a newer schema without touching it.
fn erase_history_files(dir: &Path) -> Result<(), ShellError> {
    erase_damaged_history_files(dir)?;
    for suffix in ["", "-journal", "-wal", "-shm"] {
        let path = dir.join(format!("{}{suffix}", store::FILE_NAME));
        if std::fs::symlink_metadata(&path).is_ok() {
            std::fs::remove_file(&path).map_err(|e| ShellError::Store(e.to_string()))?;
        }
    }
    Ok(())
}

fn erase_damaged_history_files(dir: &Path) -> Result<(), ShellError> {
    store::remove_damaged(dir, None);
    match store::damaged_copies(dir).first() {
        Some((path, _)) => Err(ShellError::Store(format!("{} could not be removed", path.display()))),
        None => Ok(()),
    }
}

/// The shells running in this process whose `commands.db` is in `dir`.
fn running_in(dir: &Path) -> Vec<Arc<Shell>> {
    let live = lock(&LIVE);
    live.iter().filter(|(d, _)| d == dir).filter_map(|(_, weak)| weak.upgrade()).collect()
}

/// The shell's half of every hide (`store::clips::set_secret(…, true)`, once its transaction has
/// committed — the hub's ⌥S and a hide applied from another Mac alike; owner decision 2026-11-05):
/// what every run given `clip_id` printed — on stdin, in `{clipboard}`, or through a `|` from such a
/// run, however far — is replaced by [`store::HIDDEN_OUTPUT`]. With a shell running here, in place
/// ([`Shell::forget_output_given`]: its runs in memory, and a run still going records the sentence);
/// with none, in `commands.db` if there is one, as [`erase_with_history`] reaches it. Opens nothing
/// that is not there. Returns how many runs it found.
pub fn forget_output_given(dir: &Path, clip_id: &str) -> Result<usize, ShellError> {
    forget_output_given_many(dir, &[clip_id.to_owned()])
}

/// [`forget_output_given`] for one explicit erase that removed several clips. The shell history is
/// read once and the reachability graph is walked once, so “Erase deleted items now” does not scan
/// up to 5,000 runs once per clip in a large delete window.
pub fn forget_output_given_many(dir: &Path, clip_ids: &[String]) -> Result<usize, ShellError> {
    if clip_ids.is_empty() {
        return Ok(0);
    }
    let running = running_in(dir);
    if running.is_empty() {
        if !dir.join(store::FILE_NAME).exists() {
            return Ok(0);
        }
        let store = ShellStore::open_existing_without_recovery(dir).map_err(|e| ShellError::Store(e.to_string()))?;
        let recorded = store.given_runs().map_err(|e| ShellError::Store(e.to_string()))?;
        let runs: Vec<(String, Vec<String>)> = recorded.into_iter().map(|r| (r.id, tokens(&r.stdin_kind))).collect();
        let reached = given_clips(clip_ids, &runs);
        store.hide_output(&reached).map_err(|e| ShellError::Store(e.to_string()))?;
        return Ok(reached.len());
    }
    let mut found = 0;
    for shell in running {
        found += shell.forget_output_given_many(clip_ids)?;
    }
    Ok(found)
}

/// `stdin_kind`'s tokens.
fn tokens(stdin_kind: &str) -> Vec<String> {
    stdin_kind.split(',').map(str::to_owned).collect()
}

/// The runs given `clip_id`, out of `runs` (each with what it was given): those naming it exactly
/// (`clip:ab` is not `clip:abc`), then each run piped from one of those (`run:<id>`), and on. Each
/// run at most once, so a history that loops — none is written so, but a damaged one could be —
/// ends, after no more steps than there are runs.
fn given_clip<'a>(clip_id: &str, runs: &'a [(String, Vec<String>)]) -> Vec<&'a str> {
    given_clips(&[clip_id.to_owned()], runs)
}

/// [`given_clip`] for several clips at once. One graph walk, because an explicit erase may remove
/// a delete window much larger than the bounded shell history.
fn given_clips<'a>(clip_ids: &[String], runs: &'a [(String, Vec<String>)]) -> Vec<&'a str> {
    let wanted: std::collections::HashSet<String> =
        clip_ids.iter().map(|id| format!("{GIVEN_CLIP}{id}")).collect();
    let mut piped_from: HashMap<&str, Vec<&'a str>> = HashMap::new();
    for (id, given) in runs {
        for parent in given.iter().filter_map(|t| t.strip_prefix(GIVEN_RUN)) {
            piped_from.entry(parent).or_default().push(id.as_str());
        }
    }
    let mut reached: Vec<&'a str> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut next: VecDeque<&'a str> = runs
        .iter()
        .filter(|(_, given)| given.iter().any(|token| wanted.contains(token)))
        .map(|(id, _)| id.as_str())
        .collect();
    while let Some(id) = next.pop_front() {
        if !seen.insert(id) {
            continue;
        }
        reached.push(id);
        if let Some(children) = piped_from.get(id) {
            next.extend(children.iter().copied());
        }
    }
    reached
}

pub fn enabled(settings: &Settings) -> bool {
    settings.get_bool(KEY_ENABLED) == Some(true)
}

/// Whether the ⌘K palette must hold `id` back right now: a shell verb, with the shell off.
pub fn withholds_verb(settings: &Settings, id: &str) -> bool {
    id.split_once('.').is_some_and(|(ns, _)| ns == VERB_NAMESPACE) && !enabled(settings)
}

/// Why `set_setting` will not make this change, if it will not: `shell.enabled` goes on only through
/// [`Shell::enable`]'s native dialog, so nothing the webview can send turns commands on.
pub fn refuses_setting(key: &str, value: &serde_json::Value, settings: &Settings) -> Option<String> {
    (key == KEY_ENABLED && value.as_bool() == Some(true) && !enabled(settings)).then(|| {
        "Shell commands are turned on in a dialog of macOS's own — use the switch in Settings › Shell, or ! in the panel."
            .to_owned()
    })
}

/// `shell.timeoutSecs`, within the schema's bounds.
pub fn timeout(settings: &Settings) -> Duration {
    Duration::from_secs(settings.get_i64(KEY_TIMEOUT).unwrap_or(120).clamp(5, 3600) as u64)
}

// ─── The wire ────────────────────────────────────────────────────────────────

/// What a command reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShellStdin {
    #[default]
    None,
    /// A clip's text — `!|` and "Pipe into command…". Never a hidden clip.
    #[serde(rename_all = "camelCase")]
    Clip { clip_id: String },
    /// A run's stdout — `|` on a finished run.
    #[serde(rename_all = "camelCase")]
    Run { run_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellRunRequest {
    pub command: String,
    /// The chip's folder. `None` is the last one used, else home.
    pub cwd: Option<String>,
    #[serde(default)]
    pub stdin: ShellStdin,
    #[serde(default)]
    pub provenance: ShellProvenance,
    /// The second ↵: what [`Shell::arm`] issued for exactly this run. Needed when the arming said so.
    #[serde(default)]
    pub token: Option<String>,
    /// A saved command's filled placeholders — the script's `$1`, `$2`… ([`Shell::expand`]).
    #[serde(default)]
    pub args: Vec<String>,
    /// The one-use proof [`Shell::expand`] issued for exactly `args` and their clip ids.
    #[serde(default)]
    pub expansion_token: Option<String>,
    /// `false` is ⌥S: run it, and keep no record.
    #[serde(default = "yes")]
    pub record: bool,
    /// The run this one follows up on (`|`), for the thread.
    #[serde(default)]
    pub parent_run_id: Option<String>,
}

fn yes() -> bool {
    true
}

/// The first ↵: everything the run (or ⌘T) will be, so the token is bound to all of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellArmRequest {
    pub command: String,
    pub cwd: Option<String>,
    #[serde(default)]
    pub stdin: ShellStdin,
    #[serde(default)]
    pub provenance: ShellProvenance,
    #[serde(default)]
    pub args: Vec<String>,
    /// The proof [`Shell::expand`] issued for these exact arguments. Arming validates it; running
    /// consumes it.
    #[serde(default)]
    pub expansion_token: Option<String>,
    /// ⌘T rather than ↵: the terminal's rules (one line; an interactive command is fine). A
    /// command that needs a terminal goes there on ↵ too ([`ShellArmed::terminal`]).
    #[serde(default)]
    pub terminal: bool,
}

/// Where code the field does not show comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShellUnseenSource {
    /// A clip piped in, read by a shell or `xargs`.
    Clip,
    /// An earlier run's output piped in, read by a shell or `xargs`.
    Run,
    /// The clipboard, run by `pbpaste | sh` or `sh -c "$(pbpaste)"`.
    Clipboard,
    /// A saved command's filled placeholder.
    Argument,
}

/// Text a command would use that is not in the field — shown in full, above it, before its second ↵.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellUnseen {
    pub source: ShellUnseenSource,
    /// `stdin`, `clipboard`, `$1`.
    pub label: String,
    /// All of it, never cut (at most [`MAX_UNSEEN`]).
    pub text: String,
    #[ts(type = "number")]
    pub bytes: u64,
    pub lines: u32,
}

/// What the first ↵ learned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellArmed {
    /// For the second ↵. `None` when one ↵ is enough: run it now.
    pub token: Option<String>,
    pub verdict: ShellVerdict,
    /// Where the command came from, after [`Shell::effective_provenance`].
    pub provenance: ShellProvenance,
    pub unseen: Vec<ShellUnseen>,
    /// It goes to the terminal ([`Shell::open_terminal`]) — asked for (⌘T), or it needs one.
    pub terminal: bool,
}

/// ⌘T.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellTerminalRequest {
    pub command: String,
    pub cwd: Option<String>,
    #[serde(default)]
    pub provenance: ShellProvenance,
    #[serde(default)]
    pub token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellStarted {
    pub run_id: String,
    pub command: String,
    pub cwd: ShellCwd,
    #[ts(type = "number")]
    pub started_at: i64,
    pub verdict: ShellVerdict,
    /// Given something Ask never reads ([`ClipText::kept_from_ai`]), so ⌘↵ on it is refused
    /// ([`Shell::ask_context`]) and the panel does not offer it (AGENTS.md §1.1). A history row
    /// says the same with its `stdin_kind`.
    pub kept_from_ai: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellOutputEvent {
    pub run_id: String,
    pub stream: ShellStream,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellTailEvent {
    pub run_id: String,
    pub stream: ShellStream,
    /// The stream's latest end, replacing the last tail.
    pub text: String,
    #[ts(type = "number")]
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellExitEvent {
    pub run_id: String,
    pub exit: ShellExit,
    #[ts(type = "number")]
    pub output_bytes: u64,
    /// The held output is not all of it — "Show all" shows the first and last 256 KB.
    pub output_cut: bool,
    /// Written to `commands.db` (not ⌥S, and the store was there).
    pub recorded: bool,
    /// A secret was taken out of the recorded command.
    pub redacted: bool,
}

/// The shell exited and left a background job in its process group: still running, until the
/// group is empty — ⌃C, the timeout and quitting stop it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellBackgroundEvent {
    pub run_id: String,
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellFailedEvent {
    pub run_id: String,
    pub message: String,
}

/// What a run sends the panel, through a Tauri `Channel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShellEvent {
    Started(ShellStarted),
    Output(ShellOutputEvent),
    Tail(ShellTailEvent),
    Background(ShellBackgroundEvent),
    Exit(ShellExitEvent),
    /// It could not be started after all.
    Failed(ShellFailedEvent),
}

/// What ⌘C copies from a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShellPart {
    /// stdout — what ↵ pastes.
    Stdout,
    /// stdout then stderr.
    Output,
    Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellEnvInfo {
    pub source: ShellEnvSource,
    pub shell: String,
    #[ts(type = "number")]
    pub captured_at: u64,
    /// How many folders `PATH` has — enough for Settings to say "your PATH, 14 folders".
    pub path_folders: u32,
}

/// A saved command's placeholders, filled — as positional arguments, never spliced into the text.
/// Crosses IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellExpansion {
    /// Opaque proof binding these exact arguments to the clips Rust read. One run may redeem it.
    pub token: String,
    pub command: String,
    /// The arguments, `$1` first: data the shell never parses.
    pub args: Vec<String>,
    /// Which placeholder each argument fills, in the same order: `clipboard`, `selection`, `query`.
    pub filled: Vec<String>,
    /// `clip` when text from the clipboard or a selection went in — a second ↵, like a paste.
    pub provenance: ShellProvenance,
}

/// `commands.db`'s `stdin_kind` for a run given anything Ask never reads, on stdin or in
/// `{clipboard}`: `clip` and `run`'s private twins, by what was piped in (`store::RunRecord`'s
/// doc) — the first token, with what it was given by id after it, in the same column.
const STDIN_PRIVATE_CLIP: &str = "privateClip";
const STDIN_PRIVATE_RUN: &str = "privateRun";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShellError {
    #[error("Shell commands are off. Turn them on in Settings › Shell.")]
    Disabled,
    #[error("There is no command to run.")]
    Empty,
    #[error("{0} needs a terminal — ⌘T opens it there.")]
    Interactive(String),
    #[error("This command needs a second ↵ — read it first.")]
    NeedsConfirmation,
    #[error("Read it first, then press ↵ again.")]
    TooSoon,
    #[error("What this command would run has changed since you read it — read it again, then press ↵.")]
    Changed,
    #[error("The filled values are no longer available — press ↵ again to fill and review them.")]
    ExpansionExpired,
    #[error("{0}")]
    Unseen(String),
    #[error("A command of more than one line can't go to a terminal: it would run each line as it arrived. Run it here instead.")]
    MultiLine,
    #[error("Four commands are already running. Wait for one, or stop one with ⌃C.")]
    Busy,
    #[error("{0}")]
    Stdin(String),
    #[error("{0}")]
    Folder(String),
    #[error("{0}")]
    Store(String),
    #[error("That run is gone.")]
    NoSuchRun,
    #[error("This command was given a clip that is never sent to an AI provider, so what it printed is not sent either. Ask without it by typing your question.")]
    KeptFromAi,
    #[error("Dibs cannot tell what this command was given because its source clip or command is gone, so what it printed is not sent to an AI provider. Ask without it by typing your question.")]
    UnknownInput,
    #[error("Dibs could not read the shell history to check what this command was given, so what it printed is not sent to an AI provider. Try again, or ask without it by typing your question.")]
    Unchecked,
    /// ↵, ⌘C or `|` on a run whose output a hide replaced ([`forget_output_given`]).
    #[error("{}", store::HIDDEN_OUTPUT)]
    OutputHidden,
}

// ─── The service's dependencies ──────────────────────────────────────────────

/// The newest clip, as `{clipboard}` fills it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewestClip {
    /// Which clip, so a run handed its text back can be asked about again when it is hidden later
    /// ([`Shell::run_is_private`]).
    pub id: String,
    pub text: String,
    /// Ask never reads it ([`ClipText::kept_from_ai`]): judged from the same read as the text, so
    /// a copy landing between two reads cannot make one say what the other did not.
    pub kept_from_ai: bool,
}

/// A clip's text, for stdin and `{clipboard}` — and the refusal of a hidden clip.
pub trait ClipText: Send + Sync {
    fn text(&self, clip_id: &str) -> Result<String, String>;
    /// The newest clip's text, for `{clipboard}`, and whether Ask never reads it. Not defaulted: a
    /// fake that forgot the second half would accept what production refuses (AGENTS.md §1.5).
    fn newest(&self) -> Result<NewestClip, String>;
    /// What is on the system clipboard now, as text — what `pbpaste` in a command would print —
    /// refused when it is marked private (a password manager's copy). At most [`MAX_UNSEEN`].
    fn pasteboard(&self) -> Result<String, String>;
    /// Whether Ask never reads this clip — hidden, from a password manager, or marked private by its
    /// app (`capture::secrecy::clip_is_uncertain`). It may still be piped; what it was piped into
    /// is then never asked about ([`Shell::ask_context`]).
    fn kept_from_ai(&self, _clip_id: &str) -> bool {
        false
    }
    /// Whether the clip still exists. A missing id has unknown provenance; it is refused like a
    /// private input but gets truthful copy rather than being called private.
    fn known(&self, _clip_id: &str) -> bool {
        true
    }
    /// One reading for the question Ask asks. Production overrides this so a clip cannot disappear
    /// between an existence check and its secrecy check.
    fn ask_privacy(&self, clip_id: &str) -> InputPrivacy {
        if !self.known(clip_id) {
            InputPrivacy::Unknown
        } else if self.kept_from_ai(clip_id) {
            InputPrivacy::KeptFromAi
        } else {
            InputPrivacy::Allowed
        }
    }
    /// Whether this clip is hidden now — what a run given it then keeps none of, asked as the run is
    /// recorded ([`Shell::finish`]), for a hide that landed before the run was listed. Only hidden: a
    /// password manager's clip may be piped and what it printed kept (never asked about). A clip
    /// that is gone is not hidden — its hide, if it had one, already took what its runs printed. Not
    /// defaulted, as `newest` is not: a fake that forgot it would keep what production forgets.
    fn hidden(&self, clip_id: &str) -> bool;
}

/// A yes-or-no asked by the system rather than the webview, so nothing the panel's page can do
/// answers it. Blocking: called off the main thread.
pub trait Confirmer: Send + Sync {
    /// `true` only when the user chose `ok`.
    fn confirm(&self, title: &str, message: &str, ok: &str) -> bool;
}

pub trait Notifier: Send + Sync {
    fn notify(&self, title: &str, body: &str);
}

/// Everything the service is handed rather than finding for itself, so a test can hand it fakes.
pub struct Deps {
    pub settings: Arc<Settings>,
    pub identity: Identity,
    /// Where `commands.db` lives. `None` keeps the history in memory (tests).
    pub config_dir: Option<PathBuf>,
    pub probe: Arc<dyn CwdProbe>,
    pub launcher: Arc<dyn terminal::Launcher>,
    pub notifier: Arc<dyn Notifier>,
    pub clips: Arc<dyn ClipText>,
    pub panel_visible: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Whether an app with this bundle id is installed, for ⌘T's choice.
    pub installed: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// The enable dialog.
    pub confirmer: Arc<dyn Confirmer>,
}

/// One run Dibs started this session.
struct LiveRun {
    command: String,
    cwd: PathBuf,
    started_at: i64,
    /// The erase generation it started in ([`Shell::erase`]); a run from an earlier one keeps
    /// nothing, in memory or on disk.
    session: u64,
    /// `commands.db`'s epoch when it started — `None` for ⌥S, or when the store would not open.
    store_epoch: Option<i64>,
    provenance: ShellProvenance,
    /// Given a clip Ask never reads (`ClipText::kept_from_ai`) on stdin or in `{clipboard}`, or the
    /// output of a run that was: never asked about ([`Shell::ask_context`]), and recorded so in
    /// `commands.db` (`stdin_kind`).
    private_input: bool,
    /// What it was given — `clip:<id>` for a clip on stdin or in `{clipboard}`, `run:<id>` for a run's
    /// output — asked again at ⌘↵, since a clip may be hidden after the run started
    /// ([`Shell::run_is_private`]), and followed forward by a hide ([`Shell::forget_output_given`]).
    /// Recorded as `stdin_kind`, after the private kind when `private_input` is set.
    given: Vec<String>,
    /// A clip it was given has been hidden since it started ([`Shell::forget_output_given`]): what
    /// it printed is not shown, sent on or kept — its output events stop, and it records
    /// [`store::HIDDEN_OUTPUT`].
    hidden: AtomicBool,
    control: Arc<Control>,
    pid: AtomicU32,
    finished: Mutex<Option<Finished>>,
}

struct Finished {
    result: RunResult,
}

/// What [`Shell::runs_given_clip`] tells both callers: every attributable run
/// whose card may need clearing, and the subset whose output has not been masked
/// by an earlier hide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsGivenClip {
    pub run_ids: Vec<String>,
    pub newly_masked: usize,
}

/// What [`Shell::held_runs`] found: every run live or recorded, with what each was given by id.
struct HeldRuns {
    given: Vec<(String, Vec<String>)>,
    live: HashMap<String, Arc<LiveRun>>,
    /// Recorded runs whose output the 30-day purge already took.
    purged: std::collections::HashSet<String>,
    /// Recorded or live runs whose output an earlier hide already masked.
    hidden: std::collections::HashSet<String>,
}

/// What a run holds in memory once a clip it was given is hidden: [`store::HIDDEN_OUTPUT`] and
/// nothing — so [`Shell::detail`], ↵'s check and the record show the sentence, and the text goes.
fn hide_held(result: &mut RunResult) {
    let mut sentence = output::HeadTail::new(HELD_HEAD, HELD_TAIL);
    sentence.push(store::HIDDEN_OUTPUT.as_bytes());
    result.stdout = sentence;
    result.stderr = output::HeadTail::new(HELD_HEAD, HELD_TAIL);
}

/// What a token was issued for. Equal or refused.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Bound {
    command: String,
    cwd: PathBuf,
    stdin: ShellStdin,
    args: Vec<String>,
    terminal: bool,
    unseen: Vec<String>,
}

struct Armed {
    bound: Bound,
    at: Instant,
}

/// Clipboard provenance bound to one exact argument vector by [`Shell::expand`].
#[derive(Clone)]
struct Expansion {
    args: Vec<String>,
    clip_ids: Vec<String>,
    kept_from_ai: bool,
    at: Instant,
}

/// A command's judgement, with what it would run that is not in the field.
struct Assessment {
    verdict: ShellVerdict,
    provenance: ShellProvenance,
    unseen: Vec<ShellUnseen>,
    stdin: run::Stdin,
    cwd: PathBuf,
    bound: Bound,
}

/// The shell service. One per app, managed by Tauri.
pub struct Shell {
    deps: Deps,
    store: Mutex<Option<Arc<ShellStore>>>,
    env: tokio::sync::Mutex<Option<Arc<LoginEnv>>>,
    live: Mutex<HashMap<String, Arc<LiveRun>>>,
    finished_order: Mutex<VecDeque<String>>,
    permits: Arc<tokio::sync::Semaphore>,
    last_cwd: Mutex<Option<PathBuf>>,
    /// Dibs is on its way out: a run that ends now is not recorded, so nothing lands in
    /// `commands.db` after "Clear history when Dibs quits" has erased it.
    quitting: AtomicBool,
    /// One-shot tokens for second ↵s, by token.
    armed: Mutex<HashMap<String, Armed>>,
    /// Bumped by every erase: a run that started before one keeps nothing.
    session: AtomicU64,
    /// One-use expansion tokens, bound to exact arguments and the clip ids Rust read. This makes
    /// provenance belong to a run instead of to a process-global digest that an unrelated fill can
    /// evict or a later equal string can accidentally inherit.
    expansions: Mutex<HashMap<String, Expansion>>,
    /// Held by a hide's pass over the runs ([`Shell::forget_output_given`]) and by a run's record
    /// step ([`Shell::finish`]), so a hide cannot land between a run's "is it hidden?" and its write.
    hiding: Mutex<()>,
}

/// How far ⌘↵ follows a run's `|` input back through the runs before it: a chain longer than any
/// typed by hand. Past it, the run counts as given something Ask never reads (fail closed).
const GIVEN_DEPTH: usize = 16;

/// A token of what a run was given, in [`LiveRun::given`] and `commands.db`'s `stdin_kind`: a clip on
/// stdin or in `{clipboard}`, or the run whose output was piped in.
const GIVEN_CLIP: &str = "clip:";
const GIVEN_RUN: &str = "run:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputPrivacy {
    Allowed,
    KeptFromAi,
    Unknown,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shell {
    pub fn new(deps: Deps) -> Self {
        Self {
            deps,
            store: Mutex::new(None),
            env: tokio::sync::Mutex::new(None),
            live: Mutex::new(HashMap::new()),
            finished_order: Mutex::new(VecDeque::new()),
            permits: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT)),
            last_cwd: Mutex::new(None),
            quitting: AtomicBool::new(false),
            armed: Mutex::new(HashMap::new()),
            session: AtomicU64::new(0),
            expansions: Mutex::new(HashMap::new()),
            hiding: Mutex::new(()),
        }
    }

    pub fn enabled(&self) -> bool {
        enabled(&self.deps.settings)
    }

    fn require_enabled(&self) -> Result<(), ShellError> {
        if self.enabled() {
            Ok(())
        } else {
            Err(ShellError::Disabled)
        }
    }

    /// `commands.db`, opened the first time it is needed — never at launch, so a user who never
    /// turns the shell on never has the file.
    pub fn store(&self) -> Result<Arc<ShellStore>, ShellError> {
        let mut slot = lock(&self.store);
        if let Some(store) = slot.as_ref() {
            return Ok(store.clone());
        }
        let opened = match &self.deps.config_dir {
            Some(dir) => ShellStore::open(dir),
            None => ShellStore::open_in_memory(),
        }
        .map_err(|e| ShellError::Store(format!("The shell history could not be opened: {e}")))?;
        let opened = Arc::new(opened);
        *slot = Some(opened.clone());
        Ok(opened)
    }

    pub fn classify(&self, command: &str, provenance: ShellProvenance) -> ShellVerdict {
        classify::classify(command, provenance)
    }

    /// The login environment, captured on first use.
    pub async fn login_env(&self) -> Arc<LoginEnv> {
        let mut slot = self.env.lock().await;
        if let Some(env) = slot.as_ref() {
            return env.clone();
        }
        let captured = Arc::new(env::capture(&self.deps.identity, env::CAPTURE_TIMEOUT, store::now_ms().max(0) as u64).await);
        *slot = Some(captured.clone());
        captured
    }

    /// Capture the login environment again — after the user changed their `.zshrc`.
    pub async fn refresh_env(&self) -> Result<ShellEnvInfo, ShellError> {
        self.require_enabled()?;
        *self.env.lock().await = None;
        let env = self.login_env().await;
        Ok(env_info(env.as_ref()))
    }

    /// The chip: resolved from Finder, the terminal, the last folder or home — or, with `cd`,
    /// moved from `from`.
    pub fn cwd(&self, cd: Option<&str>, from: Option<&str>) -> Result<ShellCwd, ShellError> {
        self.require_enabled()?;
        let home = &self.deps.identity.home;
        match cd {
            Some(arg) => {
                let base = from.map(PathBuf::from).filter(|p| p.is_dir()).unwrap_or_else(|| self.last_or_home());
                let path = cwd::parse_cd(arg, &base, home).map_err(ShellError::Folder)?;
                *lock(&self.last_cwd) = Some(path.clone());
                Ok(cwd::describe(&path, ShellCwdOrigin::Chosen, home))
            }
            None => {
                let last = lock(&self.last_cwd).clone();
                Ok(cwd::resolve(self.deps.probe.as_ref(), last.as_deref(), home))
            }
        }
    }

    fn last_or_home(&self) -> PathBuf {
        lock(&self.last_cwd)
            .clone()
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.deps.identity.home.clone())
    }

    /// Fill a saved command's `{clipboard}`, `{selection}` and `{query}` — in one pass, as the
    /// script's positional arguments ([`positional`]). The text goes to the shell as `$1`, `$2`…,
    /// which it never parses, so nothing in a clip can become syntax however it is quoted.
    ///
    /// `selection` reads the app in front's selection, or says why it will not
    /// (`ai::selection::for_a_command`). It is called only when the command really names
    /// `{selection}` — not one that is escaped or inside a value — so nothing is read otherwise.
    pub fn expand(
        &self,
        command: &str,
        query: &str,
        selection: &dyn Fn() -> Result<Option<String>, String>,
    ) -> Result<ShellExpansion, ShellError> {
        self.require_enabled()?;
        let (script, names) = positional(command, &["query", "clipboard", "selection"]);
        let mut args = Vec::new();
        let mut foreign = false;
        let mut clip_ids = Vec::new();
        let mut kept_from_ai = false;
        for name in &names {
            args.push(match name.as_str() {
                "query" => {
                    if query.trim().is_empty() {
                        return Err(ShellError::Stdin("This command takes text after it — type it after the name.".into()));
                    }
                    query.trim().to_owned()
                }
                "clipboard" => {
                    foreign = true;
                    let newest = self.deps.clips.newest().map_err(ShellError::Stdin)?;
                    // The same act as `!|`: Dibs hands a clip's text to a command, so what the
                    // command prints is never asked about either (fix round 4, ruling 1). The id and
                    // privacy flag travel only through the opaque expansion token, never by matching
                    // the text again.
                    kept_from_ai |= newest.kept_from_ai;
                    if !clip_ids.contains(&newest.id) {
                        clip_ids.push(newest.id.clone());
                    }
                    newest.text
                }
                _ => {
                    foreign = true;
                    selection()
                        .map_err(ShellError::Stdin)?
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| ShellError::Stdin("Nothing is selected in the app behind Dibs.".into()))?
                }
            });
        }
        let token = self.remember_expansion(args.clone(), clip_ids, kept_from_ai);
        Ok(ShellExpansion {
            token,
            command: script,
            args,
            filled: names,
            provenance: if foreign { ShellProvenance::Clip } else { ShellProvenance::Typed },
        })
    }

    fn remember_expansion(&self, args: Vec<String>, clip_ids: Vec<String>, kept_from_ai: bool) -> String {
        let token = uuid::Uuid::now_v7().to_string();
        let mut expansions = lock(&self.expansions);
        expansions.retain(|_, entry| entry.at.elapsed() <= ARM_TTL);
        while expansions.len() >= MAX_EXPANSIONS {
            let Some(oldest) = expansions.iter().min_by_key(|(_, entry)| entry.at).map(|(token, _)| token.clone()) else {
                break;
            };
            expansions.remove(&oldest);
        }
        expansions.insert(token.clone(), Expansion { args, clip_ids, kept_from_ai, at: Instant::now() });
        token
    }

    /// Validate an expansion token without consuming it. The first Enter needs this so it judges
    /// the exact values Rust filled; the run consumes it only after every other refusal clears.
    fn expansion(&self, token: Option<&str>, args: &[String]) -> Result<Option<Expansion>, ShellError> {
        if token.is_none() && args.is_empty() {
            return Ok(None);
        }
        let token = token.ok_or(ShellError::ExpansionExpired)?;
        let mut expansions = lock(&self.expansions);
        expansions.retain(|_, entry| entry.at.elapsed() <= ARM_TTL);
        let entry = expansions.get(token).ok_or(ShellError::ExpansionExpired)?;
        if entry.args != args {
            return Err(ShellError::Changed);
        }
        Ok(Some(entry.clone()))
    }

    fn take_expansion(&self, token: Option<&str>, args: &[String]) -> Result<Option<Expansion>, ShellError> {
        self.expansion(token, args)?;
        match token {
            Some(token) => lock(&self.expansions).remove(token).ok_or(ShellError::ExpansionExpired).map(Some),
            None => Ok(None),
        }
    }

    /// Where `command` came from, at its worst: the panel's word, or — when the same text was
    /// once pasted, clipped or written by Ask — that. An edit, a pin, an undo or a re-run cannot
    /// make a foreign command typed.
    pub fn effective_provenance(&self, command: &str, requested: ShellProvenance) -> ShellProvenance {
        if requested.is_foreign() {
            return requested;
        }
        match self.store().map(|s| s.provenance_of(command)) {
            Ok(Ok(Some(stored))) if stored.is_foreign() => stored,
            _ => requested,
        }
    }

    fn resolve_cwd(&self, cwd: Option<&str>) -> Result<PathBuf, ShellError> {
        match cwd.map(str::trim).filter(|c| !c.is_empty()) {
            Some(c) => {
                let p = PathBuf::from(c);
                if !p.is_absolute() || !p.is_dir() {
                    return Err(ShellError::Folder(format!("{} is not a folder", cwd::display(&p, &self.deps.identity.home))));
                }
                Ok(p)
            }
            None => Ok(self.last_or_home()),
        }
    }

    /// Judge a command as it would run: its verdict for its real provenance, and everything it
    /// would run that the field does not show.
    fn assess(
        &self,
        command: &str,
        cwd: Option<&str>,
        stdin: &ShellStdin,
        requested: ShellProvenance,
        args: &[String],
        terminal: bool,
    ) -> Result<Assessment, ShellError> {
        let provenance = self.effective_provenance(command, requested);
        let piped = !terminal && *stdin != ShellStdin::None;
        let mut verdict = classify::classify_piped(command, provenance, piped);
        let cwd = self.resolve_cwd(cwd)?;
        let stdin_bytes = if terminal { run::Stdin::Null } else { self.stdin_for(stdin)? };
        let mut unseen = Vec::new();
        if let run::Stdin::Bytes(bytes) = &stdin_bytes {
            // Read as code by a shell or `xargs` — or by anything this check cannot read, which
            // includes a program computed from it (`sh -c "$(cat)"`, `eval "$(cat)"`).
            if classify::stdin_is_code(command) || verdict.risk >= classify::ShellRisk::Opaque {
                let source = match stdin {
                    ShellStdin::Run { .. } => ShellUnseenSource::Run,
                    _ => ShellUnseenSource::Clip,
                };
                unseen.push(unseen_text(source, "stdin", bytes)?);
                verdict.risk = verdict.risk.max(classify::ShellRisk::Opaque);
                verdict.reasons.insert(0, "runs the text piped into it as code — shown in full above".into());
                verdict.needs_confirmation = true;
            }
        }
        if classify::runs_clipboard(command) {
            let text = self.deps.clips.pasteboard().map_err(ShellError::Unseen)?;
            unseen.push(unseen_text(ShellUnseenSource::Clipboard, "clipboard", text.as_bytes())?);
            verdict.needs_confirmation = true;
        }
        for (i, arg) in args.iter().enumerate() {
            unseen.push(unseen_text(ShellUnseenSource::Argument, format!("${}", i + 1), arg.as_bytes())?);
        }
        let bound = Bound {
            command: command.to_owned(),
            cwd: cwd.clone(),
            stdin: if terminal { ShellStdin::None } else { stdin.clone() },
            args: args.to_vec(),
            terminal,
            unseen: unseen.iter().map(|u| u.text.clone()).collect(),
        };
        Ok(Assessment { verdict, provenance, unseen, stdin: stdin_bytes, cwd, bound })
    }

    /// The first ↵. When one is not enough, a token for the second — bound to exactly this command,
    /// folder, stdin, arguments and unseen text, good once, from [`ARM_MIN_AGE`] to [`ARM_TTL`].
    pub fn arm(&self, request: &ShellArmRequest) -> Result<ShellArmed, ShellError> {
        self.require_enabled()?;
        let command = normalize(&request.command)?;
        self.expansion(request.expansion_token.as_deref(), &request.args)?;
        let mut a = self.assess(&command, request.cwd.as_deref(), &request.stdin, request.provenance, &request.args, request.terminal)?;
        // ↵ on a command that needs a terminal is ⌘T — judged, and armed, by the terminal's rules.
        let terminal = request.terminal || a.verdict.interactive.is_some();
        if terminal && !request.terminal {
            if request.stdin != ShellStdin::None || !request.args.is_empty() {
                return Err(ShellError::Interactive(a.verdict.interactive.clone().unwrap_or_default()));
            }
            a = self.assess(&command, request.cwd.as_deref(), &ShellStdin::None, request.provenance, &[], true)?;
        }
        if terminal && a.verdict.multiline {
            return Err(ShellError::MultiLine);
        }
        let token = a.verdict.needs_confirmation.then(|| {
            // Not a secret from the page, which hands it back: what makes it a second ↵ is that it
            // is spent once, on exactly what was shown. A v7's 74 random bits keep it unguessable.
            let token = uuid::Uuid::now_v7().to_string();
            let mut armed = lock(&self.armed);
            armed.retain(|_, entry| entry.at.elapsed() <= ARM_TTL);
            while armed.len() >= MAX_ARMED {
                let Some(oldest) = armed.iter().min_by_key(|(_, e)| e.at).map(|(k, _)| k.clone()) else { break };
                armed.remove(&oldest);
            }
            armed.insert(token.clone(), Armed { bound: a.bound.clone(), at: Instant::now() });
            token
        });
        Ok(ShellArmed { token, verdict: a.verdict, provenance: a.provenance, unseen: a.unseen, terminal })
    }

    /// The second ↵: spend `token` on `bound`, or say why not.
    fn redeem(&self, token: Option<&str>, bound: &Bound) -> Result<(), ShellError> {
        let token = token.ok_or(ShellError::NeedsConfirmation)?;
        let mut armed = lock(&self.armed);
        let age = armed.get(token).ok_or(ShellError::NeedsConfirmation)?.at.elapsed();
        if age > ARM_TTL {
            armed.remove(token);
            return Err(ShellError::NeedsConfirmation);
        }
        if age < ARM_MIN_AGE {
            return Err(ShellError::TooSoon);
        }
        let entry = armed.remove(token).ok_or(ShellError::NeedsConfirmation)?;
        if &entry.bound != bound {
            return Err(ShellError::Changed);
        }
        Ok(())
    }

    /// Start a run. Returns once it is under way; everything after goes to `sink`.
    pub async fn start(
        self: &Arc<Self>,
        request: ShellRunRequest,
        sink: Arc<dyn Fn(ShellEvent) + Send + Sync>,
    ) -> Result<ShellStarted, ShellError> {
        self.require_enabled()?;
        let command = normalize(&request.command)?;
        self.expansion(request.expansion_token.as_deref(), &request.args)?;
        // First, because the first capture can take seconds: the clipboard this command runs is read
        // just below and compared with the one the user read, with nothing slow between that read
        // and the child's own `pbpaste`.
        let login = self.login_env().await;
        let assessed = self.assess(&command, request.cwd.as_deref(), &request.stdin, request.provenance, &request.args, false)?;
        if let Some(program) = &assessed.verdict.interactive {
            return Err(ShellError::Interactive(program.clone()));
        }
        if assessed.verdict.needs_confirmation {
            self.redeem(request.token.as_deref(), &assessed.bound)?;
        }
        let Assessment { verdict, provenance, stdin, cwd, .. } = assessed;
        let home = self.deps.identity.home.clone();
        let permit = self.permits.clone().try_acquire_owned().map_err(|_| ShellError::Busy)?;
        // Spend only once the command has cleared every refusal above. A second run with the same
        // page-held token cannot inherit the first run's clip ids.
        let expansion = self.take_expansion(request.expansion_token.as_deref(), &request.args)?;

        let spec = run::RunSpec {
            program: run::Program::Shell {
                shell: env::posix_shell(&login.shell),
                script: command.clone(),
                interactive: self.deps.settings.get_bool(KEY_LOAD_ALIASES) == Some(true),
                args: request.args.clone(),
            },
            cwd: cwd.clone(),
            stdin,
            env: env::child_env(&login, &cwd),
            timeout: Some(timeout(&self.deps.settings)),
            head_cap: HELD_HEAD,
            tail_cap: HELD_TAIL,
            strip: true,
            keep_background: true,
        };

        let run_id = uuid::Uuid::now_v7().to_string();
        let started_at = store::now_ms();
        let private_input = self.private_input(&request.stdin)
            || expansion.as_ref().is_some_and(|entry| entry.kept_from_ai);
        let given = self.given(&request.stdin, expansion.as_ref());
        let live = Arc::new(LiveRun {
            command: command.clone(),
            cwd: cwd.clone(),
            started_at,
            session: self.session.load(Ordering::SeqCst),
            store_epoch: if request.record { self.store().ok().map(|s| s.epoch()) } else { None },
            provenance,
            private_input,
            given,
            hidden: AtomicBool::new(false),
            control: Control::new(),
            pid: AtomicU32::new(0),
            finished: Mutex::new(None),
        });
        lock(&self.live).insert(run_id.clone(), live.clone());
        *lock(&self.last_cwd) = Some(cwd.clone());

        let started = ShellStarted {
            run_id: run_id.clone(),
            command: command.clone(),
            cwd: cwd::describe(&cwd, ShellCwdOrigin::Chosen, &home),
            started_at,
            verdict,
            kept_from_ai: private_input,
        };
        sink(ShellEvent::Started(started.clone()));

        let this = self.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let id = run_id.clone();
            let events = sink.clone();
            let live_for_pid = live.clone();
            let outcome = run::run(spec, live.control.clone(), move |event| match event {
                Event::Started { pid } => live_for_pid.pid.store(pid, Ordering::SeqCst),
                Event::LeaderExited { code, signal } => {
                    events(ShellEvent::Background(ShellBackgroundEvent { run_id: id.clone(), code, signal }))
                }
                // A clip it was given was hidden while it ran: nothing more it prints reaches the panel.
                Event::Output { .. } | Event::Tail { .. } if live_for_pid.hidden.load(Ordering::SeqCst) => {}
                Event::Output { stream, text } => events(ShellEvent::Output(ShellOutputEvent { run_id: id.clone(), stream, text })),
                Event::Tail { stream, text, total } => {
                    events(ShellEvent::Tail(ShellTailEvent { run_id: id.clone(), stream, text, total }))
                }
                // Sent below, once the run is recorded, so the panel learns both at once.
                Event::Exit(_) => {}
            })
            .await;
            // The group is gone once `run` returns (it disarms its guard there), so the pid is no
            // longer a group to signal — `kill_all_now` must not reach a number since reused.
            live.pid.store(0, Ordering::SeqCst);
            match outcome {
                Ok(result) => this.finish(&run_id, &live, &request, result, sink.as_ref()),
                Err(e) => {
                    lock(&this.live).remove(&run_id);
                    sink(ShellEvent::Failed(ShellFailedEvent {
                        run_id: run_id.clone(),
                        message: format!("It could not be started: {e}"),
                    }));
                }
            }
        });
        Ok(started)
    }

    fn finish(&self, run_id: &str, live: &LiveRun, request: &ShellRunRequest, mut result: RunResult, sink: &(dyn Fn(ShellEvent) + Send + Sync)) {
        let output_bytes = result.stdout.total() + result.stderr.total();
        let output_cut = !result.stdout.is_whole() || !result.stderr.is_whole();
        // Erased since it started: nothing it printed is kept, here or in `commands.db`.
        let current = live.session == self.session.load(Ordering::SeqCst);
        // A clip it was given hidden since it started — here, or by a run piped into it — and it keeps
        // none of what it printed: the record step is the last chance, as `conversations::keep_turn` is
        // Ask's (owner decision 2026-11-05). Asked of the clips before the lock, since that reads the
        // history; a hide after this sets `hidden` under the lock, which the write is under too.
        let hidden_now = self.given_hidden_now(&live.given, GIVEN_DEPTH);
        let hold = lock(&self.hiding);
        if hidden_now {
            live.hidden.store(true, Ordering::SeqCst);
        }
        let hidden = live.hidden.load(Ordering::SeqCst);
        if hidden {
            hide_held(&mut result);
        }
        let mut recorded = None;
        if let (true, Some(epoch)) = (current && request.record && !self.quitting.load(Ordering::SeqCst), live.store_epoch) {
            let record = RunRecord {
                id: run_id.to_owned(),
                command: live.command.clone(),
                cwd: live.cwd.to_string_lossy().into_owned(),
                started_at_ms: live.started_at,
                exit: result.exit,
                // [`store::HIDDEN_OUTPUT`] and nothing, once hidden (`hide_held` above).
                stdout: result.stdout.text(),
                stderr: result.stderr.text(),
                output_bytes,
                output_cut,
                provenance: live.provenance,
                stdin_kind: {
                    // Given something Ask never reads: the private kind first — nothing piped in but
                    // such a clip in `{clipboard}` is still a clip it was given — then, as for every
                    // run, what it was given by id (`clip:<id>`, `run:<id>`), so a later ⌘↵ can ask
                    // again and a hide can find it.
                    let private = match (&request.stdin, live.private_input) {
                        (ShellStdin::None | ShellStdin::Clip { .. }, true) => Some(STDIN_PRIVATE_CLIP),
                        (ShellStdin::Run { .. }, true) => Some(STDIN_PRIVATE_RUN),
                        (_, false) => None,
                    };
                    let kind: Vec<&str> = private.into_iter().chain(live.given.iter().map(String::as_str)).collect();
                    (!kind.is_empty()).then(|| kind.join(","))
                },
                parent_run_id: request.parent_run_id.clone(),
            };
            // `record` checks the epoch under the file's lock, so an erase between here and the
            // write cannot be undone by it.
            match self.store().and_then(|s| s.record(&record, epoch).map_err(|e| ShellError::Store(e.to_string()))) {
                Ok(r) => recorded = r,
                Err(e) => tracing::warn!("shell: a run could not be recorded: {e}"),
            }
        }
        let exit = result.exit;
        if current {
            *lock(&live.finished) = Some(Finished { result });
            self.keep_finished(run_id);
        } else {
            lock(&self.live).remove(run_id);
        }
        drop(hold);
        if Duration::from_millis(exit.ms) > NOTIFY_AFTER && !(self.deps.panel_visible)() {
            let (title, body) = notification(&exit);
            self.deps.notifier.notify(&title, &body);
        }
        sink(ShellEvent::Exit(ShellExitEvent {
            run_id: run_id.to_owned(),
            exit,
            output_bytes,
            output_cut,
            recorded: recorded.is_some(),
            redacted: recorded.as_ref().is_some_and(|r| r.redacted),
        }));
    }

    /// Keep the last [`FINISHED_KEPT`] finished runs' output in memory; let older ones go.
    fn keep_finished(&self, run_id: &str) {
        let mut order = lock(&self.finished_order);
        order.push_back(run_id.to_owned());
        while order.len() > FINISHED_KEPT {
            if let Some(old) = order.pop_front() {
                lock(&self.live).remove(&old);
            }
        }
    }

    /// Whether a run given `stdin` is given something Ask never reads: such a clip, or the output of
    /// a run that was. One whose record cannot be read counts as private (fail closed). At a start
    /// that is all but unreachable — `stdin_for` has just read the same clip or run — so it is not
    /// told apart, as it is at ⌘↵ ([`Shell::ask_context`]).
    fn private_input(&self, stdin: &ShellStdin) -> bool {
        match stdin {
            ShellStdin::None => false,
            ShellStdin::Clip { clip_id } => self.deps.clips.kept_from_ai(clip_id),
            ShellStdin::Run { run_id } => !matches!(self.run_is_private(run_id), Ok(InputPrivacy::Allowed)),
        }
    }

    /// What a run is given, by id ([`LiveRun::given`]): the clip or run on its stdin, and each clip
    /// bound to its argument vector by the expansion token this run consumed.
    fn given(&self, stdin: &ShellStdin, expansion: Option<&Expansion>) -> Vec<String> {
        let mut given = match stdin {
            ShellStdin::None => Vec::new(),
            ShellStdin::Clip { clip_id } => vec![format!("{GIVEN_CLIP}{clip_id}")],
            ShellStdin::Run { run_id } => vec![format!("{GIVEN_RUN}{run_id}")],
        };
        for clip_id in expansion.into_iter().flat_map(|entry| &entry.clip_ids) {
            let token = format!("{GIVEN_CLIP}{clip_id}");
            if !given.contains(&token) {
                given.push(token);
            }
        }
        given
    }

    /// Whether `run_id` was given input Ask may read, input known to be kept from Ask, or input
    /// whose source no longer exists. Store failures remain errors so the caller can say it could
    /// not check; missing provenance is a known `Unknown` result with different copy.
    fn run_is_private(&self, run_id: &str) -> Result<InputPrivacy, ShellError> {
        self.run_is_private_within(run_id, GIVEN_DEPTH)
    }

    fn run_is_private_within(&self, run_id: &str, depth: usize) -> Result<InputPrivacy, ShellError> {
        // Taken out of the lock first: asking about a run piped in locks it again.
        let live = lock(&self.live).get(run_id).cloned();
        if let Some(live) = live {
            return Ok(if live.private_input { InputPrivacy::KeptFromAi } else { self.privacy_now(&live.given, depth) });
        }
        let detail = self.store()?.run(run_id).map_err(|e| ShellError::Store(e.to_string()))?;
        let Some(detail) = detail else { return Ok(InputPrivacy::Unknown) };
        let Some(kind) = detail.summary.stdin_kind else { return Ok(InputPrivacy::Allowed) };
        let given = tokens(&kind);
        Ok(match given.first().map(String::as_str) {
            // Its ids follow (`Shell::finish`); the kind alone says enough.
            Some(STDIN_PRIVATE_CLIP | STDIN_PRIVATE_RUN) => InputPrivacy::KeptFromAi,
            // Recorded before runs named what they were given: which clip cannot be told, so it is
            // not asked about, but it must not be described as known private input.
            Some("clip" | "run") => InputPrivacy::Unknown,
            _ => self.privacy_now(&given, depth),
        })
    }

    /// Whether `run_id` is still a run this service can read: live, or in `commands.db`. A store that
    /// cannot be read answers no.
    fn run_known(&self, run_id: &str) -> bool {
        let live = lock(&self.live).contains_key(run_id);
        live || self.store().ok().and_then(|s| s.run(run_id).ok().flatten()).is_some()
    }

    /// Every clip a run was given — on stdin, in `{clipboard}`, or through the runs piped into it, at
    /// most [`GIVEN_DEPTH`] back — each once, for ⌘↵'s context to name by its link.
    fn clips_given(&self, run_id: &str, depth: usize, out: &mut Vec<String>) {
        let live = lock(&self.live).get(run_id).cloned();
        let given: Vec<String> = match live {
            Some(live) => live.given.clone(),
            None => self
                .store()
                .ok()
                .and_then(|s| s.run(run_id).ok().flatten())
                .and_then(|d| d.summary.stdin_kind)
                .map(|kind| kind.split(',').map(str::to_owned).collect())
                .unwrap_or_default(),
        };
        for token in given {
            if let Some(clip_id) = token.strip_prefix(GIVEN_CLIP) {
                if !out.iter().any(|known| known == clip_id) {
                    out.push(clip_id.to_owned());
                }
            } else if let Some(parent) = token.strip_prefix(GIVEN_RUN) {
                if depth > 0 {
                    self.clips_given(parent, depth - 1, out);
                }
            }
        }
    }

    /// Classify what a run was given now. Known private input wins; otherwise any missing clip or
    /// parent makes the answer unknown. Unknown is never allowed, but it gets truthful copy.
    fn privacy_now(&self, given: &[String], depth: usize) -> InputPrivacy {
        let mut result = InputPrivacy::Allowed;
        for token in given {
            let privacy = if let Some(clip_id) = token.strip_prefix(GIVEN_CLIP) {
                self.deps.clips.ask_privacy(clip_id)
            } else if let Some(run_id) = token.strip_prefix(GIVEN_RUN) {
                if depth == 0 || !self.run_known(run_id) {
                    InputPrivacy::Unknown
                } else {
                    self.run_is_private_within(run_id, depth - 1).unwrap_or(InputPrivacy::Unknown)
                }
            } else {
                InputPrivacy::Unknown
            };
            if privacy == InputPrivacy::KeptFromAi {
                return privacy;
            }
            if privacy == InputPrivacy::Unknown {
                result = privacy;
            }
        }
        result
    }

    /// Whether any of what a run was given ([`LiveRun::given`]) is hidden now: a clip
    /// ([`ClipText::hidden`]), or a run, at most `depth` back, that was given one or whose output a
    /// hide already replaced. Not failed closed, unlike [`Shell::kept_from_ai_now`]: "a clip you
    /// have since hidden" must be true of a run that keeps the sentence — and a run listed when the
    /// hide lands is found by the hide itself ([`Shell::forget_output_given`]).
    fn given_hidden_now(&self, given: &[String], depth: usize) -> bool {
        given.iter().any(|token| {
            if let Some(clip_id) = token.strip_prefix(GIVEN_CLIP) {
                self.deps.clips.hidden(clip_id)
            } else if let Some(run_id) = token.strip_prefix(GIVEN_RUN) {
                depth > 0 && self.run_hidden_within(run_id, depth - 1)
            } else {
                false
            }
        })
    }

    fn run_hidden_within(&self, run_id: &str, depth: usize) -> bool {
        let live = lock(&self.live).get(run_id).cloned();
        if let Some(live) = live {
            return live.hidden.load(Ordering::SeqCst) || self.given_hidden_now(&live.given, depth);
        }
        match self.store_if_kept().ok().flatten().and_then(|s| s.run(run_id).ok().flatten()) {
            Some(detail) => {
                store::is_hidden_output(&detail.stdout, &detail.stderr)
                    || detail.summary.stdin_kind.is_some_and(|kind| self.given_hidden_now(&tokens(&kind), depth))
            }
            None => false,
        }
    }

    /// `commands.db` when there is one — open, or a file to open — and never made for the asking:
    /// a hide must not create the history of a user who never ran a command.
    fn store_if_kept(&self) -> Result<Option<Arc<ShellStore>>, ShellError> {
        let open = lock(&self.store).clone();
        if open.is_some() {
            return Ok(open);
        }
        if self.deps.config_dir.as_ref().is_some_and(|d| d.join(store::FILE_NAME).exists()) {
            return self.store().map(Some);
        }
        Ok(None)
    }

    /// The runs in this shell's memory alone, with what each was given by id.
    fn live_runs(&self) -> HeldRuns {
        let live: HashMap<String, Arc<LiveRun>> = lock(&self.live).iter().map(|(id, run)| (id.clone(), run.clone())).collect();
        let given = live.iter().map(|(id, run)| (id.clone(), run.given.clone())).collect();
        let hidden = live
            .iter()
            .filter(|(_, run)| run.hidden.load(Ordering::SeqCst))
            .map(|(id, _)| id.clone())
            .collect();
        HeldRuns { given, live, purged: Default::default(), hidden }
    }

    /// Every run this shell holds — live, or in `commands.db` — with what it was given by id.
    fn held_runs(&self) -> Result<HeldRuns, ShellError> {
        let live: HashMap<String, Arc<LiveRun>> = lock(&self.live).iter().map(|(id, run)| (id.clone(), run.clone())).collect();
        let recorded = match self.store_if_kept()? {
            Some(store) => store.given_runs().map_err(|e| ShellError::Store(e.to_string()))?,
            None => Vec::new(),
        };
        let purged = recorded.iter().filter(|r| r.purged && !live.contains_key(&r.id)).map(|r| r.id.clone()).collect();
        let mut hidden: std::collections::HashSet<String> = recorded
            .iter()
            .filter(|r| r.hidden && !live.contains_key(&r.id))
            .map(|r| r.id.clone())
            .collect();
        hidden.extend(
            live.iter()
                .filter(|(_, run)| run.hidden.load(Ordering::SeqCst))
                .map(|(id, _)| id.clone()),
        );
        let mut given: Vec<(String, Vec<String>)> =
            recorded.into_iter().filter(|r| !live.contains_key(&r.id)).map(|r| (r.id, tokens(&r.stdin_kind))).collect();
        given.extend(live.iter().map(|(id, run)| (id.clone(), run.given.clone())));
        Ok(HeldRuns { given, live, purged, hidden })
    }

    /// Every hide's half here ([`forget_output_given`]): each run given `clip_id` — on stdin, in
    /// `{clipboard}` (through `filled_from`), or piped from such a run, live or recorded — keeps
    /// [`store::HIDDEN_OUTPUT`] in place of what it printed: in memory (what [`Shell::detail`] and the
    /// panel are given), in `commands.db`, and, still running, in what it records and sends on. Under
    /// [`Shell::hiding`], so no run's record step can be between its question and its write. Returns
    /// how many runs it found.
    pub fn forget_output_given(&self, clip_id: &str) -> Result<usize, ShellError> {
        self.forget_output_given_many(&[clip_id.to_owned()])
    }

    /// [`Self::forget_output_given`] for the clips one explicit erase removed, in one read and graph
    /// walk. The same hiding hold covers the whole set, so a run cannot record between clips.
    pub fn forget_output_given_many(&self, clip_ids: &[String]) -> Result<usize, ShellError> {
        let _hold = lock(&self.hiding);
        // A `commands.db` that cannot be read (a newer build's schema, damage) still leaves the runs
        // in memory to mark, by what they were given; its error is returned once they are. Returning
        // it first left a finished run in memory that ↵ and ⌘C still pasted (review M2).
        let (held, unread) = match self.held_runs() {
            Ok(held) => (held, None),
            Err(e) => (self.live_runs(), Some(e)),
        };
        let reached = given_clips(clip_ids, &held.given);
        for id in &reached {
            if let Some(run) = held.live.get(*id) {
                run.hidden.store(true, Ordering::SeqCst);
                if let Some(done) = lock(&run.finished).as_mut() {
                    hide_held(&mut done.result);
                }
            }
        }
        if let Some(e) = unread {
            return Err(e);
        }
        if let Some(store) = self.store_if_kept()? {
            store.hide_output(&reached).map_err(|e| ShellError::Store(e.to_string()))?;
        }
        Ok(reached.len())
    }

    /// The runs attributable to `clip_id`, live or recorded: all unpurged ids for clearing stale
    /// cards, plus how many still have output for the hide toast. A previous hide remains in the id
    /// list because showing a clip does not restore its output, but is not counted as a new removal.
    /// Asked with the shell off too, since `commands.db` outlives the switch; never makes the file.
    pub fn runs_given_clip(&self, clip_id: &str) -> Result<RunsGivenClip, ShellError> {
        let _hold = lock(&self.hiding);
        let held = self.held_runs()?;
        let run_ids: Vec<String> = given_clip(clip_id, &held.given)
            .into_iter()
            .filter(|id| !held.purged.contains(*id))
            .map(str::to_owned)
            .collect();
        let newly_masked = run_ids.iter().filter(|id| !held.hidden.contains(*id)).count();
        Ok(RunsGivenClip { run_ids, newly_masked })
    }

    fn stdin_for(&self, stdin: &ShellStdin) -> Result<run::Stdin, ShellError> {
        match stdin {
            ShellStdin::None => Ok(run::Stdin::Null),
            ShellStdin::Clip { clip_id } => {
                let text = self.deps.clips.text(clip_id).map_err(ShellError::Stdin)?;
                if text.len() > MAX_STDIN {
                    return Err(ShellError::Stdin(format!(
                        "That clip is {} — more than the {} a command is handed.",
                        output::human_bytes(text.len() as u64),
                        output::human_bytes(MAX_STDIN as u64)
                    )));
                }
                Ok(run::Stdin::Bytes(text.into_bytes()))
            }
            ShellStdin::Run { run_id } => {
                if let Some(live) = lock(&self.live).get(run_id).cloned() {
                    if live.hidden.load(Ordering::SeqCst) {
                        return Err(ShellError::OutputHidden);
                    }
                    if let Some(done) = lock(&live.finished).as_ref() {
                        if !done.result.stdout.is_whole() {
                            return Err(ShellError::Stdin(
                                "That output was too long to keep whole, so it cannot be piped on — run it again with the next command after a |.".into(),
                            ));
                        }
                        return Ok(run::Stdin::Bytes(done.result.stdout_bytes()));
                    }
                    return Err(ShellError::Stdin("That command is still running.".into()));
                }
                let detail = self
                    .store()?
                    .run(run_id)
                    .map_err(|e| ShellError::Store(e.to_string()))?
                    .ok_or(ShellError::NoSuchRun)?;
                if store::is_hidden_output(&detail.stdout, &detail.stderr) {
                    return Err(ShellError::OutputHidden);
                }
                if detail.summary.output_cut || detail.summary.output_purged {
                    return Err(ShellError::Stdin(
                        "Only part of that output was kept, so it cannot be piped on — run it again first.".into(),
                    ));
                }
                if detail.stdout.contains(secrets::MARK) {
                    return Err(ShellError::Stdin(
                        "A secret was taken out of that output when it was saved, so it cannot be piped on — run it again first.".into(),
                    ));
                }
                Ok(run::Stdin::Bytes(detail.stdout.into_bytes()))
            }
        }
    }

    /// ⌃C.
    pub fn kill(&self, run_id: &str) -> bool {
        match lock(&self.live).get(run_id) {
            Some(live) if lock(&live.finished).is_none() => {
                live.control.kill();
                true
            }
            _ => false,
        }
    }

    /// "Keep running": one more timeout from now.
    pub fn keep_running(&self, run_id: &str) -> bool {
        match lock(&self.live).get(run_id) {
            Some(live) if lock(&live.finished).is_none() => {
                live.control.keep_running();
                true
            }
            _ => false,
        }
    }

    /// Stop every running command — the shell was switched off, or everything erased. ⌃C's
    /// escalation, for each. Returns how many were running.
    pub fn stop_all(&self) -> usize {
        let live = lock(&self.live);
        let mut stopped = 0;
        for run in live.values() {
            if lock(&run.finished).is_none() {
                run.control.kill();
                stopped += 1;
            }
        }
        stopped
    }

    /// `shell.enabled` went off: what runs is stopped and no second ↵ is pending.
    pub fn disabled(&self) {
        lock(&self.armed).clear();
        lock(&self.expansions).clear();
        let stopped = self.stop_all();
        if stopped > 0 {
            tracing::info!("shell commands switched off: stopped {stopped} running command(s)");
        }
    }

    /// Turn shell commands on — after the system's own dialog, never the webview's word. `false`
    /// when the user said no.
    pub fn enable(&self) -> Result<bool, ShellError> {
        if self.enabled() {
            return Ok(true);
        }
        if !self.deps.confirmer.confirm(ENABLE_TITLE, ENABLE_MESSAGE, ENABLE_OK) {
            return Ok(false);
        }
        match self.deps.settings.set(KEY_ENABLED, serde_json::json!(true)) {
            // Not saved, but in effect for the session: on, as the user chose.
            Ok(_) | Err(crate::settings::store::SettingsError::NotSaved(_)) => Ok(true),
            Err(e) => Err(ShellError::Store(e.to_string())),
        }
    }

    /// Stop every running command, now — Dibs is quitting, and a task about to be dropped
    /// without its destructors would leave the groups behind. SIGTERM, a moment, then SIGKILL.
    pub fn kill_all_now(&self) {
        self.quitting.store(true, Ordering::SeqCst);
        let running: Vec<u32> = lock(&self.live)
            .values()
            .filter(|live| lock(&live.finished).is_none())
            .map(|live| live.pid.load(Ordering::SeqCst))
            .filter(|pid| *pid > 0)
            .collect();
        if running.is_empty() {
            return;
        }
        for pid in &running {
            // SAFETY: plain integers; a group already gone answers ESRCH.
            unsafe {
                libc::killpg(*pid as i32, libc::SIGTERM);
            }
        }
        std::thread::sleep(Duration::from_millis(150));
        for pid in &running {
            // SAFETY: as above.
            unsafe {
                libc::killpg(*pid as i32, libc::SIGKILL);
            }
        }
    }

    /// Clip ids whose text fed this run, directly or through a pipe. A run whose old record says
    /// only "clip" or "run" has unknown origin and returns `UnknownInput`; pasteboard callers then
    /// declare an empty source set, because amendment 1'' forbids guessing ancestry from bytes.
    pub fn clips_given_to(&self, run_id: &str) -> Result<Vec<String>, ShellError> {
        self.require_enabled()?;
        if !self.run_known(run_id) {
            return Err(ShellError::NoSuchRun);
        }
        if self.run_is_private(run_id)? == InputPrivacy::Unknown {
            return Err(ShellError::UnknownInput);
        }
        let mut clips = Vec::new();
        self.clips_given(run_id, GIVEN_DEPTH, &mut clips);
        Ok(clips)
    }

    /// The text of a run's part — from memory while the run is recent, else from `commands.db`.
    /// Carriage-return redraws collapsed, the way it was stored.
    pub fn text_of(&self, run_id: &str, part: ShellPart) -> Result<String, ShellError> {
        // Not with the shell off: a stale panel asking must not create `commands.db` for a user
        // who turned the shell off (or never on).
        self.require_enabled()?;
        if let Some(live) = lock(&self.live).get(run_id).cloned() {
            if part == ShellPart::Command {
                return Ok(live.command.clone());
            }
            // ↵ and ⌘C on a run a hide took the output of: refused, in the hide's words, rather than
            // pasting the sentence into the app in front.
            if live.hidden.load(Ordering::SeqCst) {
                return Err(ShellError::OutputHidden);
            }
            if let Some(done) = lock(&live.finished).as_ref() {
                let stdout = output::collapse_carriage_returns(&done.result.stdout.text());
                return Ok(match part {
                    ShellPart::Stdout => stdout,
                    _ => join_output(&stdout, &output::collapse_carriage_returns(&done.result.stderr.text())),
                });
            }
            return Err(ShellError::Stdin("That command is still running.".into()));
        }
        let detail = self
            .store()?
            .run(run_id)
            .map_err(|e| ShellError::Store(e.to_string()))?
            .ok_or(ShellError::NoSuchRun)?;
        if part != ShellPart::Command && store::is_hidden_output(&detail.stdout, &detail.stderr) {
            return Err(ShellError::OutputHidden);
        }
        Ok(match part {
            ShellPart::Command => detail.summary.command,
            ShellPart::Stdout => detail.stdout,
            ShellPart::Output => join_output(&detail.stdout, &detail.stderr),
        })
    }

    /// What ⌘↵ on a finished run sends Ask with its question: the command, the folder, how it
    /// ended, and the last [`ASK_OUTPUT_BYTES`] of its output — secrets taken out of all of it.
    /// Built here rather than in the panel so the filter that keeps secrets out of
    /// `commands.db` keeps them out of a provider's request too.
    pub fn ask_context(&self, run_id: &str) -> Result<String, ShellError> {
        self.require_enabled()?;
        // Given a clip Ask never reads, or what such a run printed: `cat` would hand it over whole.
        // A record that cannot be read refuses too, saying that it could not check (fix round 4).
        match self.run_is_private(run_id) {
            Ok(InputPrivacy::Allowed) => {}
            Ok(InputPrivacy::KeptFromAi) => return Err(ShellError::KeptFromAi),
            Ok(InputPrivacy::Unknown) => return Err(ShellError::UnknownInput),
            Err(_) => return Err(ShellError::Unchecked),
        }
        let mut output = self.text_of(run_id, ShellPart::Output)?;
        let (command, cwd, exit) = match lock(&self.live).get(run_id).cloned() {
            Some(live) => {
                let exit = lock(&live.finished).as_ref().map(|d| d.result.exit);
                (live.command.clone(), live.cwd.to_string_lossy().into_owned(), exit)
            }
            None => {
                let detail = self
                    .store()?
                    .run(run_id)
                    .map_err(|e| ShellError::Store(e.to_string()))?
                    .ok_or(ShellError::NoSuchRun)?;
                (detail.summary.command, detail.summary.cwd, Some(detail.summary.exit))
            }
        };
        // A command whose job is to print a secret sends none of what it printed.
        if secrets::prints_secret(&command) {
            output = secrets::MARK_OUTPUT.to_owned();
        }
        let status = match exit {
            Some(e) if e.timed_out => "stopped by the timeout".to_owned(),
            Some(e) if e.killed => "stopped by the user".to_owned(),
            Some(e) => match (e.code, e.signal) {
                (Some(code), _) => format!("exit status {code}"),
                (None, Some(sig)) => format!("killed by signal {sig}"),
                _ => "unknown".to_owned(),
            },
            None => "still running".to_owned(),
        };
        let tail = last_bytes(&output, ASK_OUTPUT_BYTES);
        let cut = if tail.len() < output.len() {
            format!(" (the last {} of {})", output::human_bytes(tail.len() as u64), output::human_bytes(output.len() as u64))
        } else {
            String::new()
        };
        // The clips it was given, by their links: what Ask reads to take this context out of a kept
        // conversation, and out of what a follow-up sends, once one of them is hidden — the output
        // may be the clip's own text (the bug hunt's review I1). Not secrets: ids.
        let mut given = Vec::new();
        self.clips_given(run_id, GIVEN_DEPTH, &mut given);
        let given = if given.is_empty() {
            String::new()
        } else {
            format!("Given: {}\n", given.iter().map(|id| crate::links::clip(id)).collect::<Vec<_>>().join(", "))
        };
        let text = format!("Command: {command}\nFolder: {cwd}\n{given}Result: {status}\nOutput{cut}:\n{tail}");
        Ok(secrets::redact(&text).text)
    }

    /// A run with its output: the held output while it is recent (up to 1 MB — "Show all"),
    /// else what `commands.db` kept.
    pub fn detail(&self, run_id: &str) -> Result<Option<ShellRunDetail>, ShellError> {
        self.require_enabled()?;
        let stored = self.store()?.run(run_id).map_err(|e| ShellError::Store(e.to_string()))?;
        let live = lock(&self.live).get(run_id).cloned();
        let Some(live) = live else {
            return Ok(stored);
        };
        let finished = lock(&live.finished);
        let Some(done) = finished.as_ref() else {
            return Ok(stored);
        };
        let held_stdout = done.result.stdout.text();
        let held_stderr = done.result.stderr.text();
        Ok(Some(match stored {
            Some(mut detail) => {
                detail.stdout = held_stdout;
                detail.stderr = held_stderr;
                detail.summary.output_cut = !done.result.stdout.is_whole() || !done.result.stderr.is_whole();
                detail
            }
            // ⌥S: nothing stored, but the panel may still show what it printed this session.
            None => ShellRunDetail {
                summary: store::ShellRunSummary {
                    id: run_id.to_owned(),
                    command: live.command.clone(),
                    cwd: live.cwd.to_string_lossy().into_owned(),
                    started_at: live.started_at,
                    exit: done.result.exit,
                    first_line: output::first_line(&held_stdout, 200),
                    redacted: false,
                    output_cut: !done.result.stdout.is_whole() || !done.result.stderr.is_whole(),
                    output_purged: false,
                    provenance: ShellProvenance::Typed,
                    stdin_kind: None,
                    parent_run_id: None,
                    thread_id: run_id.to_owned(),
                },
                output_bytes: done.result.stdout.total() + done.result.stderr.total(),
                stdout: held_stdout,
                stderr: held_stderr,
                thread: Vec::new(),
            },
        }))
    }

    pub fn history(&self, query: &str, limit: usize) -> Result<Vec<ShellHistoryEntry>, ShellError> {
        self.require_enabled()?;
        self.store()?.history(query, limit).map_err(|e| ShellError::Store(e.to_string()))
    }

    pub fn last_command(&self) -> Result<Option<String>, ShellError> {
        self.require_enabled()?;
        Ok(self
            .store()?
            .last_command()
            .map_err(|e| ShellError::Store(e.to_string()))?
            .map(|s| s.command))
    }

    /// Pin a command with where it came from — a pasted one saved stays pasted, and still asks
    /// for its second ↵ when it is run from the pin.
    pub fn pin(&self, command: &str, pinned: bool, provenance: ShellProvenance) -> Result<(), ShellError> {
        self.require_enabled()?;
        self.store()?.set_pinned(command, pinned, provenance).map_err(|e| ShellError::Store(e.to_string()))
    }

    pub fn alias(&self, command: &str, alias: Option<&str>, provenance: ShellProvenance) -> Result<(), ShellError> {
        self.require_enabled()?;
        self.store()?.set_alias(command, alias, provenance).map_err(|e| ShellError::Store(e.to_string()))
    }

    pub fn delete(&self, command: &str) -> Result<u32, ShellError> {
        self.require_enabled()?;
        self.store()?.delete_command(command).map_err(|e| ShellError::Store(e.to_string()))
    }

    /// The user's terminal history, when they asked for it (`shell.importHistory`).
    pub async fn suggestions(&self, query: &str, limit: usize) -> Result<Vec<history::ShellSuggestion>, ShellError> {
        self.require_enabled()?;
        if self.deps.settings.get_bool(KEY_IMPORT_HISTORY) != Some(true) || query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let login = self.login_env().await;
        let home = self.deps.identity.home.clone();
        let atuin = history::atuin_path(login.get("ATUIN_DATA_DIR").map(Path::new), &home);
        let histfile = history::histfile_path(login.get("HISTFILE").map(Path::new), &home);
        let query = query.trim().to_owned();
        tokio::task::spawn_blocking(move || history::suggestions(atuin.as_deref(), histfile.as_deref(), &query, limit))
            .await
            .map_err(|e| ShellError::Store(e.to_string()))
    }

    /// ⌘T: open the command in a terminal, in its folder. Classified and armed like a run — a
    /// pasted command needs its second ↵ here too — and only ever one line. Returns the terminal's
    /// name.
    pub fn open_terminal(&self, request: &ShellTerminalRequest) -> Result<String, ShellError> {
        self.require_enabled()?;
        let command = normalize(&request.command)?;
        let assessed = self.assess(&command, request.cwd.as_deref(), &ShellStdin::None, request.provenance, &[], true)?;
        if assessed.verdict.multiline {
            return Err(ShellError::MultiLine);
        }
        if assessed.verdict.needs_confirmation {
            self.redeem(request.token.as_deref(), &assessed.bound)?;
        }
        let front = self.deps.probe.frontmost_bundle();
        let installed = &self.deps.installed;
        let chosen = terminal::choose(front.as_deref(), |t| installed(t.bundle()));
        let handoff =
            terminal::handoff(chosen, &command, &assessed.cwd, &self.deps.identity.shell).map_err(|_| ShellError::MultiLine)?;
        self.deps.launcher.launch(&handoff).map_err(ShellError::Folder)?;
        Ok(chosen.name().to_owned())
    }

    /// "Erase everything", and quitting with `clipboard.clearHistoryOnQuit`: the whole history, the
    /// file opened only to be emptied if it exists and has not been opened yet.
    ///
    /// Everything includes this session: what is running is stopped (and, started before the
    /// erase, keeps nothing when it ends), every finished run's output held in memory goes, and no
    /// second ↵ is left pending.
    pub fn erase(&self) -> Result<(), ShellError> {
        self.session.fetch_add(1, Ordering::SeqCst);
        lock(&self.armed).clear();
        lock(&self.expansions).clear();
        self.stop_all();
        lock(&self.finished_order).clear();
        // The running stay listed until they end, so quitting can still reach their groups.
        lock(&self.live).retain(|_, live| lock(&live.finished).is_none());
        self.erase_store_with(erase_history_files)
    }

    /// Empty the open history or remove an unopened one while excluding the lazy opener.
    ///
    /// `erase_unopened` is a seam for the race test, not a second policy: production always passes
    /// [`erase_history_files`]. Holding the slot across the callback makes the `None` observation
    /// and file removal atomic relative to [`Self::store`].
    fn erase_store_with(
        &self,
        erase_unopened: impl FnOnce(&Path) -> Result<(), ShellError>,
    ) -> Result<(), ShellError> {
        let slot = lock(&self.store);
        // A copy `open` moved aside is the same plain text: it goes too. A reset that could not
        // remove one must fail visibly rather than claim every saved command is gone.
        if let Some(dir) = &self.deps.config_dir {
            erase_damaged_history_files(dir)?;
        }
        match (slot.as_ref(), &self.deps.config_dir) {
            (Some(store), _) => store.erase().map_err(|e| ShellError::Store(e.to_string())),
            (None, Some(dir)) => erase_unopened(dir),
            (None, None) => Ok(()),
        }
    }

    /// The 30-day purge, when there is a file to purge — `record` purges too, but only when
    /// something runs, and a history left alone must still lose its old output on time.
    pub fn maintain_once(&self) {
        if let Some(dir) = &self.deps.config_dir {
            store::remove_damaged(dir, Some(store::now_ms() - store::OUTPUT_DAYS * 24 * 60 * 60 * 1000));
        }
        let open = lock(&self.store).clone();
        let store = match open {
            Some(store) => Some(store),
            None if self.deps.config_dir.as_ref().is_some_and(|d| d.join(store::FILE_NAME).exists()) => self.store().ok(),
            None => None,
        };
        if let Some(store) = store {
            if let Err(e) = store.purge(store::now_ms()) {
                tracing::warn!("shell: commands.db could not be purged: {e}");
            }
        }
    }

    /// [`Self::maintain_once`] on a timer, for as long as Dibs runs.
    pub async fn maintain(self: Arc<Self>) {
        tokio::time::sleep(MAINTAIN_FIRST).await;
        loop {
            let this = self.clone();
            let _ = tokio::task::spawn_blocking(move || this.maintain_once()).await;
            tokio::time::sleep(MAINTAIN_EVERY).await;
        }
    }

    /// Quitting: stop what runs, and erase when the user asked quitting to forget.
    pub fn on_quit(&self) {
        self.kill_all_now();
        self.forget_if_asked();
    }

    /// `clipboard.clearHistoryOnQuit`: the shell's history goes with the clips'. Called by
    /// `lib.rs::on_exit` after its handover guard, so an update's restart keeps it, as it keeps
    /// the clips.
    pub fn forget_if_asked(&self) {
        if self.deps.settings.get_bool(KEY_CLEAR_ON_QUIT) == Some(true) {
            match self.erase() {
                Ok(()) => tracing::info!("clearHistoryOnQuit: the shell history was erased"),
                Err(e) => tracing::error!("clearHistoryOnQuit: the shell history was not erased: {e}"),
            }
        }
    }
}

/// How much of a run's output ⌘↵ sends Ask.
pub const ASK_OUTPUT_BYTES: usize = 4 * 1024;

/// The last `n` bytes of `text`, cut at a character boundary.
fn last_bytes(text: &str, n: usize) -> &str {
    if text.len() <= n {
        return text;
    }
    let mut at = text.len() - n;
    while !text.is_char_boundary(at) {
        at += 1;
    }
    &text[at..]
}

fn join_output(stdout: &str, stderr: &str) -> String {
    match (stdout.is_empty(), stderr.is_empty()) {
        (_, true) => stdout.to_owned(),
        (true, false) => stderr.to_owned(),
        (false, false) => {
            let sep = if stdout.ends_with('\n') { "" } else { "\n" };
            format!("{stdout}{sep}{stderr}")
        }
    }
}

pub fn env_info(env: &LoginEnv) -> ShellEnvInfo {
    ShellEnvInfo {
        source: env.source.clone(),
        shell: env.shell.to_string_lossy().into_owned(),
        captured_at: env.captured_at_ms,
        path_folders: env
            .get("PATH")
            .map(|p| p.to_string_lossy().split(':').filter(|s| !s.is_empty()).count() as u32)
            .unwrap_or(0),
    }
}

/// The notification for a long run that finished out of sight. Never the command's text: a
/// notification is drawn outside the panel, on the lock screen and in Notification Center, where
/// the panel's screen-capture exclusion does not reach — and a command can hold a secret.
pub fn notification(exit: &ShellExit) -> (String, String) {
    let secs = exit.ms / 1000;
    let took = if secs >= 60 { format!("{}m {}s", secs / 60, secs % 60) } else { format!("{secs}s") };
    let title = if exit.success() {
        "Command finished".to_owned()
    } else if exit.timed_out {
        "Command timed out".to_owned()
    } else if exit.killed {
        "Command stopped".to_owned()
    } else {
        "Command failed".to_owned()
    };
    let status = match (exit.code, exit.signal) {
        (Some(0), _) => String::new(),
        (Some(code), _) => format!(" · exit {code}"),
        (None, Some(sig)) => format!(" · signal {sig}"),
        _ => String::new(),
    };
    (title, format!("A command from Dibs ran for {took}{status}."))
}


/// A command as it is run: no trailing newline or blank, no leading blank.
fn normalize(command: &str) -> Result<String, ShellError> {
    let command = store::normalize_command(command).to_owned();
    if command.is_empty() {
        return Err(ShellError::Empty);
    }
    Ok(command)
}

/// Text for the "not in the field" panel, or the refusal when it is too long to show in full.
fn unseen_text(source: ShellUnseenSource, label: impl Into<String>, bytes: &[u8]) -> Result<ShellUnseen, ShellError> {
    let label = label.into();
    if bytes.len() > MAX_UNSEEN {
        return Err(ShellError::Unseen(format!(
            "This command would run {} of text from {label} that is not in the field — too much to show in full, so it does not run.",
            output::human_bytes(bytes.len() as u64)
        )));
    }
    let text = String::from_utf8_lossy(bytes).into_owned();
    Ok(ShellUnseen {
        source,
        lines: text.lines().count().max(1) as u32,
        bytes: bytes.len() as u64,
        label,
        text,
    })
}

/// `command` with each `{name}` in `names` replaced by a reference to a positional argument, in
/// one left-to-right pass, and the names in argument order (`$1` first; a name used twice is one
/// argument). The reference fits the quoting it lands in — `"${1}"` bare, `${1}` inside double
/// quotes, `'"${1}"'` inside single — so the argument expands as one word. Wherever it lands, the
/// text itself is never in the script: a misjudged quote makes it print `${1}`, never run it.
pub fn positional(command: &str, names: &[&str]) -> (String, Vec<String>) {
    #[derive(Clone, Copy, PartialEq)]
    enum Q {
        Bare,
        Single,
        AnsiC,
        Double,
    }
    let mut out = String::with_capacity(command.len());
    let mut order: Vec<String> = Vec::new();
    let mut q = Q::Bare;
    let mut i = 0;
    let bytes = command.as_bytes();
    while i < command.len() {
        let rest = &command[i..];
        if rest.starts_with('{') {
            if let Some(name) = names.iter().find(|n| rest[1..].starts_with(**n) && rest[1 + n.len()..].starts_with('}')) {
                let n = match order.iter().position(|o| o == name) {
                    Some(at) => at + 1,
                    None => {
                        order.push((*name).to_owned());
                        order.len()
                    }
                };
                out.push_str(&match q {
                    Q::Bare => format!("\"${{{n}}}\""),
                    Q::Double => format!("${{{n}}}"),
                    Q::Single => format!("'\"${{{n}}}\"'"),
                    Q::AnsiC => format!("'\"${{{n}}}\"$'"),
                });
                i += name.len() + 2;
                continue;
            }
        }
        let c = rest.chars().next().expect("not at the end");
        let len = c.len_utf8();
        match (q, c) {
            (Q::Bare | Q::Double | Q::AnsiC, '\\') => {
                // The escaped character goes with it, whatever it is.
                let next = rest[1..].chars().next().map_or(0, char::len_utf8);
                out.push_str(&rest[..1 + next]);
                i += 1 + next;
                continue;
            }
            (Q::Bare, '$') if bytes.get(i + 1) == Some(&b'\'') => {
                out.push_str("$'");
                q = Q::AnsiC;
                i += 2;
                continue;
            }
            (Q::Bare, '\'') => q = Q::Single,
            (Q::Bare, '"') => q = Q::Double,
            (Q::Single | Q::AnsiC, '\'') | (Q::Double, '"') => q = Q::Bare,
            _ => {}
        }
        out.push_str(&rest[..len]);
        i += len;
    }
    (out, order)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    struct Clips;
    impl ClipText for Clips {
        fn text(&self, clip_id: &str) -> Result<String, String> {
            match clip_id {
                "hidden" => Err("That clip is hidden, so it is never handed to a command.".into()),
                id => Ok(format!("text of {id}\nsecond line\n")),
            }
        }
        fn newest(&self) -> Result<NewestClip, String> {
            Ok(NewestClip { id: "newest".into(), text: "it's $(rm -rf ~)".into(), kept_from_ai: false })
        }
        fn pasteboard(&self) -> Result<String, String> {
            Ok("echo from-the-clipboard".into())
        }
        fn kept_from_ai(&self, clip_id: &str) -> bool {
            clip_id == "private"
        }
        fn known(&self, clip_id: &str) -> bool {
            clip_id != "gone"
        }
        fn hidden(&self, clip_id: &str) -> bool {
            clip_id == "hidden"
        }
    }

    struct Answer(AtomicBool);
    impl Confirmer for Answer {
        fn confirm(&self, title: &str, message: &str, _ok: &str) -> bool {
            assert!(title.contains("shell commands"));
            assert!(message.contains("privacy permissions"), "the dialog must say commands run with Dibs's grants");
            self.0.load(Ordering::SeqCst)
        }
    }

    #[derive(Default)]
    struct Notes(Mutex<Vec<(String, String)>>);
    impl Notifier for Notes {
        fn notify(&self, title: &str, body: &str) {
            lock(&self.0).push((title.into(), body.into()));
        }
    }

    #[derive(Default)]
    struct Launches(Mutex<Vec<terminal::Handoff>>);
    impl terminal::Launcher for Launches {
        fn launch(&self, handoff: &terminal::Handoff) -> Result<(), String> {
            lock(&self.0).push(handoff.clone());
            Ok(())
        }
    }

    fn shell(enabled: bool) -> (Arc<Shell>, tempfile::TempDir, Arc<Launches>, Arc<AtomicBool>) {
        shell_with(enabled, false)
    }

    fn shell_with(enabled: bool, says_yes: bool) -> (Arc<Shell>, tempfile::TempDir, Arc<Launches>, Arc<AtomicBool>) {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(dir.path()));
        if enabled {
            settings.set(KEY_ENABLED, serde_json::json!(true)).unwrap();
        }
        let launches = Arc::new(Launches::default());
        let visible = Arc::new(AtomicBool::new(true));
        let seen = visible.clone();
        let shell = Shell::new(Deps {
            settings,
            identity: Identity {
                home: dir.path().to_path_buf(),
                user: "tester".into(),
                shell: PathBuf::from("/bin/sh"),
                tmpdir: None,
                lang: None,
                ssh_auth_sock: None,
            },
            config_dir: Some(dir.path().to_path_buf()),
            probe: Arc::new(cwd::NoProbe),
            launcher: launches.clone(),
            notifier: Arc::new(Notes::default()),
            clips: Arc::new(Clips),
            panel_visible: Arc::new(move || seen.load(Ordering::SeqCst)),
            installed: Arc::new(|bundle: &str| bundle == "com.mitchellh.ghostty"),
            confirmer: Arc::new(Answer(AtomicBool::new(says_yes))),
        });
        (Arc::new(shell), dir, launches, visible)
    }

    fn request(command: &str) -> ShellRunRequest {
        ShellRunRequest {
            command: command.into(),
            cwd: None,
            stdin: ShellStdin::None,
            provenance: ShellProvenance::Typed,
            token: None,
            args: Vec::new(),
            expansion_token: None,
            record: true,
            parent_run_id: None,
        }
    }

    fn arming(req: &ShellRunRequest) -> ShellArmRequest {
        ShellArmRequest {
            command: req.command.clone(),
            cwd: req.cwd.clone(),
            stdin: req.stdin.clone(),
            provenance: req.provenance,
            args: req.args.clone(),
            expansion_token: req.expansion_token.clone(),
            terminal: false,
        }
    }

    /// The two ↵s: arm, wait as a person would, and carry the token.
    async fn confirmed(shell: &Shell, mut req: ShellRunRequest) -> ShellRunRequest {
        let armed = shell.arm(&arming(&req)).unwrap();
        tokio::time::sleep(ARM_MIN_AGE + Duration::from_millis(50)).await;
        req.token = armed.token;
        req
    }

    /// Start a run and wait for its last event.
    async fn run_to_end(shell: &Arc<Shell>, req: ShellRunRequest) -> Result<(ShellStarted, Vec<ShellEvent>), ShellError> {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink: Arc<dyn Fn(ShellEvent) + Send + Sync> = Arc::new(move |e| {
            let _ = tx.send(e);
        });
        let started = shell.start(req, sink).await?;
        let mut events = Vec::new();
        while let Some(e) = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.expect("the run ended") {
            let last = matches!(e, ShellEvent::Exit(_) | ShellEvent::Failed(_));
            events.push(e);
            if last {
                break;
            }
        }
        Ok((started, events))
    }

    fn stdout(events: &[ShellEvent]) -> String {
        events
            .iter()
            .filter_map(|e| match e {
                ShellEvent::Output(o) if o.stream == ShellStream::Stdout => Some(o.text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn nothing_runs_while_the_shell_is_off() {
        let (shell, _dir, _, _) = shell(false);
        let sink: Arc<dyn Fn(ShellEvent) + Send + Sync> = Arc::new(|_| {});
        assert_eq!(shell.start(request("echo hi"), sink).await.unwrap_err(), ShellError::Disabled);
        assert!(shell.history("", 10).is_err());
        assert!(!_dir.path().join(store::FILE_NAME).exists(), "commands.db was created for a user who never turned the shell on");
    }

    #[tokio::test]
    async fn a_run_streams_records_and_can_be_pasted_from_memory() {
        let (shell, dir, _, _) = shell(true);
        let (started, events) = run_to_end(&shell, request("echo hello; echo oops >&2; exit 2")).await.unwrap();
        assert!(matches!(events.first(), Some(ShellEvent::Started(_))));
        assert_eq!(stdout(&events), "hello\n");
        let Some(ShellEvent::Exit(exit)) = events.last() else { panic!("{events:?}") };
        assert_eq!(exit.exit.code, Some(2));
        assert!(exit.recorded);
        assert_eq!(shell.text_of(&started.run_id, ShellPart::Stdout).unwrap(), "hello\n");
        assert_eq!(shell.text_of(&started.run_id, ShellPart::Output).unwrap(), "hello\noops\n");
        assert_eq!(shell.text_of(&started.run_id, ShellPart::Command).unwrap(), "echo hello; echo oops >&2; exit 2");
        let history = shell.history("hello", 10).unwrap();
        assert_eq!(history[0].last_run.as_ref().unwrap().exit.code, Some(2));
        assert_eq!(PathBuf::from(&started.cwd.path), dir.path());
    }

    #[tokio::test]
    async fn the_second_enter_rule_is_enforced_here_and_not_only_in_the_panel() {
        let (shell, _dir, _, _) = shell(true);
        let sink: Arc<dyn Fn(ShellEvent) + Send + Sync> = Arc::new(|_| {});
        let mut pasted = request("echo pasted");
        pasted.provenance = ShellProvenance::Paste;
        assert_eq!(shell.start(pasted.clone(), sink.clone()).await.unwrap_err(), ShellError::NeedsConfirmation);
        let mut ai = request("ls");
        ai.provenance = ShellProvenance::Ai;
        assert_eq!(shell.start(ai, sink.clone()).await.unwrap_err(), ShellError::NeedsConfirmation);
        assert_eq!(shell.start(request("echo a\necho b"), sink.clone()).await.unwrap_err(), ShellError::NeedsConfirmation);
        assert_eq!(shell.start(request("rm -rf ./nothing-here"), sink.clone()).await.unwrap_err(), ShellError::NeedsConfirmation);
        let pasted = confirmed(&shell, pasted).await;
        let (_, events) = run_to_end(&shell, pasted).await.unwrap();
        assert_eq!(stdout(&events), "pasted\n");
    }

    #[tokio::test]
    async fn the_second_enter_is_a_token_for_exactly_what_was_read_and_good_once() {
        let (shell, dir, _, _) = shell(true);
        let sink: Arc<dyn Fn(ShellEvent) + Send + Sync> = Arc::new(|_| {});
        let mut pasted = request("echo pasted");
        pasted.provenance = ShellProvenance::Paste;
        // A flag the page sets is not a second ↵.
        assert_eq!(shell.start(pasted.clone(), sink.clone()).await.unwrap_err(), ShellError::NeedsConfirmation);
        let armed = shell.arm(&arming(&pasted)).unwrap();
        assert!(armed.token.is_some());
        let mut with_token = pasted.clone();
        with_token.token = armed.token.clone();
        // One held ↵ is not two.
        assert_eq!(shell.start(with_token.clone(), sink.clone()).await.unwrap_err(), ShellError::TooSoon);
        tokio::time::sleep(ARM_MIN_AGE + Duration::from_millis(50)).await;
        // The token is for that command in that folder, not another.
        let mut swapped = with_token.clone();
        swapped.command = "echo swapped".into();
        assert_eq!(shell.start(swapped, sink.clone()).await.unwrap_err(), ShellError::Changed);
        let again = confirmed(&shell, pasted.clone()).await;
        let mut moved = again.clone();
        std::fs::create_dir(dir.path().join("elsewhere")).unwrap();
        moved.cwd = Some(dir.path().join("elsewhere").to_string_lossy().into_owned());
        assert_eq!(shell.start(moved, sink.clone()).await.unwrap_err(), ShellError::Changed);
        // And once.
        let once = confirmed(&shell, pasted.clone()).await;
        run_to_end(&shell, once.clone()).await.unwrap();
        assert_eq!(shell.start(once, sink.clone()).await.unwrap_err(), ShellError::NeedsConfirmation);
        // A typed, plain command needs no token at all.
        assert_eq!(shell.arm(&arming(&request("echo hi"))).unwrap().token, None);
    }

    #[tokio::test]
    async fn text_piped_into_a_shell_is_code_the_field_does_not_show_so_it_is_shown_and_armed() {
        let (shell, _dir, _, _) = shell(true);
        let sink: Arc<dyn Fn(ShellEvent) + Send + Sync> = Arc::new(|_| {});
        let mut piped = request("sh");
        piped.stdin = ShellStdin::Clip { clip_id: "c1".into() };
        assert_eq!(shell.start(piped.clone(), sink.clone()).await.unwrap_err(), ShellError::NeedsConfirmation);
        let armed = shell.arm(&arming(&piped)).unwrap();
        assert!(armed.token.is_some());
        assert_eq!(armed.unseen.len(), 1);
        assert_eq!(armed.unseen[0].source, ShellUnseenSource::Clip);
        assert_eq!(armed.unseen[0].text, "text of c1\nsecond line\n", "shown in full, not a preview");
        assert!(armed.verdict.risk >= classify::ShellRisk::Opaque);
        // Read through a substitution that becomes the program: shown too.
        let mut computed = request("sh -c \"$(cat)\"");
        computed.stdin = ShellStdin::Clip { clip_id: "c1".into() };
        let armed = shell.arm(&arming(&computed)).unwrap();
        assert_eq!(armed.unseen.first().map(|u| u.text.as_str()), Some("text of c1\nsecond line\n"));
        // `| jq .` reads its stdin as data: one ↵, nothing to show.
        let mut data = request("wc -l");
        data.stdin = ShellStdin::Clip { clip_id: "c1".into() };
        let plain = shell.arm(&arming(&data)).unwrap();
        assert!(plain.token.is_none() && plain.unseen.is_empty());
        // An earlier run's output fed to an interpreter, the same.
        let (first, _) = run_to_end(&shell, request("echo echo hi")).await.unwrap();
        let mut follow = request("bash");
        follow.stdin = ShellStdin::Run { run_id: first.run_id.clone() };
        let armed = shell.arm(&arming(&follow)).unwrap();
        assert_eq!(armed.unseen[0].source, ShellUnseenSource::Run);
        assert_eq!(armed.unseen[0].text, "echo hi\n");
    }

    #[tokio::test]
    async fn the_clipboard_run_as_code_is_shown_in_full_before_its_second_enter() {
        let (shell, _dir, _, _) = shell(true);
        let armed = shell.arm(&arming(&request("pbpaste | sh"))).unwrap();
        assert!(armed.token.is_some());
        let clip = armed.unseen.iter().find(|u| u.source == ShellUnseenSource::Clipboard).expect("the clipboard is shown");
        assert_eq!(clip.text, "echo from-the-clipboard");
    }

    #[tokio::test]
    async fn too_much_unseen_text_to_show_in_full_does_not_run() {
        struct Big;
        impl ClipText for Big {
            fn text(&self, _: &str) -> Result<String, String> {
                Ok("x".repeat(MAX_UNSEEN + 1))
            }
            fn newest(&self) -> Result<NewestClip, String> {
                Ok(NewestClip { id: "big".into(), text: String::new(), kept_from_ai: false })
            }
            fn pasteboard(&self) -> Result<String, String> {
                Ok(String::new())
            }
            fn hidden(&self, _: &str) -> bool {
                false
            }
        }
        let (mut shell, _dir, _, _) = shell(true);
        Arc::get_mut(&mut shell).unwrap().deps.clips = Arc::new(Big);
        let mut piped = request("sh");
        piped.stdin = ShellStdin::Clip { clip_id: "big".into() };
        assert!(matches!(shell.arm(&arming(&piped)).unwrap_err(), ShellError::Unseen(_)));
    }

    #[tokio::test]
    async fn a_foreign_command_stays_foreign_when_it_is_run_again_edited_back_or_pinned() {
        let (shell, _dir, _, _) = shell(true);
        let mut pasted = request("echo from-a-web-page");
        pasted.provenance = ShellProvenance::Paste;
        let pasted = confirmed(&shell, pasted).await;
        run_to_end(&shell, pasted).await.unwrap();
        // Re-run from history, or typed back to the same text: still a paste.
        let mut rerun = request("echo from-a-web-page");
        rerun.provenance = ShellProvenance::History;
        let armed = shell.arm(&arming(&rerun)).unwrap();
        assert_eq!(armed.provenance, ShellProvenance::Paste);
        assert!(armed.token.is_some());
        assert!(shell.arm(&arming(&request("echo from-a-web-page"))).unwrap().token.is_some());
        // Pinned as a paste before it ever ran: the pin keeps it.
        shell.pin("curl -s example.test", true, ShellProvenance::Ai).unwrap();
        assert_eq!(shell.arm(&arming(&request("curl -s example.test"))).unwrap().provenance, ShellProvenance::Ai);
        let entry = shell.history("curl", 5).unwrap();
        assert_eq!(entry[0].provenance, ShellProvenance::Ai);
    }

    #[tokio::test]
    async fn an_interactive_command_is_refused_with_the_way_to_run_it() {
        let (shell, _dir, _, _) = shell(true);
        let sink: Arc<dyn Fn(ShellEvent) + Send + Sync> = Arc::new(|_| {});
        let err = shell.start(request("vim notes.txt"), sink).await.unwrap_err();
        assert_eq!(err, ShellError::Interactive("vim".into()));
        assert!(err.to_string().contains("⌘T"));
    }

    #[tokio::test]
    async fn a_clip_is_piped_in_and_a_hidden_one_never_is() {
        let (shell, _dir, _, _) = shell(true);
        let mut piped = request("wc -l");
        piped.stdin = ShellStdin::Clip { clip_id: "c1".into() };
        let (_, events) = run_to_end(&shell, piped).await.unwrap();
        assert_eq!(stdout(&events).trim(), "2");
        let mut hidden = request("cat");
        hidden.stdin = ShellStdin::Clip { clip_id: "hidden".into() };
        let sink: Arc<dyn Fn(ShellEvent) + Send + Sync> = Arc::new(|_| {});
        assert!(matches!(shell.start(hidden, sink).await.unwrap_err(), ShellError::Stdin(_)));
    }

    #[tokio::test]
    async fn a_follow_up_reads_the_previous_runs_output_and_joins_its_thread() {
        let (shell, _dir, _, _) = shell(true);
        let (first, _) = run_to_end(&shell, request("printf 'b\\na\\nc\\n'")).await.unwrap();
        let mut next = request("sort");
        next.stdin = ShellStdin::Run { run_id: first.run_id.clone() };
        next.parent_run_id = Some(first.run_id.clone());
        let (second, events) = run_to_end(&shell, next).await.unwrap();
        assert_eq!(stdout(&events), "a\nb\nc\n");
        let detail = shell.detail(&second.run_id).unwrap().unwrap();
        assert_eq!(detail.summary.thread_id, first.run_id);
        assert_eq!(detail.thread.len(), 2);
        // By id, so a later ⌘↵ can ask again what the run before it was given (the bug hunt).
        assert_eq!(detail.thread[1].stdin_kind, Some(format!("run:{}", first.run_id)));
    }

    #[tokio::test]
    async fn option_s_runs_without_a_record() {
        let (shell, _dir, _, _) = shell(true);
        let mut secret = request("echo private-thing");
        secret.record = false;
        let (started, events) = run_to_end(&shell, secret).await.unwrap();
        let Some(ShellEvent::Exit(exit)) = events.last() else { panic!() };
        assert!(!exit.recorded);
        assert!(shell.history("private", 10).unwrap().is_empty());
        // Still pasteable this session, from memory.
        assert_eq!(shell.text_of(&started.run_id, ShellPart::Stdout).unwrap(), "private-thing\n");
    }

    #[tokio::test]
    async fn a_fifth_concurrent_run_is_refused_rather_than_queued() {
        let (shell, _dir, _, _) = shell(true);
        let sink: Arc<dyn Fn(ShellEvent) + Send + Sync> = Arc::new(|_| {});
        let mut ids = Vec::new();
        for _ in 0..MAX_CONCURRENT {
            ids.push(shell.start(request("sleep 30"), sink.clone()).await.unwrap().run_id);
        }
        assert_eq!(shell.start(request("sleep 30"), sink.clone()).await.unwrap_err(), ShellError::Busy);
        for id in &ids {
            assert!(shell.kill(id));
        }
    }

    #[tokio::test]
    async fn a_long_run_that_ends_out_of_sight_says_so_without_the_command() {
        let exit = ShellExit { code: Some(0), ms: 42_000, ..Default::default() };
        let (title, body) = notification(&exit);
        assert_eq!(title, "Command finished");
        assert_eq!(body, "A command from Dibs ran for 42s.");
        let failed = ShellExit { code: Some(101), ms: 75_000, ..Default::default() };
        assert_eq!(notification(&failed), ("Command failed".to_owned(), "A command from Dibs ran for 1m 15s · exit 101.".to_owned()));
    }

    #[tokio::test]
    async fn the_notification_a_run_sends_never_carries_its_text() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(dir.path()));
        settings.set(KEY_ENABLED, serde_json::json!(true)).unwrap();
        let notes = Arc::new(Notes::default());
        let shell = Arc::new(Shell::new(Deps {
            settings,
            identity: Identity {
                home: dir.path().to_path_buf(),
                user: "tester".into(),
                shell: PathBuf::from("/bin/sh"),
                tmpdir: None,
                lang: None,
                ssh_auth_sock: None,
            },
            config_dir: Some(dir.path().to_path_buf()),
            probe: Arc::new(cwd::NoProbe),
            launcher: Arc::new(Launches::default()),
            notifier: notes.clone(),
            clips: Arc::new(Clips),
            panel_visible: Arc::new(|| false),
            installed: Arc::new(|_: &str| false),
            confirmer: Arc::new(Answer(AtomicBool::new(false))),
        }));
        let live = LiveRun {
            command: "curl -H 'x-api-key: s3cr3t-value' https://x.test".into(),
            cwd: dir.path().to_path_buf(),
            started_at: 0,
            session: 0,
            store_epoch: None,
            provenance: ShellProvenance::Typed,
            private_input: false,
            given: Vec::new(),
            hidden: AtomicBool::new(false),
            control: Control::new(),
            pid: AtomicU32::new(0),
            finished: Mutex::new(None),
        };
        let result = run::run(
            run::RunSpec {
                program: run::Program::Shell { shell: "/bin/sh".into(), script: "true".into(), interactive: false, args: Vec::new() },
                cwd: dir.path().to_path_buf(),
                stdin: run::Stdin::Null,
                env: Vec::new(),
                timeout: Some(Duration::from_secs(5)),
                head_cap: 1024,
                tail_cap: 1024,
                strip: true,
                keep_background: false,
            },
            Control::new(),
            |_| {},
        )
        .await
        .unwrap();
        let mut result = result;
        result.exit.ms = 20_000;
        shell.finish("r1", &live, &request(&live.command), result, &|_| {});
        let sent = lock(&notes.0).clone();
        assert_eq!(sent.len(), 1);
        assert!(!sent[0].0.contains("curl") && !sent[0].1.contains("curl") && !sent[0].1.contains("s3cr3t"), "{sent:?}");
    }

    #[tokio::test]
    async fn cd_moves_the_chip_without_a_process_and_refuses_a_missing_folder() {
        let (shell, dir, _, _) = shell(true);
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let moved = shell.cwd(Some("sub"), Some(dir.path().to_str().unwrap())).unwrap();
        assert_eq!(moved.origin, ShellCwdOrigin::Chosen);
        assert_eq!(moved.display, "~/sub");
        assert!(matches!(shell.cwd(Some("nope"), None).unwrap_err(), ShellError::Folder(_)));
        // The next resolve remembers it.
        assert_eq!(shell.cwd(None, None).unwrap().origin, ShellCwdOrigin::LastUsed);
    }

    #[tokio::test]
    async fn placeholders_become_arguments_and_mark_the_command_as_foreign() {
        let (shell, _dir, _, _) = shell(true);
        let filled = shell.expand("echo {clipboard} {query}", "two words", &|| Ok(None)).unwrap();
        assert_eq!(filled.command, r#"echo "${1}" "${2}""#);
        assert_eq!(filled.args, ["it's $(rm -rf ~)", "two words"]);
        assert_eq!(filled.provenance, ShellProvenance::Clip, "clipboard text needs a second ↵ like a paste");
        assert_eq!(filled.filled, ["clipboard", "query"]);
        assert!(shell.expand("grep {query}", "", &|| Ok(None)).is_err());
        assert!(shell.expand("echo {selection}", "", &|| Ok(None)).is_err());
        assert_eq!(shell.expand("ls", "", &|| panic!("nothing names {{selection}}, so nothing is read")).unwrap().provenance, ShellProvenance::Typed);
    }

    #[tokio::test]
    async fn a_clipboard_argument_keeps_its_clip_id_after_more_than_sixteen_other_expansions() {
        // Regression: argument provenance lived in a process-global 16-digest queue, so delaying
        // one run behind unrelated fills dropped its clip id and private-input refusal.
        struct Sequenced(Mutex<VecDeque<NewestClip>>);
        impl ClipText for Sequenced {
            fn text(&self, clip_id: &str) -> Result<String, String> {
                Ok(format!("text of {clip_id}"))
            }
            fn newest(&self) -> Result<NewestClip, String> {
                lock(&self.0).pop_front().ok_or_else(|| "no fixture clip left".into())
            }
            fn pasteboard(&self) -> Result<String, String> {
                Ok(String::new())
            }
            fn kept_from_ai(&self, clip_id: &str) -> bool {
                clip_id == "target"
            }
            fn hidden(&self, _clip_id: &str) -> bool {
                false
            }
        }

        let (mut shell, _dir, _, _) = shell(true);
        let clips = std::iter::once(NewestClip {
            id: "target".into(),
            text: "private-target".into(),
            kept_from_ai: true,
        })
        .chain((0..17).map(|n| NewestClip {
            id: format!("filler-{n}"),
            text: format!("filler-{n}"),
            kept_from_ai: false,
        }))
        .collect();
        Arc::get_mut(&mut shell).unwrap().deps.clips = Arc::new(Sequenced(Mutex::new(clips)));

        let target = shell.expand("printf '%s' {clipboard}", "", &|| Ok(None)).unwrap();
        for _ in 0..17 {
            shell.expand("printf '%s' {clipboard}", "", &|| Ok(None)).unwrap();
        }
        let mut req = request(&target.command);
        req.args = target.args;
        req.expansion_token = Some(target.token);
        req.provenance = target.provenance;
        let req = confirmed(&shell, req).await;
        let (started, _) = run_to_end(&shell, req).await.unwrap();

        assert!(started.kept_from_ai, "the delayed private argument lost its refusal");
        let detail = shell.detail(&started.run_id).unwrap().unwrap();
        assert!(
            detail.summary.stdin_kind.as_deref().is_some_and(|kind| kind.contains("clip:target")),
            "the delayed argument lost the clip id needed by hide and Ask: {:?}",
            detail.summary.stdin_kind
        );
    }

    #[tokio::test]
    async fn an_expansion_token_is_bound_expires_and_can_start_only_one_run() {
        // A page can replay a token, change the arguments beside it, or omit it while sending text
        // equal to an earlier fill. None may borrow that fill's clip id or private flag.
        let (shell, _dir, _, _) = shell(true);
        let filled = shell.expand("printf '%s' {clipboard}", "", &|| Ok(None)).unwrap();
        let mut req = request(&filled.command);
        req.args = filled.args.clone();
        req.expansion_token = Some(filled.token.clone());
        req.provenance = filled.provenance;

        let once = confirmed(&shell, req.clone()).await;
        run_to_end(&shell, once.clone()).await.unwrap();
        let sink: Arc<dyn Fn(ShellEvent) + Send + Sync> = Arc::new(|_| {});
        assert_eq!(shell.start(once, sink).await.unwrap_err(), ShellError::ExpansionExpired, "a token ran twice");

        let changed = shell.expand("printf '%s' {clipboard}", "", &|| Ok(None)).unwrap();
        let mut changed_req = request(&changed.command);
        changed_req.args = vec!["different text".into()];
        changed_req.expansion_token = Some(changed.token);
        assert_eq!(shell.arm(&arming(&changed_req)).unwrap_err(), ShellError::Changed);

        let mut unbound = request(&filled.command);
        unbound.args = filled.args;
        assert_eq!(shell.arm(&arming(&unbound)).unwrap_err(), ShellError::ExpansionExpired, "equal text inherited provenance without a token");

        let expired = shell.expand("printf '%s' {clipboard}", "", &|| Ok(None)).unwrap();
        lock(&shell.expansions).get_mut(&expired.token).unwrap().at = Instant::now() - ARM_TTL - Duration::from_secs(1);
        let mut expired_req = request(&expired.command);
        expired_req.args = expired.args;
        expired_req.expansion_token = Some(expired.token);
        assert_eq!(shell.arm(&arming(&expired_req)).unwrap_err(), ShellError::ExpansionExpired);
    }

    #[tokio::test]
    async fn a_placeholder_reaches_the_command_as_data_in_any_quoting() {
        let (shell, _dir, _, _) = shell(true);
        for saved in ["printf '%s|' {clipboard}", "printf '%s|' \"{clipboard}\"", "printf '%s|' '{clipboard}'", "printf '%s|' x{clipboard}y"] {
            let filled = shell.expand(saved, "", &|| Ok(None)).unwrap();
            let mut req = request(&filled.command);
            req.args = filled.args.clone();
            req.expansion_token = Some(filled.token.clone());
            req.provenance = filled.provenance;
            let armed = shell.arm(&arming(&req)).unwrap();
            assert_eq!(armed.unseen.iter().map(|u| u.text.as_str()).collect::<Vec<_>>(), ["it's $(rm -rf ~)"], "the argument is shown");
            let req = confirmed(&shell, req).await;
            let (_, events) = run_to_end(&shell, req).await.unwrap();
            let out = stdout(&events);
            assert!(out.contains("it's $(rm -rf ~)"), "{saved}: {out:?}");
            assert!(!out.contains("${1}"), "{saved}: {out:?}");
        }
    }

    #[test]
    fn positional_references_fit_the_quoting_they_land_in_in_one_pass() {
        let names = ["query", "clipboard"];
        assert_eq!(positional("a {query} b", &names), (r#"a "${1}" b"#.to_owned(), vec!["query".to_owned()]));
        assert_eq!(positional(r#"a "x {query} y""#, &names).0, r#"a "x ${1} y""#);
        assert_eq!(positional("a 'x {query} y'", &names).0, r#"a 'x '"${1}"' y'"#);
        assert_eq!(positional("a $'x {query}'", &names).0, r#"a $'x '"${1}"$''"#);
        assert_eq!(positional(r"a \{query}", &names).0, r"a \{query}", "an escaped brace is text");
        // Used twice, one argument; text that looks like a placeholder inside a value is never read.
        let (script, order) = positional("{clipboard} {query} {clipboard}", &names);
        assert_eq!(script, r#""${1}" "${2}" "${1}""#);
        assert_eq!(order, ["clipboard", "query"]);
        assert_eq!(positional("echo {other}", &names).0, "echo {other}");
    }

    fn to_terminal(command: &str, cwd: Option<&Path>, provenance: ShellProvenance) -> ShellTerminalRequest {
        ShellTerminalRequest {
            command: command.into(),
            cwd: cwd.map(|p| p.to_string_lossy().into_owned()),
            provenance,
            token: None,
        }
    }

    #[tokio::test]
    async fn command_t_hands_the_command_to_a_terminal_found_by_bundle_id() {
        let (shell, dir, launches, _) = shell(true);
        assert_eq!(shell.open_terminal(&to_terminal("ssh host", Some(dir.path()), ShellProvenance::Typed)).unwrap(), "Ghostty");
        let sent = lock(&launches.0).clone();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].args.iter().any(|a| a == "com.mitchellh.ghostty"), "{sent:?}");
        assert!(sent[0].args.last().unwrap().to_string_lossy().starts_with("ssh host\n"));
    }

    #[tokio::test]
    async fn command_t_is_armed_like_a_run_and_takes_one_line_only() {
        let (shell, dir, launches, _) = shell(true);
        let pasted = to_terminal("ssh host", Some(dir.path()), ShellProvenance::Paste);
        assert_eq!(shell.open_terminal(&pasted).unwrap_err(), ShellError::NeedsConfirmation);
        assert_eq!(
            shell.open_terminal(&to_terminal("echo a\nrm -rf ~", Some(dir.path()), ShellProvenance::Typed)).unwrap_err(),
            ShellError::MultiLine
        );
        assert!(lock(&launches.0).is_empty(), "nothing reached a terminal");
        // ↵ on a command that needs a terminal arms it for the terminal; a run's token is not one.
        let by_enter = shell
            .arm(&ShellArmRequest {
                command: "ssh host".into(),
                cwd: Some(dir.path().to_string_lossy().into_owned()),
                stdin: ShellStdin::None,
                provenance: ShellProvenance::Paste,
                args: Vec::new(),
                expansion_token: None,
                terminal: false,
            })
            .unwrap();
        assert!(by_enter.terminal && by_enter.token.is_some());
        let plain = shell.arm(&arming(&request("echo plain"))).unwrap();
        assert!(!plain.terminal);
        let mut piped = request("less");
        piped.stdin = ShellStdin::Clip { clip_id: "c1".into() };
        assert_eq!(shell.arm(&arming(&piped)).unwrap_err(), ShellError::Interactive("less".into()));
        let armed = shell
            .arm(&ShellArmRequest {
                command: "ssh host".into(),
                cwd: Some(dir.path().to_string_lossy().into_owned()),
                stdin: ShellStdin::None,
                provenance: ShellProvenance::Paste,
                args: Vec::new(),
                expansion_token: None,
                terminal: true,
            })
            .unwrap();
        tokio::time::sleep(ARM_MIN_AGE + Duration::from_millis(50)).await;
        let mut with_token = pasted.clone();
        with_token.token = armed.token;
        shell.open_terminal(&with_token).unwrap();
        assert_eq!(lock(&launches.0).len(), 1);
    }

    async fn wait_for_exit(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ShellEvent>) -> ShellExitEvent {
        loop {
            match tokio::time::timeout(Duration::from_secs(15), rx.recv()).await.expect("the run ended") {
                Some(ShellEvent::Exit(exit)) => return exit,
                Some(_) => continue,
                None => panic!("the run never ended"),
            }
        }
    }

    fn channel() -> (Arc<dyn Fn(ShellEvent) + Send + Sync>, tokio::sync::mpsc::UnboundedReceiver<ShellEvent>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (Arc::new(move |e| {
            let _ = tx.send(e);
        }), rx)
    }

    #[tokio::test]
    async fn erase_everything_stops_what_runs_and_forgets_this_sessions_output() {
        let (shell, _dir, _, _) = shell(true);
        let (done, _) = run_to_end(&shell, request("echo kept-in-memory")).await.unwrap();
        let (sink, mut rx) = channel();
        let running = shell.start(request("sleep 30"), sink).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        shell.erase().unwrap();
        let exit = wait_for_exit(&mut rx).await;
        assert!(exit.exit.killed, "the running command was left running");
        assert!(!exit.recorded, "a run from before the erase was written back");
        assert!(shell.text_of(&done.run_id, ShellPart::Stdout).is_err(), "this session's output outlived the erase");
        assert!(shell.text_of(&running.run_id, ShellPart::Stdout).is_err());
        assert_eq!(shell.store().unwrap().run_count().unwrap(), 0);
    }

    #[test]
    fn reset_holds_the_store_slot_until_an_unopened_history_is_gone() {
        // The lazy open and file deletion must be one critical section. The callback is the exact
        // point at which the old implementation had already released `self.store`, so this
        // assertion deterministically pins the race without a scheduler or a timeout.
        let (shell, _dir, _, _) = shell(true);
        let store = shell.store().unwrap();
        let record = RunRecord {
            id: "before-reset".into(),
            command: "echo old".into(),
            cwd: "/tmp".into(),
            started_at_ms: store::now_ms(),
            exit: ShellExit::default(),
            stdout: "old output\n".into(),
            stderr: String::new(),
            output_bytes: 11,
            output_cut: false,
            provenance: ShellProvenance::Typed,
            stdin_kind: None,
            parent_run_id: None,
        };
        store.record(&record, store.epoch()).unwrap();
        drop(store);
        drop(lock(&shell.store).take());

        shell
            .erase_store_with(|dir| {
                assert!(shell.store.try_lock().is_err(), "lazy open was allowed during file deletion");
                erase_history_files(dir)
            })
            .unwrap();

        assert_eq!(shell.store().unwrap().run_count().unwrap(), 0, "reset reported success while old history remained reachable");
    }

    #[tokio::test]
    async fn an_erase_of_the_whole_history_reaches_a_running_shell() {
        // `store::trash`'s erases call `erase_with_history` with the history's folder: a shell
        // registered for it is erased in place — the running command stopped, nothing kept.
        let (shell, dir, _, _) = shell(true);
        register_live(&shell);
        run_to_end(&shell, request("echo kept")).await.unwrap();
        let (sink, mut rx) = channel();
        shell.start(request("sleep 30"), sink).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        erase_with_history(dir.path()).unwrap();
        let exit = wait_for_exit(&mut rx).await;
        assert!(exit.exit.killed && !exit.recorded, "{exit:?}");
        assert_eq!(shell.store().unwrap().run_count().unwrap(), 0);
        // Another folder's erase does not touch this shell.
        run_to_end(&shell, request("echo after")).await.unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        erase_with_history(elsewhere.path()).unwrap();
        assert_eq!(shell.store().unwrap().run_count().unwrap(), 1);
    }

    #[tokio::test]
    async fn turning_the_shell_off_stops_what_runs() {
        let (shell, _dir, _, _) = shell(true);
        let (sink, mut rx) = channel();
        shell.start(request("sleep 30"), sink).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        shell.deps.settings.set(KEY_ENABLED, serde_json::json!(false)).unwrap();
        shell.disabled();
        assert!(wait_for_exit(&mut rx).await.exit.killed);
    }

    #[test]
    fn the_enable_dialog_says_what_turning_on_means() {
        // Its buttons, their order and where it is drawn are `platform::in_front`'s, tested there.
        assert!(ENABLE_MESSAGE.contains("privacy permissions") && ENABLE_MESSAGE.contains("plain text"));
        assert_eq!(ENABLE_OK, "Turn On");
        assert_ne!(ENABLE_OK, crate::platform::in_front::CANCEL);
    }

    #[tokio::test]
    async fn the_switch_goes_on_only_through_the_systems_dialog() {
        let (no, _d1, _, _) = shell_with(false, false);
        assert!(refuses_setting(KEY_ENABLED, &serde_json::json!(true), &no.deps.settings).is_some());
        assert!(refuses_setting(KEY_ENABLED, &serde_json::json!(false), &no.deps.settings).is_none());
        assert!(refuses_setting(KEY_TIMEOUT, &serde_json::json!(30), &no.deps.settings).is_none());
        assert!(!no.enable().unwrap());
        assert!(!no.enabled(), "a no in the dialog turned the shell on");
        let (yes, _d2, _, _) = shell_with(false, true);
        assert!(yes.enable().unwrap());
        assert!(yes.enabled());
        assert!(refuses_setting(KEY_ENABLED, &serde_json::json!(true), &yes.deps.settings).is_none(), "on is on");
    }

    #[tokio::test]
    async fn a_background_job_keeps_the_run_going_until_it_is_stopped() {
        let (shell, _dir, _, _) = shell(true);
        let (sink, mut rx) = channel();
        let started = shell.start(request("sleep 30 & echo started"), sink).await.unwrap();
        let background = loop {
            match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap() {
                Some(ShellEvent::Background(b)) => break b,
                Some(ShellEvent::Exit(e)) => panic!("the run ended with its job still going: {e:?}"),
                Some(_) => continue,
                None => panic!("no events"),
            }
        };
        assert_eq!(background.code, Some(0));
        assert!(shell.kill(&started.run_id), "a run with a job still going is still running");
        assert!(wait_for_exit(&mut rx).await.exit.killed);
    }

    #[tokio::test]
    async fn erase_takes_a_copy_moved_aside_as_damaged_too() {
        let (shell, dir, _, _) = shell(true);
        let aside = dir.path().join(format!("{}.damaged-1", store::FILE_NAME));
        std::fs::write(&aside, b"echo old-command-text").unwrap();
        shell.erase().unwrap();
        assert!(!aside.exists(), "a plaintext copy of the history outlived Erase everything");
    }

    #[tokio::test]
    async fn old_output_is_purged_on_the_timer_without_a_run() {
        let (shell, _dir, _, _) = shell(true);
        let store = shell.store().unwrap();
        let month_ago = store::now_ms() - (store::OUTPUT_DAYS + 1) * 24 * 60 * 60 * 1000;
        store
            .record(
                &RunRecord {
                    id: "old".into(),
                    command: "echo old".into(),
                    cwd: "/tmp".into(),
                    started_at_ms: month_ago,
                    exit: ShellExit::default(),
                    stdout: "old output\n".into(),
                    stderr: String::new(),
                    output_bytes: 11,
                    output_cut: false,
                    provenance: ShellProvenance::Typed,
                    stdin_kind: None,
                    parent_run_id: None,
                },
                store.epoch(),
            )
            .unwrap();
        assert_eq!(store.run("old").unwrap().unwrap().stdout, "old output\n");
        shell.maintain_once();
        let after = store.run("old").unwrap().unwrap();
        assert!(after.summary.output_purged && after.stdout.is_empty());
    }

    #[tokio::test]
    async fn erase_empties_the_history_and_quitting_erases_only_when_asked() {
        let (shell, _dir, _, _) = shell(true);
        run_to_end(&shell, request("echo one")).await.unwrap();
        shell.on_quit();
        assert_eq!(shell.store().unwrap().run_count().unwrap(), 1, "quitting erased without clearHistoryOnQuit");
        shell.deps.settings.set(KEY_CLEAR_ON_QUIT, serde_json::json!(true)).unwrap();
        shell.on_quit();
        assert_eq!(shell.store().unwrap().run_count().unwrap(), 0);
    }

    #[tokio::test]
    async fn what_command_enter_sends_ask_is_the_end_of_the_output_with_secrets_out() {
        // Safety rule 8: a run's output reaches a provider only on ⌘↵, and then only its last
        // 4 KB, with the same secrets filter `commands.db` uses.
        let (shell, _dir, _, _) = shell(true);
        let script = "i=0; while [ $i -lt 2000 ]; do echo line $i; i=$((i+1)); done; \
                      echo ghp_abcdefghijklmnopqrstuvwxyz0123456789; exit 1";
        let (started, _) = run_to_end(&shell, request(script)).await.unwrap();
        let context = shell.ask_context(&started.run_id).unwrap();
        assert!(context.starts_with("Command: "), "{context}");
        assert!(context.contains("Result: exit status 1"), "{context}");
        assert!(context.contains("line 1999"));
        assert!(!context.contains("line 1\n"), "more than the end of the output went");
        assert!(!context.contains("ghp_"), "a secret went to Ask");
        assert!(context.len() < ASK_OUTPUT_BYTES + 1024, "{}", context.len());
    }

    /// Fix round 3, ruling 5: a clip Ask never reads — a password manager's, or one its app marked
    /// private — may still be piped into a command (`!|`), but ⌘↵ "Ask AI about it" on that run is
    /// refused: `cat` would hand the provider the clip itself. A run piped on from it (`|`) is
    /// refused too, and both stay refused once they are only in `commands.db`.
    #[tokio::test]
    async fn a_run_given_a_clip_ask_never_reads_is_never_asked_about_and_neither_is_what_follows() {
        let (shell, _dir, _, _) = shell(true);
        let mut piped = request("cat");
        piped.stdin = ShellStdin::Clip { clip_id: "private".into() };
        let (first, events) = run_to_end(&shell, piped).await.unwrap();
        assert!(stdout(&events).contains("text of private"), "the pipe itself is allowed");
        assert!(first.kept_from_ai, "the panel is told, so it can leave ⌘↵ out (fix round 4, ruling 3)");
        assert_eq!(shell.ask_context(&first.run_id).unwrap_err(), ShellError::KeptFromAi);
        assert!(ShellError::KeptFromAi.to_string().contains("never sent to an AI provider"));

        let mut next = request("tr a-z A-Z");
        next.stdin = ShellStdin::Run { run_id: first.run_id.clone() };
        next.parent_run_id = Some(first.run_id.clone());
        let (second, _) = run_to_end(&shell, next).await.unwrap();
        assert_eq!(shell.ask_context(&second.run_id).unwrap_err(), ShellError::KeptFromAi, "made from it");

        // Out of memory, read back from commands.db: the same.
        lock(&shell.live).remove(&first.run_id);
        lock(&shell.live).remove(&second.run_id);
        assert_eq!(shell.ask_context(&first.run_id).unwrap_err(), ShellError::KeptFromAi);
        assert_eq!(shell.ask_context(&second.run_id).unwrap_err(), ShellError::KeptFromAi);

        let mut ordinary = request("cat");
        ordinary.stdin = ShellStdin::Clip { clip_id: "c1".into() };
        let (third, _) = run_to_end(&shell, ordinary).await.unwrap();
        assert!(!third.kept_from_ai);
        assert!(shell.ask_context(&third.run_id).is_ok(), "the control");
    }

    #[test]
    fn a_legacy_shell_run_is_refused_because_its_input_cannot_be_told_not_because_it_was_private() {
        // Regression: bare pre-0.5.0 provenance and a missing parent were mapped to KeptFromAi,
        // whose sentence falsely claimed the command was given a known private clip.
        let (shell, _dir, _, _) = shell(true);
        let store = shell.store().unwrap();
        for (id, kind) in [("legacy", "clip"), ("missing-parent", "run:gone"), ("gone-clip", "clip:gone")] {
            store
                .record(
                    &RunRecord {
                        id: id.into(),
                        command: "printf result".into(),
                        cwd: "/tmp".into(),
                        started_at_ms: store::now_ms(),
                        exit: ShellExit::default(),
                        stdout: "result".into(),
                        stderr: String::new(),
                        output_bytes: 6,
                        output_cut: false,
                        provenance: ShellProvenance::Typed,
                        stdin_kind: Some(kind.into()),
                        parent_run_id: None,
                    },
                    store.epoch(),
                )
                .unwrap();
            let message = shell.ask_context(id).unwrap_err().to_string();
            assert!(message.contains("cannot tell what this command was given"), "{id}: {message}");
            assert!(!message.contains("was given a clip that is never sent"), "{id}: {message}");
        }
    }

    /// The bug hunt's review M2: a run piped from one whose record is gone — its command deleted from
    /// the history, or purged — cannot say what that run was given, so it is not asked about.
    #[tokio::test]
    async fn a_run_piped_from_one_since_forgotten_is_not_asked_about() {
        let (shell, _dir, _, _) = shell(true);
        let mut piped = request("cat");
        piped.stdin = ShellStdin::Clip { clip_id: "c1".into() };
        let (first, _) = run_to_end(&shell, piped).await.unwrap();
        let mut next = request("tr a-z A-Z");
        next.stdin = ShellStdin::Run { run_id: first.run_id.clone() };
        let (second, _) = run_to_end(&shell, next).await.unwrap();
        lock(&shell.live).remove(&first.run_id);
        lock(&shell.live).remove(&second.run_id);
        assert!(shell.ask_context(&second.run_id).is_ok(), "the control: its parent is still recorded");
        shell.store().unwrap().delete_command("cat").unwrap();
        assert_eq!(shell.ask_context(&second.run_id).unwrap_err(), ShellError::UnknownInput);
    }

    /// Fix round 4, ruling 5: ⌘↵ on a run whose record cannot be read still refuses — it may have
    /// been given such a clip — but says that it could not check, not that the run "was given a
    /// clip": it may have been given nothing at all.
    #[tokio::test]
    async fn a_run_whose_record_cannot_be_read_is_not_asked_about_and_says_it_could_not_check() {
        let (mut shell, dir, _, _) = shell(true);
        let not_a_folder = dir.path().join("not-a-folder");
        std::fs::write(&not_a_folder, b"").unwrap();
        Arc::get_mut(&mut shell).unwrap().deps.config_dir = Some(not_a_folder);
        assert!(shell.store().is_err(), "the premise: commands.db cannot be opened");
        assert_eq!(shell.ask_context("run-from-before").unwrap_err(), ShellError::Unchecked);
        assert!(ShellError::Unchecked.to_string().contains("could not read the shell history to check"));
        assert!(!ShellError::Unchecked.to_string().contains("was given a clip"));
    }

    /// Fix round 4, ruling 1: `{clipboard}` hands the newest clip's text to a command as `!|` does,
    /// only as `$1`. With a Passwords copy newest, `printf %s {clipboard} | base64` printed the
    /// password, encoded, and ⌘↵ sent it to the provider — no secret filter knows an ordinary
    /// password. Rust remembers what it filled, so the webview's word is not needed; the run is
    /// refused live and once it is only in `commands.db`. The same command over an ordinary newest
    /// clip is the control.
    #[tokio::test]
    async fn a_run_given_a_clip_ask_never_reads_in_its_arguments_is_never_asked_about() {
        struct Newest(bool);
        impl ClipText for Newest {
            fn text(&self, _: &str) -> Result<String, String> {
                Ok(String::new())
            }
            fn newest(&self) -> Result<NewestClip, String> {
                Ok(NewestClip { id: "newest".into(), text: "hunter2".into(), kept_from_ai: self.0 })
            }
            fn pasteboard(&self) -> Result<String, String> {
                Ok(String::new())
            }
            fn kept_from_ai(&self, _: &str) -> bool {
                self.0
            }
            fn hidden(&self, _: &str) -> bool {
                false
            }
        }
        for kept in [true, false] {
            let (mut shell, _dir, _, _) = shell(true);
            Arc::get_mut(&mut shell).unwrap().deps.clips = Arc::new(Newest(kept));
            let filled = shell.expand("printf %s {clipboard} | base64", "", &|| Ok(None)).unwrap();
            let mut req = request(&filled.command);
            req.args = filled.args.clone();
            req.expansion_token = Some(filled.token.clone());
            req.provenance = filled.provenance;
            let req = confirmed(&shell, req).await;
            let (started, events) = run_to_end(&shell, req).await.unwrap();
            assert!(stdout(&events).contains("aHVudGVyMg=="), "the command itself runs: {:?}", stdout(&events));
            assert_eq!(started.kept_from_ai, kept, "the panel is told, so it can leave ⌘↵ out (ruling 3)");
            let asked = shell.ask_context(&started.run_id);
            if kept {
                assert_eq!(asked.unwrap_err(), ShellError::KeptFromAi, "the password went to the provider, encoded");
                lock(&shell.live).remove(&started.run_id);
                assert_eq!(shell.ask_context(&started.run_id).unwrap_err(), ShellError::KeptFromAi, "read back from commands.db");
            } else {
                assert!(asked.unwrap().contains("aHVudGVyMg=="), "the control");
            }
        }
    }

    /// The bug hunt (F2-2): whether a run may be asked about was decided once, as it started, so a
    /// clip piped in and hidden afterwards — or one `{clipboard}` filled, or one the run before a `|`
    /// was given — went to the provider with ⌘↵: what `cat` printed is the clip itself. It is asked
    /// again at ⌘↵, of the run live and of `commands.db`'s record. Nothing hidden is the control.
    #[tokio::test]
    async fn a_run_given_a_clip_hidden_after_it_started_is_never_asked_about() {
        struct Hiding(std::sync::Mutex<Vec<String>>);
        impl ClipText for Hiding {
            fn text(&self, clip_id: &str) -> Result<String, String> {
                Ok(format!("the token in {clip_id}\n"))
            }
            fn newest(&self) -> Result<NewestClip, String> {
                Ok(NewestClip { id: "newest".into(), text: "hunter2".into(), kept_from_ai: false })
            }
            fn pasteboard(&self) -> Result<String, String> {
                Ok(String::new())
            }
            fn kept_from_ai(&self, clip_id: &str) -> bool {
                lock(&self.0).iter().any(|kept| kept == clip_id)
            }
            fn hidden(&self, clip_id: &str) -> bool {
                self.kept_from_ai(clip_id)
            }
        }
        let (mut shell, _dir, _, _) = shell(true);
        let clips = Arc::new(Hiding(std::sync::Mutex::new(Vec::new())));
        Arc::get_mut(&mut shell).unwrap().deps.clips = clips.clone();
        let mut piped = request("cat");
        piped.stdin = ShellStdin::Clip { clip_id: "c1".into() };
        let (first, _) = run_to_end(&shell, piped).await.unwrap();
        let mut next = request("cat");
        next.stdin = ShellStdin::Run { run_id: first.run_id.clone() };
        let (second, _) = run_to_end(&shell, next).await.unwrap();
        let filled = shell.expand("printf %s {clipboard}", "", &|| Ok(None)).unwrap();
        let mut req = request(&filled.command);
        req.args = filled.args.clone();
        req.expansion_token = Some(filled.token.clone());
        req.provenance = filled.provenance;
        let req = confirmed(&shell, req).await;
        let (third, _) = run_to_end(&shell, req).await.unwrap();
        let runs = [&first, &second, &third];
        for (run, clip) in [(&first, "c1"), (&second, "c1"), (&third, "newest")] {
            assert!(!run.kept_from_ai, "nothing was hidden when it started");
            let asked = shell.ask_context(&run.run_id).expect("the control");
            // Review I1: the context names what the run was given, so a hide can find it in a kept
            // conversation and in what a follow-up resends.
            assert!(asked.contains(&format!("Given: {}\n", crate::links::clip(clip))), "{}: {asked}", run.command);
        }

        lock(&clips.0).extend(["c1".to_owned(), "newest".to_owned()]);
        for run in runs {
            assert_eq!(shell.ask_context(&run.run_id).unwrap_err(), ShellError::KeptFromAi, "live: {}", run.command);
        }
        for run in runs {
            lock(&shell.live).remove(&run.run_id);
        }
        for run in runs {
            assert_eq!(shell.ask_context(&run.run_id).unwrap_err(), ShellError::KeptFromAi, "from commands.db: {}", run.command);
        }
    }

    /// Fix round 5, ruling 1: `{selection}` read the app in front's selection ungated, so with
    /// 1Password in front and a secure note's recovery codes selected, `printf %s {selection} |
    /// base64` ran, kept them in `commands.db` for 30 days, and on ⌘↵ sent them to the provider.
    /// Read through the Selection row's own refusals, the expansion fails with a sentence, nothing
    /// is read, nothing runs and nothing is recorded — so there is nothing for ⌘↵ to send. An
    /// ordinary app is the control: its selection fills `$1` and the command runs.
    #[tokio::test]
    async fn a_password_managers_selection_never_fills_a_command_and_an_ordinary_apps_does() {
        let (shell, _dir, _, _) = shell(true);
        let saved = "printf %s {selection} | base64";
        let manager = crate::platform::fake::FakeFocusedApp::with_app("com.1password.1password", "1Password");
        manager.set_selection(Some("recovery codes"));
        let read = || crate::ai::selection::for_a_command(&manager, &shell.deps.settings, "com.ataiva.dibs");
        let refused = shell.expand(saved, "", &read).unwrap_err();
        assert_eq!(refused, ShellError::Stdin("Dibs does not read a selection in 1Password.".into()));
        assert_eq!(manager.selection_reads(), 0, "decided from the app alone");
        assert_eq!(shell.store().unwrap().run_count().unwrap(), 0, "nothing ran, so nothing is in commands.db");

        let safari = crate::platform::fake::FakeFocusedApp::with_app("com.apple.Safari", "Safari");
        safari.set_selection(Some("hunter2"));
        let read = || crate::ai::selection::for_a_command(&safari, &shell.deps.settings, "com.ataiva.dibs");
        let filled = shell.expand(saved, "", &read).unwrap();
        assert_eq!(filled.args, ["hunter2"]);
        let mut req = request(&filled.command);
        req.args = filled.args.clone();
        req.expansion_token = Some(filled.token.clone());
        req.provenance = filled.provenance;
        let req = confirmed(&shell, req).await;
        let (_, events) = run_to_end(&shell, req).await.unwrap();
        assert!(stdout(&events).contains("aHVudGVyMg=="), "the control runs");
    }

    #[tokio::test]
    async fn a_run_that_ends_while_dibs_quits_is_not_recorded_after_the_erase() {
        // The quit kills what is running and erases the history; a run whose end lands after the
        // erase must not write itself back into the file the user asked to have emptied.
        let (shell, _dir, _, _) = shell(true);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink: Arc<dyn Fn(ShellEvent) + Send + Sync> = Arc::new(move |e| {
            let _ = tx.send(e);
        });
        shell.start(request("trap '' TERM; sleep 30"), sink).await.unwrap();
        // Started, and the pid published.
        tokio::time::sleep(Duration::from_millis(200)).await;
        shell.deps.settings.set(KEY_CLEAR_ON_QUIT, serde_json::json!(true)).unwrap();
        shell.on_quit();
        let ended = loop {
            match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap() {
                Some(ShellEvent::Exit(exit)) => break exit,
                Some(_) => continue,
                None => panic!("the run never ended"),
            }
        };
        assert!(!ended.recorded, "the run was recorded after the quit's erase");
        assert_eq!(shell.store().unwrap().run_count().unwrap(), 0);
    }

    #[tokio::test]
    async fn with_the_shell_off_no_read_creates_commands_db() {
        let (shell, dir, _, _) = shell(false);
        assert_eq!(shell.text_of("r1", ShellPart::Stdout).unwrap_err(), ShellError::Disabled);
        assert_eq!(shell.detail("r1").unwrap_err(), ShellError::Disabled);
        assert!(!dir.path().join(store::FILE_NAME).exists());
    }

    #[tokio::test]
    async fn the_shell_verbs_are_withheld_while_the_shell_is_off() {
        let (off, _d1, _, _) = shell(false);
        assert!(withholds_verb(&off.deps.settings, "shell.pipe"));
        assert!(!withholds_verb(&off.deps.settings, "text.trim"));
        let (on, _d2, _, _) = shell(true);
        assert!(!withholds_verb(&on.deps.settings, "shell.pipe"));
    }

    // ─── A hide takes the output of every run the clip was given (owner decision 2026-11-05) ───

    /// Clips a test can hide, each with text no other's contains (`clip:ab` is not `clip:abc`, and
    /// `secret-ab-end` is not in `secret-abc-end`), and a newest clip `{clipboard}` fills from.
    struct Hideable {
        hidden: Mutex<Vec<String>>,
        newest: Mutex<String>,
    }
    impl ClipText for Hideable {
        fn text(&self, clip_id: &str) -> Result<String, String> {
            if self.hidden(clip_id) {
                return Err("That clip is hidden, so it is never handed to a command.".into());
            }
            Ok(format!("secret-{clip_id}-end\n"))
        }
        fn newest(&self) -> Result<NewestClip, String> {
            let id = lock(&self.newest).clone();
            Ok(NewestClip { text: format!("secret-{id}-end"), id, kept_from_ai: false })
        }
        fn pasteboard(&self) -> Result<String, String> {
            Ok(String::new())
        }
        fn kept_from_ai(&self, clip_id: &str) -> bool {
            self.hidden(clip_id)
        }
        fn hidden(&self, clip_id: &str) -> bool {
            lock(&self.hidden).iter().any(|h| h == clip_id)
        }
    }

    /// A shell over [`Hideable`] clips, registered as the one for its folder, as `lib.rs` does.
    fn hideable() -> (Arc<Shell>, tempfile::TempDir, Arc<Hideable>) {
        let (mut shell, dir, _, _) = shell(true);
        let clips = Arc::new(Hideable { hidden: Mutex::new(Vec::new()), newest: Mutex::new("newest".into()) });
        Arc::get_mut(&mut shell).unwrap().deps.clips = clips.clone();
        register_live(&shell);
        (shell, dir, clips)
    }

    /// The hide, as `store::clips::set_secret` makes it: the clip hidden, then the shell told.
    fn hide(clips: &Hideable, dir: &Path, clip_id: &str) -> usize {
        lock(&clips.hidden).push(clip_id.into());
        forget_output_given(dir, clip_id).unwrap()
    }

    fn given_clip_request(command: &str, clip_id: &str) -> ShellRunRequest {
        let mut req = request(command);
        req.stdin = ShellStdin::Clip { clip_id: clip_id.into() };
        req
    }

    fn piped_from(command: &str, run_id: &str) -> ShellRunRequest {
        let mut req = request(command);
        req.stdin = ShellStdin::Run { run_id: run_id.into() };
        req.parent_run_id = Some(run_id.into());
        req
    }

    fn stored(shell: &Shell, run_id: &str) -> ShellRunDetail {
        shell.store().unwrap().run(run_id).unwrap().expect("recorded")
    }

    /// Review M2: a `commands.db` this build cannot open (a newer build's, here) failed the hide before
    /// it reached the runs in memory, so a finished run given the clip still pasted what it printed.
    /// They are marked first, and the error still comes back to be logged.
    #[tokio::test]
    async fn a_hide_marks_the_runs_in_memory_even_when_commands_db_cannot_be_read() {
        let (shell, dir, clips) = hideable();
        {
            let conn = rusqlite::Connection::open(dir.path().join(store::FILE_NAME)).unwrap();
            conn.pragma_update(None, "user_version", store::LATEST_VERSION + 1).unwrap();
        }
        let mut unkept = given_clip_request("cat", "ab");
        unkept.record = false;
        let (run, _) = run_to_end(&shell, unkept).await.unwrap();
        assert_eq!(shell.text_of(&run.run_id, ShellPart::Stdout).unwrap(), "secret-ab-end\n", "the premise: in memory");

        lock(&clips.hidden).push("ab".into());
        assert!(forget_output_given(dir.path(), "ab").is_err(), "the unreadable file is still said");
        assert_eq!(shell.text_of(&run.run_id, ShellPart::Stdout).unwrap_err(), ShellError::OutputHidden, "↵ would paste the clip");
        assert_eq!(shell.text_of(&run.run_id, ShellPart::Output).unwrap_err(), ShellError::OutputHidden, "⌘C would copy it");
    }

    /// The decision itself: the run given the clip on stdin, the run piped from it (`|`) and the
    /// one piped from that keep [`store::HIDDEN_OUTPUT`] for what they printed — in `commands.db`
    /// (its first line too, and its free pages), and in memory, so ↵, ⌘C and `|` refuse rather than
    /// paste the sentence — while a run given `abc` keeps its output (`clip:ab` is not `clip:abc`).
    /// Each run keeps its line and what it was given; showing the clip again brings nothing back.
    #[tokio::test]
    async fn hiding_a_clip_takes_what_every_run_given_it_printed_and_every_run_piped_on_from_one() {
        let (shell, dir, clips) = hideable();
        let (first, _) = run_to_end(&shell, given_clip_request("cat", "ab")).await.unwrap();
        let (child, _) = run_to_end(&shell, piped_from("cat", &first.run_id)).await.unwrap();
        let (grandchild, _) = run_to_end(&shell, piped_from("tr a-z A-Z", &child.run_id)).await.unwrap();
        let (other, _) = run_to_end(&shell, given_clip_request("cat", "abc")).await.unwrap();
        let (plain, _) = run_to_end(&shell, request("echo nothing-given")).await.unwrap();
        assert_eq!(stored(&shell, &grandchild.run_id).stdout, "SECRET-AB-END\n", "the premise: the clip's text reached it");
        let hidden = [&first.run_id, &child.run_id, &grandchild.run_id];

        assert_eq!(hide(&clips, dir.path(), "ab"), 3);
        for id in hidden {
            let on_disk = stored(&shell, id);
            assert_eq!((on_disk.stdout.as_str(), on_disk.stderr.as_str()), (store::HIDDEN_OUTPUT, ""), "commands.db kept {id}'s");
            assert_eq!(on_disk.summary.first_line, store::HIDDEN_OUTPUT);
            assert_eq!(shell.detail(id).unwrap().unwrap().stdout, store::HIDDEN_OUTPUT, "the shell's memory kept {id}'s");
            assert_eq!(shell.text_of(id, ShellPart::Stdout).unwrap_err(), ShellError::OutputHidden, "↵ would paste the sentence");
            assert_eq!(shell.text_of(id, ShellPart::Output).unwrap_err(), ShellError::OutputHidden, "⌘C");
            assert!(shell.text_of(id, ShellPart::Command).is_ok(), "the command is not the clip's");
            assert!(shell.ask_context(id).is_err(), "⌘↵ is refused either way");
        }
        assert_eq!(stored(&shell, &first.run_id).summary.stdin_kind.as_deref(), Some("clip:ab"), "what it was given went");
        let sink: Arc<dyn Fn(ShellEvent) + Send + Sync> = Arc::new(|_| {});
        assert_eq!(shell.start(piped_from("cat", &child.run_id), sink.clone()).await.unwrap_err(), ShellError::OutputHidden, "| piped it on");
        assert_eq!(stored(&shell, &other.run_id).stdout, "secret-abc-end\n", "clip:abc is not clip:ab");
        assert_eq!(shell.text_of(&other.run_id, ShellPart::Stdout).unwrap(), "secret-abc-end\n");
        assert_eq!(stored(&shell, &plain.run_id).stdout, "nothing-given\n");

        // Out of memory, as after sixteen more runs: the record says the same.
        for id in hidden {
            lock(&shell.live).remove(id);
            assert_eq!(shell.text_of(id, ShellPart::Stdout).unwrap_err(), ShellError::OutputHidden);
        }
        assert_eq!(shell.start(piped_from("cat", &first.run_id), sink).await.unwrap_err(), ShellError::OutputHidden);
        // Shown again: the text is gone for good, and a second hide finds nothing more to take.
        lock(&clips.hidden).clear();
        assert_eq!(stored(&shell, &first.run_id).stdout, store::HIDDEN_OUTPUT);
        assert_eq!(hide(&clips, dir.path(), "ab"), 3);
        assert_eq!(shell.store().unwrap().hide_output(&[first.run_id.as_str()]).unwrap(), 0);

        drop(shell);
        let raw = std::fs::read(dir.path().join(store::FILE_NAME)).unwrap();
        let raw = String::from_utf8_lossy(&raw);
        assert!(!raw.contains("secret-ab-end") && !raw.contains("SECRET-AB-END"), "the hidden clip's text is still in commands.db");
        assert!(raw.contains("secret-abc-end"), "the probe reads the file");
    }

    fn insert_history_clip(history: &crate::store::Store, id: &str) -> String {
        let hash = format!("hash-{id}");
        crate::store::clips::insert(
            history,
            &crate::store::clips::NewClip {
                id: id.into(),
                kind: crate::contracts::ClipKind::Text,
                hash: hash.clone(),
                preview_text: format!("secret-{id}-end"),
                source: crate::contracts::ClipSource {
                    bundle_id: None,
                    app_name: None,
                },
                meta: serde_json::json!({}),
                flavors: vec![crate::store::clips::NewFlavor {
                    uti: "public.utf8-plain-text".into(),
                    bytes: crate::store::clips::FlavorBytes::Inline(
                        format!("secret-{id}-end\n").into_bytes(),
                    ),
                }],
                copied_at: "2026-11-16T00:00:00Z".into(),
            },
        )
        .unwrap();
        hash
    }

    /// A remote per-clip erase is stronger than hiding: the clip row and its bytes are gone at
    /// once, and the command output made from those bytes must not outlive them in `commands.db`
    /// or in an open card. This takes the same propagation path as a hide rather than relying on
    /// the missing clip to make later reads fail closed, because the output itself is still the
    /// clip's content.
    #[tokio::test]
    async fn erasing_one_clip_takes_what_commands_printed_from_it() {
        let (shell, dir, _clips) = hideable();
        let (run, _) = run_to_end(&shell, given_clip_request("cat", "ab")).await.unwrap();
        assert_eq!(shell.text_of(&run.run_id, ShellPart::Stdout).unwrap(), "secret-ab-end\n");

        let history = crate::store::Store::open(&dir.path().join("dibs.db")).unwrap();
        let hash = insert_history_clip(&history, "ab");

        assert_eq!(crate::store::trash::erase_now(&history, &hash).unwrap(), 1);

        assert_eq!(
            shell.text_of(&run.run_id, ShellPart::Stdout).unwrap_err(),
            ShellError::OutputHidden,
            "the open shell card kept output derived from the erased clip"
        );
        let on_disk = stored(&shell, &run.run_id);
        assert_eq!((on_disk.stdout.as_str(), on_disk.stderr.as_str()), (store::HIDDEN_OUTPUT, ""));
    }

    #[tokio::test]
    async fn erasing_the_delete_window_takes_what_commands_printed_from_its_clips() {
        let (shell, dir, _clips) = hideable();
        let (first, _) = run_to_end(&shell, given_clip_request("cat", "cd")).await.unwrap();
        let (second, _) = run_to_end(&shell, given_clip_request("cat", "ef")).await.unwrap();
        let history = crate::store::Store::open(&dir.path().join("dibs.db")).unwrap();
        for id in ["cd", "ef"] {
            insert_history_clip(&history, id);
            assert_eq!(crate::store::clips::delete(&history, id).unwrap().removed(), 1);
        }

        let erased = crate::store::trash::erase_window(&history).unwrap();

        let mut removed = erased.removed_ids;
        removed.sort();
        assert_eq!(removed, vec!["cd".to_owned(), "ef".to_owned()]);
        for run in [first, second] {
            assert_eq!(
                shell.text_of(&run.run_id, ShellPart::Stdout).unwrap_err(),
                ShellError::OutputHidden,
                "Erase deleted items now left one erased clip's output pasteable"
            );
            assert_eq!(stored(&shell, &run.run_id).stdout, store::HIDDEN_OUTPUT);
        }
    }

    /// `{clipboard}`, by id end to end: `expand` remembers which clip filled `$1` (`filled_from`), the
    /// run records `clip:<id>`, and a hide of that clip takes what it printed — and what was piped on
    /// from it — while the same command filled from another clip keeps its output.
    #[tokio::test]
    async fn a_run_given_a_clip_in_its_clipboard_placeholder_keeps_none_of_its_output_once_that_clip_is_hidden() {
        let (shell, dir, clips) = hideable();
        let mut filled_runs = Vec::new();
        for newest in ["ab", "abc"] {
            *lock(&clips.newest) = newest.into();
            let filled = shell.expand("printf %s {clipboard}", "", &|| Ok(None)).unwrap();
            let mut req = request(&filled.command);
            req.args = filled.args.clone();
            req.expansion_token = Some(filled.token.clone());
            req.provenance = filled.provenance;
            let req = confirmed(&shell, req).await;
            let (started, events) = run_to_end(&shell, req).await.unwrap();
            assert_eq!(stdout(&events), format!("secret-{newest}-end"), "the premise");
            filled_runs.push(started);
        }
        let (from_ab, from_abc) = (&filled_runs[0], &filled_runs[1]);
        assert_eq!(stored(&shell, &from_ab.run_id).summary.stdin_kind.as_deref(), Some("clip:ab"), "{{clipboard}} named its clip");
        let (piped, _) = run_to_end(&shell, piped_from("tr a-z A-Z", &from_ab.run_id)).await.unwrap();
        assert!(shell.runs_given_clip("ab").unwrap().run_ids.contains(&piped.run_id));

        assert_eq!(hide(&clips, dir.path(), "ab"), 2);
        assert_eq!(stored(&shell, &from_ab.run_id).stdout, store::HIDDEN_OUTPUT);
        assert_eq!(stored(&shell, &piped.run_id).stdout, store::HIDDEN_OUTPUT);
        assert_eq!(shell.detail(&from_ab.run_id).unwrap().unwrap().stdout, store::HIDDEN_OUTPUT);
        assert_eq!(stored(&shell, &from_abc.run_id).stdout, "secret-abc-end", "the control");
    }

    /// With no shell running here — a hide applied before the shell is built, or by a process that
    /// has none — `commands.db` is opened where it is and changed in place, as `erase_with_history`
    /// reaches it; and a folder with no `commands.db` is left without one. A run recorded before
    /// runs named their clip (`clip`) cannot be told apart and is left; a private run names its
    /// clips after its kind, and is found.
    #[test]
    fn hiding_with_a_damaged_shell_history_moves_no_file_and_creates_no_database() {
        // Regression: a hide with no live shell used the recovery opener, which quarantined the
        // damaged commands.db and created a blank one before discovering there was nothing to scrub.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(store::FILE_NAME);
        let damaged = b"not a sqlite database";
        std::fs::write(&path, damaged).unwrap();

        let result = forget_output_given(dir.path(), "clip-1");

        assert!(result.is_err(), "a privacy scrub must report that the damaged history was not scrubbed");
        assert_eq!(std::fs::read(&path).unwrap(), damaged, "the damaged evidence was replaced");
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, [store::FILE_NAME], "the hide moved or created shell database files: {names:?}");
    }

    #[test]
    fn a_hide_with_no_shell_running_takes_the_output_out_of_commands_db_where_it_is() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(forget_output_given(dir.path(), "ab").unwrap(), 0);
        assert!(!dir.path().join(store::FILE_NAME).exists(), "a hide made commands.db");
        let s = ShellStore::open(dir.path()).unwrap();
        for (id, given, out) in [
            ("r1", "clip:ab", "secret-ab-end\n"),
            ("r2", "run:r1", "SECRET-AB-END\n"),
            ("r3", "clip:abc", "secret-abc-end\n"),
            ("r4", "clip", "from-before-ids\n"),
            ("r5", "privateClip,clip:pw,clip:ab", "pw-and-ab\n"),
            ("r6", "run:r5,clip:zz", "grand-of-private\n"),
        ] {
            s.record(
                &RunRecord {
                    id: id.into(),
                    command: "cat".into(),
                    cwd: "/tmp".into(),
                    started_at_ms: store::now_ms(),
                    exit: ShellExit::default(),
                    stdout: out.into(),
                    stderr: String::new(),
                    output_bytes: out.len() as u64,
                    output_cut: false,
                    provenance: ShellProvenance::Typed,
                    stdin_kind: Some(given.into()),
                    parent_run_id: None,
                },
                s.epoch(),
            )
            .unwrap();
        }
        drop(s);
        assert!(running_in(dir.path()).is_empty(), "the premise: no shell for this folder");

        assert_eq!(forget_output_given(dir.path(), "ab").unwrap(), 4);
        let s = ShellStore::open(dir.path()).unwrap();
        for id in ["r1", "r2", "r5", "r6"] {
            assert_eq!(s.run(id).unwrap().unwrap().stdout, store::HIDDEN_OUTPUT, "{id}");
        }
        assert_eq!(s.run("r3").unwrap().unwrap().stdout, "secret-abc-end\n", "clip:abc is not clip:ab");
        assert_eq!(s.run("r4").unwrap().unwrap().stdout, "from-before-ids\n", "a record with no id is not guessed at");
    }

    /// A run still going when its clip is hidden: the hide marks it, nothing more it prints reaches
    /// the panel, and its record step writes the sentence — the last chance, as `keep_turn` is Ask's.
    /// It prints its second line only once the hide is made (it waits for a file the test writes
    /// after), so that line exists only after the hide.
    #[tokio::test]
    async fn a_run_still_going_when_its_clip_is_hidden_records_and_shows_none_of_its_output() {
        let (shell, dir, clips) = hideable();
        let go = dir.path().join("go");
        let command = format!("cat; while [ ! -e '{}' ]; do sleep 0.05; done; echo after-the-hide", go.display());
        let req = confirmed(&shell, given_clip_request(&command, "ab")).await;
        let (sink, mut rx) = channel();
        let started = shell.start(req, sink).await.unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(15), rx.recv()).await.expect("it printed") {
                Some(ShellEvent::Output(o)) if o.text.contains("secret-ab-end") => break,
                Some(ShellEvent::Exit(e)) => panic!("it ended before the hide: {e:?}"),
                Some(_) => continue,
                None => panic!("no events"),
            }
        }
        assert_eq!(hide(&clips, dir.path(), "ab"), 1, "the live run was not found");
        std::fs::write(&go, b"").unwrap();
        let mut after = Vec::new();
        let exit = loop {
            match tokio::time::timeout(Duration::from_secs(15), rx.recv()).await.expect("it ended") {
                Some(ShellEvent::Exit(e)) => break e,
                Some(event) => after.push(event),
                None => panic!("no exit"),
            }
        };
        assert!(exit.recorded, "{exit:?}");
        let leaked = after.iter().any(|e| match e {
            ShellEvent::Output(o) => o.text.contains("after-the-hide"),
            ShellEvent::Tail(t) => t.text.contains("after-the-hide"),
            _ => false,
        });
        assert!(!leaked, "what it printed after the hide reached the panel: {after:?}");
        assert_eq!(stored(&shell, &started.run_id).stdout, store::HIDDEN_OUTPUT, "the record step kept its output");
        assert_eq!(shell.detail(&started.run_id).unwrap().unwrap().stdout, store::HIDDEN_OUTPUT);
        assert_eq!(shell.text_of(&started.run_id, ShellPart::Stdout).unwrap_err(), ShellError::OutputHidden);
    }

    /// A hide that lands after a run read its clip and before it was listed — its pass finds no such
    /// run — still costs the run its output: the record step asks the clips again, through the runs
    /// piped into it too. Nothing tells the shell here; only the clip is hidden.
    #[tokio::test]
    async fn a_run_whose_clip_was_hidden_before_the_hide_could_find_it_records_none_of_its_output() {
        let (shell, dir, clips) = hideable();
        let go = dir.path().join("go");
        let wait = format!("while [ ! -e '{}' ]; do sleep 0.05; done", go.display());
        let (parent, _) = run_to_end(&shell, given_clip_request("cat", "cd")).await.unwrap();
        let direct = confirmed(&shell, given_clip_request(&format!("cat; {wait}"), "ab")).await;
        let through = confirmed(&shell, piped_from(&format!("cat; {wait}"), &parent.run_id)).await;
        let (sink_a, mut rx_a) = channel();
        let (sink_b, mut rx_b) = channel();
        let a = shell.start(direct, sink_a).await.unwrap();
        let b = shell.start(through, sink_b).await.unwrap();
        lock(&clips.hidden).extend(["ab".to_owned(), "cd".to_owned()]);
        std::fs::write(&go, b"").unwrap();
        assert!(wait_for_exit(&mut rx_a).await.recorded);
        assert!(wait_for_exit(&mut rx_b).await.recorded);
        assert_eq!(stored(&shell, &a.run_id).stdout, store::HIDDEN_OUTPUT, "given the hidden clip on stdin");
        assert_eq!(stored(&shell, &b.run_id).stdout, store::HIDDEN_OUTPUT, "given it through the run before its |");
        assert_eq!(shell.detail(&a.run_id).unwrap().unwrap().stdout, store::HIDDEN_OUTPUT);
        assert_eq!(stored(&shell, &parent.run_id).stdout, "secret-cd-end\n", "the premise: no hide pass ran");
    }

    #[tokio::test]
    async fn hiding_showing_and_hiding_again_reports_no_command_output_newly_removed() {
        // Showing a clip cannot restore shell output erased by its first hide. Counting
        // the attributable run again made the second hide's toast claim fresh removal.
        let (shell, dir, clips) = hideable();
        let (run, _) = run_to_end(&shell, given_clip_request("cat", "ab")).await.unwrap();
        let before = shell.runs_given_clip("ab").unwrap();
        assert_eq!(before.run_ids.len(), 1);
        assert_eq!(before.run_ids.first(), Some(&run.run_id));
        assert_eq!(before.newly_masked, 1);

        assert_eq!(hide(&clips, dir.path(), "ab"), 1);
        lock(&clips.hidden).retain(|id| id != "ab");
        let again = shell.runs_given_clip("ab").unwrap();
        assert_eq!(again.run_ids, [run.run_id]);
        assert_eq!(again.newly_masked, 0);
    }

    /// The hide toast counts first (`shell_runs_given_clip`), and the panel asks after, to clear its
    /// blocks: the runs given the clip, live or recorded, through `|` too — not another clip's, not
    /// one whose output the 30-day purge already took — and the same list once hidden. Asked of a
    /// shell that is off, it still answers (`commands.db` outlives the switch); asked where there is
    /// no `commands.db`, it answers none and makes none.
    #[tokio::test]
    async fn the_runs_a_hide_takes_the_output_of_are_listed_before_and_after_it() {
        let (shell, dir, clips) = hideable();
        let (first, _) = run_to_end(&shell, given_clip_request("cat", "ab")).await.unwrap();
        let (child, _) = run_to_end(&shell, piped_from("cat", &first.run_id)).await.unwrap();
        run_to_end(&shell, given_clip_request("cat", "abc")).await.unwrap();
        let month_ago = store::now_ms() - (store::OUTPUT_DAYS + 1) * 24 * 60 * 60 * 1000;
        let store = shell.store().unwrap();
        let old = RunRecord {
            id: "old".into(),
            command: "cat".into(),
            cwd: "/tmp".into(),
            started_at_ms: month_ago,
            exit: ShellExit::default(),
            stdout: "old\n".into(),
            stderr: String::new(),
            output_bytes: 4,
            output_cut: false,
            provenance: ShellProvenance::Typed,
            stdin_kind: Some("clip:ab".into()),
            parent_run_id: None,
        };
        store.record(&old, store.epoch()).unwrap();
        store.purge(store::now_ms()).unwrap();
        let mut want = vec![first.run_id.clone(), child.run_id.clone()];
        want.sort();
        let listed = |s: &Shell| {
            let mut ids = s.runs_given_clip("ab").unwrap().run_ids;
            ids.sort();
            ids
        };
        assert_eq!(listed(&shell), want);
        lock(&shell.live).remove(&child.run_id);
        assert_eq!(listed(&shell), want, "out of memory, from commands.db");
        hide(&clips, dir.path(), "ab");
        assert_eq!(listed(&shell), want, "after the hide, for the panel");
        shell.deps.settings.set(KEY_ENABLED, serde_json::json!(false)).unwrap();
        assert_eq!(listed(&shell), want, "with the shell off");

        let (never, empty, _, _) = shell_with(true, false);
        assert!(never.runs_given_clip("ab").unwrap().run_ids.is_empty());
        assert!(!empty.path().join(store::FILE_NAME).exists(), "asking made commands.db");
    }

    /// The walk forward from a clip: exact tokens, every run once however the pipes join — a loop
    /// in a damaged history ends — and a token with no id is no match.
    #[test]
    fn a_hide_follows_pipes_forward_once_each_and_matches_the_clip_exactly() {
        let run = |id: &str, given: &[&str]| (id.to_owned(), given.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>());
        let runs = [
            run("a", &["clip:ab"]),
            run("b", &["run:a", "clip:zz"]),
            run("c", &["run:b", "run:a"]),
            run("d", &["clip:abc"]),
            run("e", &["clip"]),
            run("f", &["run:d"]),
            run("x", &["run:y", "clip:ab"]),
            run("y", &["run:x"]),
        ];
        let mut reached = given_clip("ab", &runs);
        reached.sort_unstable();
        assert_eq!(reached, ["a", "b", "c", "x", "y"]);
        assert!(given_clip("a", &runs).is_empty(), "clip:a matched clip:ab");
        assert_eq!(given_clip("abc", &runs), ["d", "f"]);
    }

    /// A run given a clip Ask never reads records its private kind first, then what it was given by
    /// id — so it is still never asked about, and a hide of that clip still finds it.
    #[tokio::test]
    async fn a_private_run_names_what_it_was_given_after_its_kind() {
        let (shell, _dir, _, _) = shell(true);
        let (first, _) = run_to_end(&shell, given_clip_request("cat", "private")).await.unwrap();
        let (second, _) = run_to_end(&shell, piped_from("cat", &first.run_id)).await.unwrap();
        assert_eq!(stored(&shell, &first.run_id).summary.stdin_kind.as_deref(), Some("privateClip,clip:private"));
        let expected = format!("privateRun,run:{}", first.run_id);
        assert_eq!(stored(&shell, &second.run_id).summary.stdin_kind.as_deref(), Some(expected.as_str()));
        lock(&shell.live).clear();
        assert_eq!(shell.ask_context(&first.run_id).unwrap_err(), ShellError::KeptFromAi);
        assert_eq!(shell.ask_context(&second.run_id).unwrap_err(), ShellError::KeptFromAi);
        let mut found = shell.runs_given_clip("private").unwrap().run_ids;
        found.sort();
        let mut want = vec![first.run_id.clone(), second.run_id.clone()];
        want.sort();
        assert_eq!(found, want);
    }

    #[test]
    fn expansion_tokens_keep_unicode_and_argument_boundaries_exact() {
        // FIX replaced the process-wide text digest with a token bound to the exact argument vector.
        // Keep HUNT-b's Unicode and boundary claim at the behavior that now carries it: no distinct
        // vector may redeem another fill's token, even when only normalization or a separator differs.
        let (shell, _dir, _, _) = shell(true);
        let samples = [
            vec!["café"],
            vec!["cafe\u{301}"],
            vec!["İstanbul"],
            vec!["istanbul"],
            vec!["👨\u{200d}👩\u{200d}👧\u{200d}👦"],
            vec!["👨👩👧👦"],
            vec!["ab"],
            vec!["a\u{0}b"],
            vec!["a b"],
            vec!["a", "b"],
        ];
        for (left_index, left) in samples.iter().enumerate() {
            let args = left.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>();
            let token = shell.remember_expansion(args.clone(), Vec::new(), false);
            assert!(shell.expansion(Some(&token), &args).is_ok(), "the same arguments changed");
            for right in &samples[left_index + 1..] {
                let other = right.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>();
                assert!(
                    matches!(shell.expansion(Some(&token), &other), Err(ShellError::Changed)),
                    "{left:?} and {right:?} were conflated"
                );
            }
        }
    }
}
