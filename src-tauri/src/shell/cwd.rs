//! Which folder a command runs in — the working-directory chip.
//!
//! The order, first that answers:
//!
//! 1. **Finder's front window**, when Finder is the app the user came from: they were looking at
//!    a folder, and `!ls` means that one. Asked through AppleScript, so macOS asks for Automation
//!    permission the first time — only then, and only for someone who opened Dibs over Finder.
//! 2. **The frontmost terminal's shell**, when a terminal is the app they came from: its current
//!    folder, read with `proc_pidinfo(PROC_PIDVNODEPATHINFO)` — no permission at all. (libproc's
//!    `pidcwd` wrapper always errors on macOS, so the call is made directly.)
//! 3. **The last folder a command ran in.**
//! 4. **Home.**
//!
//! `!cd path` sets the chip without starting a process ([`parse_cd`]).
//!
//! The judgement is here and pure; the two reads that need the Mac are a [`CwdProbe`], with the
//! real one in `platform/macos/shell.rs` and [`FakeProbe`] for tests.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The two reads that need macOS.
pub trait CwdProbe: Send + Sync {
    /// The bundle id of the app the user is in — the one under Dibs's non-activating panel.
    fn frontmost_bundle(&self) -> Option<String>;
    /// The folder of Finder's front window.
    fn finder_folder(&self) -> Option<PathBuf>;
    /// The current folder of the shell in the frontmost terminal app (`bundle`).
    fn terminal_cwd(&self, bundle: &str) -> Option<PathBuf>;
}

/// Where the folder came from, for the chip's tooltip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShellCwdOrigin {
    Finder,
    Terminal,
    LastUsed,
    Home,
    /// `!cd`, or a re-run in its original folder.
    Chosen,
}

/// The chip. Crosses IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellCwd {
    pub path: String,
    /// `~/src/dibs` — what the chip shows.
    pub display: String,
    pub origin: ShellCwdOrigin,
}

pub const FINDER: &str = "com.apple.finder";

/// Terminal apps whose shell's folder can be read, by bundle id.
pub const TERMINALS: &[&str] = &[
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "net.kovidgoyal.kitty",
    "io.alacritty",
    "org.alacritty",
    "com.github.wez.wezterm",
    "dev.warp.Warp-Stable",
    "co.zeit.hyper",
    "com.raphaelamorim.rio",
];

pub fn is_terminal(bundle: &str) -> bool {
    TERMINALS.contains(&bundle)
}

/// Resolve the chip's folder.
pub fn resolve(probe: &dyn CwdProbe, last_used: Option<&Path>, home: &Path) -> ShellCwd {
    let usable = |p: &Path| p.is_absolute() && p.is_dir();
    let front = probe.frontmost_bundle();
    let found = match front.as_deref() {
        Some(FINDER) => probe.finder_folder().filter(|p| usable(p)).map(|p| (p, ShellCwdOrigin::Finder)),
        Some(bundle) if is_terminal(bundle) => {
            probe.terminal_cwd(bundle).filter(|p| usable(p)).map(|p| (p, ShellCwdOrigin::Terminal))
        }
        _ => None,
    };
    let (path, origin) = found
        .or_else(|| last_used.filter(|p| usable(p)).map(|p| (p.to_path_buf(), ShellCwdOrigin::LastUsed)))
        .unwrap_or_else(|| (home.to_path_buf(), ShellCwdOrigin::Home));
    describe(&path, origin, home)
}

pub fn describe(path: &Path, origin: ShellCwdOrigin, home: &Path) -> ShellCwd {
    ShellCwd {
        path: path.to_string_lossy().into_owned(),
        display: display(path, home),
        origin,
    }
}

/// `~/src/x` for a folder under home, the path otherwise.
pub fn display(path: &Path, home: &Path) -> String {
    if path == home {
        return "~".into();
    }
    match path.strip_prefix(home) {
        Ok(rest) if home != Path::new("/") => format!("~/{}", rest.to_string_lossy()),
        _ => path.to_string_lossy().into_owned(),
    }
}

/// Where `cd arg` from `current` goes: `~` and `~/x` expanded, a relative path joined, `..`
/// resolved lexically, and the result required to be a folder that exists.
pub fn parse_cd(arg: &str, current: &Path, home: &Path) -> Result<PathBuf, String> {
    let arg = arg.trim();
    let arg = arg
        .strip_prefix('"')
        .and_then(|a| a.strip_suffix('"'))
        .or_else(|| arg.strip_prefix('\'').and_then(|a| a.strip_suffix('\'')))
        .unwrap_or(arg);
    let target = if arg.is_empty() || arg == "~" {
        home.to_path_buf()
    } else if let Some(rest) = arg.strip_prefix("~/") {
        home.join(rest)
    } else if arg.starts_with('/') {
        PathBuf::from(arg)
    } else {
        current.join(arg)
    };
    let mut clean = PathBuf::new();
    for part in target.components() {
        match part {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            other => clean.push(other),
        }
    }
    if !clean.is_dir() {
        return Err(format!("{} is not a folder", display(&clean, home)));
    }
    Ok(clean)
}

/// A probe that answers what it is told.
#[derive(Debug, Default, Clone)]
pub struct FakeProbe {
    pub front: Option<String>,
    pub finder: Option<PathBuf>,
    pub terminal: Option<PathBuf>,
}

impl CwdProbe for FakeProbe {
    fn frontmost_bundle(&self) -> Option<String> {
        self.front.clone()
    }
    fn finder_folder(&self) -> Option<PathBuf> {
        self.finder.clone()
    }
    fn terminal_cwd(&self, _bundle: &str) -> Option<PathBuf> {
        self.terminal.clone()
    }
}

/// The probe for a platform with neither Finder nor a terminal to ask.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoProbe;

impl CwdProbe for NoProbe {
    fn frontmost_bundle(&self) -> Option<String> {
        None
    }
    fn finder_folder(&self) -> Option<PathBuf> {
        None
    }
    fn terminal_cwd(&self, _bundle: &str) -> Option<PathBuf> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let finder = home.join("Desktop");
        let term = home.join("src");
        for d in [&home, &finder, &term] {
            std::fs::create_dir_all(d).unwrap();
        }
        (root, home, finder, term)
    }

    #[test]
    fn finder_wins_only_when_finder_is_the_app_the_user_came_from() {
        let (_root, home, finder, term) = dirs();
        let mut probe = FakeProbe { front: Some(FINDER.into()), finder: Some(finder.clone()), terminal: Some(term.clone()) };
        let got = resolve(&probe, None, &home);
        assert_eq!((PathBuf::from(&got.path), got.origin), (finder.clone(), ShellCwdOrigin::Finder));
        // Over Safari, Finder is not asked — no Automation prompt for someone who was not there.
        probe.front = Some("com.apple.Safari".into());
        assert_eq!(resolve(&probe, None, &home).origin, ShellCwdOrigin::Home);
    }

    #[test]
    fn a_terminal_gives_its_shells_folder() {
        let (_root, home, _finder, term) = dirs();
        let probe = FakeProbe { front: Some("com.googlecode.iterm2".into()), finder: None, terminal: Some(term.clone()) };
        let got = resolve(&probe, None, &home);
        assert_eq!(got.origin, ShellCwdOrigin::Terminal);
        assert_eq!(got.display, "~/src");
    }

    #[test]
    fn the_last_folder_then_home_when_nothing_else_answers() {
        let (_root, home, finder, _term) = dirs();
        let probe = FakeProbe { front: Some(FINDER.into()), finder: None, terminal: None };
        let got = resolve(&probe, Some(&finder), &home);
        assert_eq!(got.origin, ShellCwdOrigin::LastUsed);
        let gone = home.join("deleted");
        assert_eq!(resolve(&probe, Some(&gone), &home).origin, ShellCwdOrigin::Home);
        assert_eq!(resolve(&NoProbe, None, &home).display, "~");
    }

    #[test]
    fn a_folder_that_is_not_there_is_never_the_chip() {
        let (_root, home, _f, _t) = dirs();
        let probe = FakeProbe { front: Some(FINDER.into()), finder: Some(PathBuf::from("/nonexistent/x")), terminal: None };
        assert_eq!(resolve(&probe, None, &home).origin, ShellCwdOrigin::Home);
    }

    #[test]
    fn cd_expands_home_joins_relative_paths_and_resolves_dot_dot() {
        let (_root, home, finder, term) = dirs();
        assert_eq!(parse_cd("~", &term, &home).unwrap(), home);
        assert_eq!(parse_cd("", &term, &home).unwrap(), home);
        assert_eq!(parse_cd("~/Desktop", &term, &home).unwrap(), finder);
        assert_eq!(parse_cd("../Desktop", &term, &home).unwrap(), finder);
        assert_eq!(parse_cd("'../Desktop'", &term, &home).unwrap(), finder);
        assert_eq!(parse_cd(finder.to_str().unwrap(), &term, &home).unwrap(), finder);
        let err = parse_cd("nope", &term, &home).unwrap_err();
        assert!(err.contains("not a folder"), "{err}");
    }

    #[test]
    fn the_chip_reads_home_as_a_tilde() {
        let home = Path::new("/Users/me");
        assert_eq!(display(Path::new("/Users/me/src/x"), home), "~/src/x");
        assert_eq!(display(Path::new("/Users/me"), home), "~");
        assert_eq!(display(Path::new("/tmp"), home), "/tmp");
        assert_eq!(display(Path::new("/Users/meadow"), home), "/Users/meadow");
    }
}
