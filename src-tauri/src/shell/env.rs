//! The environment a command runs in: the user's login shell's, captured once — and nothing of
//! Dibs's.
//!
//! ## Why capture it
//!
//! A Mac app is started by launchd with `PATH=/usr/bin:/bin:/usr/sbin:/sbin` and little else, so
//! `!brew`, `!node` or `!kubectl` would all be "command not found" if a command inherited it. The
//! user's shell builds the real environment in `~/.zprofile` and `~/.zshrc` (Homebrew's
//! `shellenv`, nvm, pyenv, asdf, `PATH` edits). So Dibs asks that shell, once, to print its
//! environment: `$SHELL -l -i -c 'printf <marker>; env -0'`, stdin `/dev/null`, ten seconds at
//! most — the way VS Code resolves a shell environment for the same reason.
//!
//! - **`-l -i`**: login *and* interactive, so both `.zprofile` and `.zshrc` run — most `PATH`
//!   edits live in the second.
//! - **The marker** separates what the rc files print (a motd, `fortune`, a warning) from the
//!   environment that follows it, and **`env -0`** separates variables with NULs, so a value with a
//!   newline in it survives.
//! - **`ZSH_TMUX_AUTOSTART=false`**: oh-my-zsh's tmux plugin otherwise starts tmux in an
//!   interactive shell and never returns.
//! - **The capture's own environment is the minimal one** ([`base_env`]), not Dibs's, so the
//!   result is the user's shell's and not a copy of whatever launched Dibs.
//!
//! When that fails — a shell that hangs, prints nothing, or is not there — [`fallback`] builds one
//! from `path_helper -s` (the system's `/etc/paths`) and `/opt/homebrew/bin`, and says so.
//!
//! ## What a child gets (safety rule 7)
//!
//! [`child_env`]: the captured variables, minus the ones that describe a terminal Dibs is not or
//! belong to Dibs ([`DROP`], [`DROP_PREFIXES`]), plus [`OVERLAY`] — `PAGER=cat` and friends,
//! which make a program that would wait on a terminal print and exit instead. The runner clears
//! the environment before applying it (`run.rs`), so **nothing of Dibs's own process reaches a
//! command**: not a provider key, not the AWS profile Bedrock was configured with, not
//! `DIBS_*`. A test sets them in this process and reads `env` in the child.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Printed before `env -0`. Long and unlikely, so a `.zshrc` that echoes a short token cannot be
/// mistaken for the start of the environment.
pub const MARKER: &str = "__DIBS_LOGIN_ENV_9c41__";

/// How long a login shell may take to start before the fallback is used.
pub const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);

/// Variables that describe a terminal or a shell session the child is not in.
pub const DROP: &[&str] = &[
    "SHLVL",
    "_",
    "PWD",
    "OLDPWD",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "TERM_SESSION_ID",
    "ITERM_SESSION_ID",
    "ITERM_PROFILE",
    "LC_TERMINAL",
    "LC_TERMINAL_VERSION",
    "COLORTERM",
    "TMUX",
    "TMUX_PANE",
    "STY",
    "WINDOW",
    "COLUMNS",
    "LINES",
    "PS1",
    "PS2",
    "PROMPT",
    "RPROMPT",
    "ZDOTDIR_SAVED",
    "SSH_TTY",
    "SSH_CONNECTION",
    "SSH_CLIENT",
    "GHOSTTY_RESOURCES_DIR",
    "GHOSTTY_BIN_DIR",
    "GHOSTTY_SHELL_FEATURES",
    "KITTY_WINDOW_ID",
    "WEZTERM_PANE",
    "ALACRITTY_WINDOW_ID",
    "VSCODE_INJECTION",
    "__CFBundleIdentifier",
    "XPC_SERVICE_NAME",
    "XPC_FLAGS",
];

/// Prefixes of variables that are Dibs's (or its webview's), never a command's.
/// `DIBS_` is the product's own variables (`DIBS_PANIC_ON_START`, `DIBS_TEST_DATALESS_FILE`), which
/// are no command's.
pub const DROP_PREFIXES: &[&str] = &["DIBS_", "TAURI_", "__CF", "WEBKIT_", "RUST_LOG", "RUST_BACKTRACE"];

/// What every command gets on top of the captured environment, and why each one:
///
/// - `PAGER`, `GIT_PAGER`, `MANPAGER` = `cat`: `git log` and `man` print rather than wait in `less`.
/// - `GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`: git fails rather than ask for a password
///   on a terminal there is not (safety rule 5 — Dibs never handles one).
/// - `SSH_ASKPASS_REQUIRE=never`: ssh under git fails rather than putting up an askpass dialog.
/// - `TERM=dumb`, `NO_COLOR=1`, `CLICOLOR=0`: fewer escape sequences to strip.
/// - `HOMEBREW_NO_ENV_HINTS=1`: no hint paragraphs in the output that is pasted.
/// - `ZSH_TMUX_AUTOSTART=false`: with "Load aliases" a command runs in `zsh -i`, whose `.zshrc`
///   would otherwise start tmux under oh-my-zsh's plugin and never return — the capture's guard,
///   kept for every run.
pub const OVERLAY: &[(&str, &str)] = &[
    ("ZSH_TMUX_AUTOSTART", "false"),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("MANPAGER", "cat"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GCM_INTERACTIVE", "never"),
    ("SSH_ASKPASS_REQUIRE", "never"),
    ("TERM", "dumb"),
    ("NO_COLOR", "1"),
    ("CLICOLOR", "0"),
    ("HOMEBREW_NO_ENV_HINTS", "1"),
];

/// How the environment was obtained, for Settings and the `!` scope's footer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShellEnvSource {
    /// From the login shell, as intended.
    LoginShell,
    /// The login shell did not answer; `path_helper` and Homebrew's folder instead.
    Fallback { reason: String },
}

/// A captured environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginEnv {
    pub vars: BTreeMap<OsString, OsString>,
    pub source: ShellEnvSource,
    pub shell: PathBuf,
    /// Milliseconds since the epoch.
    pub captured_at_ms: u64,
}

impl LoginEnv {
    pub fn get(&self, key: &str) -> Option<&OsStr> {
        self.vars.get(OsStr::new(key)).map(OsString::as_os_str)
    }
}

/// The variables the capture process itself starts with — what launchd would give a login, and
/// nothing of Dibs's.
pub fn base_env(identity: &Identity) -> Vec<(OsString, OsString)> {
    let mut env = vec![
        (OsString::from("HOME"), identity.home.clone().into_os_string()),
        (OsString::from("USER"), OsString::from(&identity.user)),
        (OsString::from("LOGNAME"), OsString::from(&identity.user)),
        (OsString::from("SHELL"), identity.shell.clone().into_os_string()),
        (OsString::from("PATH"), OsString::from("/usr/bin:/bin:/usr/sbin:/sbin")),
        (OsString::from("TERM"), OsString::from("dumb")),
        (OsString::from("ZSH_TMUX_AUTOSTART"), OsString::from("false")),
    ];
    if let Some(tmp) = &identity.tmpdir {
        env.push((OsString::from("TMPDIR"), tmp.clone().into_os_string()));
    }
    if let Some(lang) = &identity.lang {
        env.push((OsString::from("LANG"), OsString::from(lang)));
    }
    // Before the rc files run, so one that points at another agent (1Password's) still wins.
    if let Some(sock) = &identity.ssh_auth_sock {
        env.push((OsString::from("SSH_AUTH_SOCK"), sock.clone()));
    }
    env
}

/// Who the user is, for [`base_env`] — read once from this process's own environment and the
/// password database, never from anything a command could have set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub home: PathBuf,
    pub user: String,
    pub shell: PathBuf,
    pub tmpdir: Option<PathBuf>,
    pub lang: Option<String>,
    /// The ssh agent launchd gave this login (`SSH_AUTH_SOCK`), handed on so `git push` over ssh
    /// works from a command — a socket path, not a secret; the agent asks before it signs.
    pub ssh_auth_sock: Option<OsString>,
}

impl Identity {
    /// This user. `$SHELL` when it names an absolute path that exists, else the password
    /// database's shell, else `/bin/zsh` — macOS's default since Catalina.
    pub fn current() -> Self {
        let from_env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        let (pw_home, pw_shell, pw_user) = password_entry();
        let home = from_env("HOME").map(PathBuf::from).or(pw_home).unwrap_or_else(|| PathBuf::from("/"));
        let user = from_env("USER")
            .and_then(|u| u.into_string().ok())
            .or(pw_user)
            .unwrap_or_default();
        let shell = from_env("SHELL")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.exists())
            .or(pw_shell.filter(|p| p.is_absolute() && p.exists()))
            .unwrap_or_else(|| PathBuf::from("/bin/zsh"));
        Self {
            home,
            user,
            shell,
            tmpdir: from_env("TMPDIR").map(PathBuf::from),
            lang: from_env("LANG").and_then(|l| l.into_string().ok()),
            ssh_auth_sock: from_env("SSH_AUTH_SOCK"),
        }
    }
}

/// `getpwuid_r` for this user: home, shell, name.
fn password_entry() -> (Option<PathBuf>, Option<PathBuf>, Option<String>) {
    let mut buf = vec![0u8; 4096];
    // SAFETY: an all-zero `passwd` is a valid value for `getpwuid_r` to overwrite.
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: `buf` outlives every pointer `getpwuid_r` writes into `pwd`, and its length is what
    // is passed.
    let rc = unsafe {
        libc::getpwuid_r(libc::getuid(), &mut pwd, buf.as_mut_ptr().cast(), buf.len(), &mut result)
    };
    if rc != 0 || result.is_null() {
        return (None, None, None);
    }
    let read = |ptr: *const libc::c_char| -> Option<OsString> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `getpwuid_r` succeeded, so its string fields are NUL-terminated inside `buf`.
        let bytes = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_bytes();
        (!bytes.is_empty()).then(|| OsString::from_vec(bytes.to_vec()))
    };
    (
        read(pwd.pw_dir).map(PathBuf::from),
        read(pwd.pw_shell).map(PathBuf::from),
        read(pwd.pw_name).and_then(|n| n.into_string().ok()),
    )
}

/// The command that prints a login shell's environment: `shell -l -i -c 'printf MARKER; env -0'`.
pub fn capture_argv(shell: &Path) -> Vec<OsString> {
    vec![
        shell.as_os_str().to_owned(),
        OsString::from("-l"),
        OsString::from("-i"),
        OsString::from("-c"),
        OsString::from(format!("printf '%s' '{MARKER}'; /usr/bin/env -0")),
    ]
}

/// The environment in a capture's stdout: the NUL-separated `KEY=value` pairs after the **last**
/// marker. `None` when there is no marker — the shell died before it got that far.
pub fn parse_env_output(stdout: &[u8]) -> Option<BTreeMap<OsString, OsString>> {
    let marker = MARKER.as_bytes();
    let at = stdout.windows(marker.len()).rposition(|w| w == marker)?;
    let body = &stdout[at + marker.len()..];
    let mut vars = BTreeMap::new();
    for entry in body.split(|b| *b == 0) {
        if entry.is_empty() {
            continue;
        }
        let Some(eq) = entry.iter().position(|b| *b == b'=') else {
            continue;
        };
        if eq == 0 {
            continue;
        }
        vars.insert(OsString::from_vec(entry[..eq].to_vec()), OsString::from_vec(entry[eq + 1..].to_vec()));
    }
    (!vars.is_empty()).then_some(vars)
}

/// `PATH` from `path_helper -s`'s output, `PATH="/usr/local/bin:…"; export PATH;`.
pub fn parse_path_helper(stdout: &str) -> Option<String> {
    let start = stdout.find("PATH=\"")? + "PATH=\"".len();
    let end = stdout[start..].find('"')? + start;
    let path = &stdout[start..end];
    (!path.is_empty()).then(|| path.to_owned())
}

/// An environment built without the shell: [`base_env`], `PATH` from `path_helper`, and
/// Homebrew's folders in front when they exist.
pub fn fallback(identity: &Identity, path_helper: Option<String>, reason: String, now_ms: u64) -> LoginEnv {
    let mut vars: BTreeMap<OsString, OsString> = base_env(identity).into_iter().collect();
    vars.remove(OsStr::new("ZSH_TMUX_AUTOSTART"));
    let mut path: Vec<String> = Vec::new();
    for brew in ["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"] {
        if Path::new(brew).is_dir() {
            path.push(brew.to_owned());
        }
    }
    let system = path_helper.unwrap_or_else(|| "/usr/bin:/bin:/usr/sbin:/sbin".to_owned());
    for part in system.split(':') {
        if !part.is_empty() && !path.iter().any(|p| p == part) {
            path.push(part.to_owned());
        }
    }
    vars.insert(OsString::from("PATH"), OsString::from(path.join(":")));
    LoginEnv {
        vars,
        source: ShellEnvSource::Fallback { reason },
        shell: identity.shell.clone(),
        captured_at_ms: now_ms,
    }
}

/// Whether a captured variable is kept for a child.
pub fn keeps(name: &OsStr) -> bool {
    let bytes = name.as_bytes();
    let Ok(name) = std::str::from_utf8(bytes) else {
        return false;
    };
    !DROP.contains(&name) && !DROP_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Shells whose `-c` reads the POSIX syntax the classifier reads, a command is checked in, and
/// `$1` placeholders are written for.
const POSIX_SHELLS: &[&str] = &["zsh", "bash", "sh", "dash", "ksh", "mksh", "ash", "yash"];

/// The shell a command runs in: the login shell when it reads POSIX syntax, else `/bin/zsh`. A
/// fish, nu or xonsh user's `!cmd` would otherwise be read by a different grammar from the one
/// it was classified in — `fish -c 'a; b'` is fine, but quoting, `$(…)` and `&&` are not the same.
pub fn posix_shell(login: &Path) -> PathBuf {
    let name = login.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if POSIX_SHELLS.contains(&name) {
        login.to_path_buf()
    } else {
        PathBuf::from("/bin/zsh")
    }
}

/// The complete environment of a command run in `cwd` — the runner clears the child's environment
/// and applies exactly this.
pub fn child_env(login: &LoginEnv, cwd: &Path) -> Vec<(OsString, OsString)> {
    let mut vars: BTreeMap<OsString, OsString> = login
        .vars
        .iter()
        .filter(|(k, _)| keeps(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (k, v) in OVERLAY {
        vars.insert(OsString::from(k), OsString::from(v));
    }
    vars.insert(OsString::from("PWD"), cwd.as_os_str().to_owned());
    vars.entry(OsString::from("SHELL")).or_insert_with(|| login.shell.clone().into_os_string());
    vars.into_iter().collect()
}

/// Capture the login shell's environment, or the fallback when it will not give one.
pub async fn capture(identity: &Identity, timeout: Duration, now_ms: u64) -> LoginEnv {
    match capture_from_shell(identity, timeout).await {
        Ok(vars) => LoginEnv {
            vars,
            source: ShellEnvSource::LoginShell,
            shell: identity.shell.clone(),
            captured_at_ms: now_ms,
        },
        Err(reason) => {
            tracing::warn!("shell: the login shell's environment could not be read ({reason}); using path_helper");
            let helper = path_helper(identity).await;
            fallback(identity, helper, reason, now_ms)
        }
    }
}

async fn capture_from_shell(identity: &Identity, timeout: Duration) -> Result<BTreeMap<OsString, OsString>, String> {
    let argv = capture_argv(&identity.shell);
    let spec = super::run::RunSpec {
        program: super::run::Program::Argv(argv),
        cwd: identity.home.clone(),
        stdin: super::run::Stdin::Null,
        env: base_env(identity),
        timeout: Some(timeout),
        head_cap: 4 * 1024 * 1024,
        tail_cap: 0,
        strip: false,
        keep_background: false,
    };
    let result = super::run::run(spec, super::run::Control::new(), |_| {})
        .await
        .map_err(|e| format!("{} would not start: {e}", identity.shell.display()))?;
    if result.exit.timed_out {
        return Err(format!("{} took more than {} s to start", identity.shell.display(), timeout.as_secs()));
    }
    parse_env_output(&result.stdout_bytes()).ok_or_else(|| {
        format!(
            "{} exited {} without printing its environment",
            identity.shell.display(),
            result.exit.describe()
        )
    })
}

async fn path_helper(identity: &Identity) -> Option<String> {
    let helper = Path::new("/usr/libexec/path_helper");
    if !helper.exists() {
        return None;
    }
    let spec = super::run::RunSpec {
        program: super::run::Program::Argv(vec![helper.as_os_str().to_owned(), OsString::from("-s")]),
        cwd: identity.home.clone(),
        stdin: super::run::Stdin::Null,
        env: base_env(identity),
        timeout: Some(Duration::from_secs(3)),
        head_cap: 64 * 1024,
        tail_cap: 0,
        strip: false,
        keep_background: false,
    };
    let result = super::run::run(spec, super::run::Control::new(), |_| {}).await.ok()?;
    parse_path_helper(&String::from_utf8_lossy(&result.stdout_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(shell: &str) -> Identity {
        Identity {
            home: std::env::temp_dir(),
            user: "tester".into(),
            shell: PathBuf::from(shell),
            tmpdir: None,
            lang: Some("en_GB.UTF-8".into()),
            ssh_auth_sock: Some("/private/tmp/com.apple.launchd.x/Listeners".into()),
        }
    }

    #[test]
    fn a_command_is_read_by_a_posix_shell_whatever_the_login_shell_is() {
        assert_eq!(posix_shell(Path::new("/bin/zsh")), PathBuf::from("/bin/zsh"));
        assert_eq!(posix_shell(Path::new("/opt/homebrew/bin/bash")), PathBuf::from("/opt/homebrew/bin/bash"));
        for other in ["/opt/homebrew/bin/fish", "/usr/local/bin/nu", "/opt/homebrew/bin/xonsh", "/bin/tcsh", "/bin/csh"] {
            assert_eq!(posix_shell(Path::new(other)), PathBuf::from("/bin/zsh"), "{other}");
        }
    }

    #[test]
    fn the_ssh_agent_is_handed_on_and_tmux_does_not_autostart_under_load_aliases() {
        let id = identity("/bin/zsh");
        let base: BTreeMap<OsString, OsString> = base_env(&id).into_iter().collect();
        assert_eq!(base.get(OsStr::new("SSH_AUTH_SOCK")).unwrap(), "/private/tmp/com.apple.launchd.x/Listeners");
        let login = fallback(&id, None, "test".into(), 0);
        let child: BTreeMap<OsString, OsString> = child_env(&login, Path::new("/tmp")).into_iter().collect();
        assert_eq!(child.get(OsStr::new("SSH_AUTH_SOCK")).unwrap(), "/private/tmp/com.apple.launchd.x/Listeners");
        assert_eq!(child.get(OsStr::new("ZSH_TMUX_AUTOSTART")).unwrap(), "false", "`zsh -i -c` would start tmux");
    }

    #[test]
    fn the_environment_is_read_after_the_last_marker_whatever_the_rc_files_printed() {
        // A `.zshrc` that prints a motd, and one that echoes something marker-shaped first.
        let mut out = b"Welcome!\nlast login: today\n".to_vec();
        out.extend_from_slice(MARKER.as_bytes());
        out.extend_from_slice(b"FAKE=1\0");
        out.extend_from_slice(MARKER.as_bytes());
        out.extend_from_slice(b"PATH=/opt/homebrew/bin:/usr/bin\0MULTI=line one\nline two\0HOME=/Users/me\0");
        let vars = parse_env_output(&out).unwrap();
        assert_eq!(vars.get(OsStr::new("PATH")).unwrap(), "/opt/homebrew/bin:/usr/bin");
        assert_eq!(vars.get(OsStr::new("MULTI")).unwrap(), "line one\nline two");
        assert!(!vars.contains_key(OsStr::new("FAKE")), "a variable before the last marker was kept");
    }

    #[test]
    fn output_without_a_marker_is_no_environment() {
        assert_eq!(parse_env_output(b"zsh: command not found: env\n"), None);
        assert_eq!(parse_env_output(MARKER.as_bytes()), None);
    }

    #[test]
    fn path_helper_output_gives_the_system_path() {
        let out = "PATH=\"/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin\"; export PATH;\n";
        assert_eq!(parse_path_helper(out).as_deref(), Some("/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"));
        assert_eq!(parse_path_helper("nonsense"), None);
    }

    #[test]
    fn the_fallback_says_why_and_keeps_the_system_path() {
        let env = fallback(&identity("/bin/zsh"), Some("/usr/bin:/bin".into()), "timed out".into(), 1);
        assert_eq!(env.source, ShellEnvSource::Fallback { reason: "timed out".into() });
        let path = env.get("PATH").unwrap().to_string_lossy().into_owned();
        assert!(path.ends_with("/usr/bin:/bin"), "{path}");
        assert_eq!(env.get("HOME").unwrap(), std::env::temp_dir().as_os_str());
    }

    #[test]
    fn a_child_gets_the_overlay_and_none_of_a_terminals_variables() {
        let mut vars = BTreeMap::new();
        for (k, v) in [
            ("PATH", "/opt/homebrew/bin:/usr/bin"),
            ("PAGER", "less"),
            ("TAURI_ENV_DEBUG", "1"),
            ("TERM_PROGRAM", "iTerm.app"),
            ("TMUX", "/tmp/tmux"),
            ("SHLVL", "2"),
            ("AWS_PROFILE", "work"),
        ] {
            vars.insert(OsString::from(k), OsString::from(v));
        }
        let login = LoginEnv {
            vars,
            source: ShellEnvSource::LoginShell,
            shell: PathBuf::from("/bin/zsh"),
            captured_at_ms: 0,
        };
        let env: BTreeMap<OsString, OsString> = child_env(&login, Path::new("/tmp/work")).into_iter().collect();
        let get = |k: &str| env.get(OsStr::new(k)).map(|v| v.to_string_lossy().into_owned());
        assert_eq!(get("PAGER").as_deref(), Some("cat"), "the overlay wins over the login shell's PAGER");
        assert_eq!(get("GIT_TERMINAL_PROMPT").as_deref(), Some("0"));
        assert_eq!(get("PWD").as_deref(), Some("/tmp/work"));
        assert_eq!(get("SHELL").as_deref(), Some("/bin/zsh"));
        for gone in ["TAURI_ENV_DEBUG", "TERM_PROGRAM", "TMUX", "SHLVL"] {
            assert_eq!(get(gone), None, "{gone} reached a child");
        }
        // The user's own shell configuration is theirs: an AWS_PROFILE their .zshrc exports is what
        // their terminal has too. What must not leak is Dibs's process environment, which never
        // enters `LoginEnv` at all (`run::tests::a_child_sees_none_of_this_processs_environment`).
        assert_eq!(get("AWS_PROFILE").as_deref(), Some("work"));
    }

    /// Dibs's variables, under the product's name, are dropped. The regression: a prefix list that
    /// misses `DIBS_` lets a `DIBS_*` a developer's `.zshrc` exports reach every `!` command, including one that starts a dev build of Dibs, which
    /// then read a test or probe setting nobody had meant for it.
    #[test]
    fn a_child_gets_none_of_dibss_own_variables() {
        let mut vars = BTreeMap::new();
        for (k, v) in [("PATH", "/usr/bin"), ("DIBS_PANIC_ON_START", "1"), ("DIBS_TEST_DATALESS_FILE", "/tmp/x")] {
            vars.insert(OsString::from(k), OsString::from(v));
        }
        let login = LoginEnv {
            vars,
            source: ShellEnvSource::LoginShell,
            shell: PathBuf::from("/bin/zsh"),
            captured_at_ms: 0,
        };
        let env: BTreeMap<OsString, OsString> = child_env(&login, Path::new("/tmp/work")).into_iter().collect();
        for gone in ["DIBS_PANIC_ON_START", "DIBS_TEST_DATALESS_FILE"] {
            assert!(!env.contains_key(OsStr::new(gone)), "{gone} reached a child");
        }
        assert!(env.contains_key(OsStr::new("PATH")), "the rest of the login environment still does");
    }

    #[test]
    fn the_capture_starts_from_the_minimal_environment_and_asks_for_login_and_interactive() {
        let id = identity("/bin/zsh");
        let base: BTreeMap<OsString, OsString> = base_env(&id).into_iter().collect();
        assert_eq!(base.get(OsStr::new("ZSH_TMUX_AUTOSTART")).unwrap(), "false");
        assert_eq!(base.get(OsStr::new("PATH")).unwrap(), "/usr/bin:/bin:/usr/sbin:/sbin");
        assert!(base.keys().all(|k| !k.to_string_lossy().starts_with("AWS_")));
        let argv = capture_argv(&id.shell);
        assert_eq!(argv[1..3], [OsString::from("-l"), OsString::from("-i")]);
        assert!(argv[4].to_string_lossy().contains(MARKER));
    }

    #[tokio::test]
    async fn a_real_shell_is_captured_with_its_path() {
        // `/bin/sh` exists on macOS and on the Linux builder; `-l -i` is harmless to it.
        let id = identity("/bin/sh");
        let env = capture(&id, CAPTURE_TIMEOUT, 7).await;
        assert_eq!(env.source, ShellEnvSource::LoginShell, "{env:?}");
        assert!(env.get("PATH").is_some());
        assert_eq!(env.captured_at_ms, 7);
    }

    #[tokio::test]
    async fn a_shell_that_does_not_exist_falls_back_and_says_so() {
        let id = identity("/nonexistent/shell");
        let env = capture(&id, Duration::from_secs(2), 0).await;
        assert!(matches!(env.source, ShellEnvSource::Fallback { .. }), "{env:?}");
        assert!(env.get("PATH").is_some());
    }
}
