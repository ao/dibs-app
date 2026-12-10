//! Handing a command to the user's terminal — ⌘T, and the only way an interactive command runs.
//!
//! Dibs gives every child `/dev/null` for stdin and never handles a password (safety rule 5), so
//! `sudo`, `ssh`, an editor, a pager or a REPL is opened in a terminal instead, in the same folder:
//!
//! - **iTerm2**: a new window, `cd` run, and the command *typed without Return* — the user reads
//!   it in the terminal and presses ↵ there.
//! - **Terminal.app**: `do script`, which runs it in a new window.
//! - **Ghostty**: a new window with `-e`, the command then the user's shell, so the window stays.
//!   Found and opened by its bundle id (`open -nb`), never by a name another app could have.
//!
//! **One line only** ([`handoff`] refuses more). Terminal.app and iTerm2 read what they are sent
//! as typed input, so a second line would run the moment it arrived — before the user read it,
//! and past the second ↵ the first line got.
//!
//! Each is a fixed program (`osascript` or `open`) with the command passed as an **argument**, never
//! spliced into AppleScript source: `on run argv` reads it as data, so a quote in the command
//! cannot end the script's string and run AppleScript of its own. The shell side is quoted with
//! [`sh_quote`]. Terminal.app and iTerm2 need Automation permission, which macOS asks for the first
//! time — only when the user presses ⌘T.

use std::ffi::OsString;
use std::path::Path;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShellTerminal {
    ITerm2,
    Terminal,
    Ghostty,
}

impl ShellTerminal {
    pub fn name(self) -> &'static str {
        match self {
            Self::ITerm2 => "iTerm2",
            Self::Terminal => "Terminal",
            Self::Ghostty => "Ghostty",
        }
    }

    pub fn bundle(self) -> &'static str {
        match self {
            Self::ITerm2 => "com.googlecode.iterm2",
            Self::Terminal => "com.apple.Terminal",
            Self::Ghostty => "com.mitchellh.ghostty",
        }
    }

}

/// Which terminal: the one the user came from, if it is one of the three; else iTerm2, then
/// Ghostty, if installed; else Terminal, which every Mac has.
pub fn choose(frontmost: Option<&str>, installed: impl Fn(ShellTerminal) -> bool) -> ShellTerminal {
    let all = [ShellTerminal::ITerm2, ShellTerminal::Ghostty, ShellTerminal::Terminal];
    if let Some(front) = frontmost {
        if let Some(t) = all.iter().find(|t| t.bundle() == front) {
            return *t;
        }
    }
    all.into_iter().find(|t| *t != ShellTerminal::Terminal && installed(*t)).unwrap_or(ShellTerminal::Terminal)
}

/// `s` as one shell word: single-quoted, with each `'` written `'\''`.
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+=:@%,".contains(c)) {
        return s.to_owned();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A program and its arguments that open `command` in `terminal`, in `cwd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handoff {
    pub program: OsString,
    pub args: Vec<OsString>,
}

/// Refused for a command of more than one line — see the module's "One line only".
pub fn handoff(terminal: ShellTerminal, command: &str, cwd: &Path, shell: &Path) -> Result<Handoff, String> {
    if command.contains(['\n', '\r']) || command.chars().any(|c| matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}')) {
        return Err("A command of more than one line can't go to a terminal: it would run each line as it arrived.".into());
    }
    let cd = format!("cd {}", sh_quote(&cwd.to_string_lossy()));
    Ok(match terminal {
        ShellTerminal::ITerm2 => Handoff {
            program: "/usr/bin/osascript".into(),
            args: [
                "-e", "on run argv",
                "-e", "tell application id \"com.googlecode.iterm2\"",
                "-e", "activate",
                "-e", "set w to (create window with default profile)",
                "-e", "tell current session of w",
                "-e", "write text (item 1 of argv)",
                "-e", "write text (item 2 of argv) newline no",
                "-e", "end tell",
                "-e", "end tell",
                "-e", "end run",
            ]
            .iter()
            .map(OsString::from)
            .chain([OsString::from(cd), OsString::from(command)])
            .collect(),
        },
        ShellTerminal::Terminal => Handoff {
            program: "/usr/bin/osascript".into(),
            args: [
                "-e", "on run argv",
                "-e", "tell application id \"com.apple.Terminal\"",
                "-e", "activate",
                "-e", "do script (item 1 of argv)",
                "-e", "end tell",
                "-e", "end run",
            ]
            .iter()
            .map(OsString::from)
            .chain([OsString::from(format!("{cd} && {command}"))])
            .collect(),
        },
        ShellTerminal::Ghostty => {
            // Read by a POSIX shell, as it was classified; then the user's own shell in its place,
            // so the window stays open after it. A newline, not `;`: a command ending in a `#`
            // comment or a `&` would swallow or break a `;`-joined `exec`.
            let posix = super::env::posix_shell(shell);
            let script = format!("{command}\nexec {} -l", sh_quote(&shell.to_string_lossy()));
            Handoff {
                program: "/usr/bin/open".into(),
                args: vec![
                    "-nb".into(),
                    ShellTerminal::Ghostty.bundle().into(),
                    "--args".into(),
                    format!("--working-directory={}", cwd.to_string_lossy()).into(),
                    "-e".into(),
                    posix.into_os_string(),
                    "-l".into(),
                    "-c".into(),
                    script.into(),
                ],
            }
        }
    })
}

/// Starts a [`Handoff`]. A trait so the choice and the arguments are tested without a terminal
/// opening.
pub trait Launcher: Send + Sync {
    fn launch(&self, handoff: &Handoff) -> Result<(), String>;
}

/// Spawns the handoff's program and reaps it on a thread of its own, so even a helper that exits
/// at once never lingers as a zombie.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemLauncher;

impl Launcher for SystemLauncher {
    fn launch(&self, handoff: &Handoff) -> Result<(), String> {
        let mut child = std::process::Command::new(&handoff.program)
            .args(&handoff.args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("could not open the terminal: {e}"))?;
        std::thread::Builder::new()
            .name("dibs-terminal-handoff".into())
            .spawn(move || {
                let _ = child.wait();
            })
            .map(|_| ())
            .map_err(|e| format!("could not wait on the terminal: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_terminal_the_user_came_from_is_the_one_used() {
        assert_eq!(choose(Some("com.apple.Terminal"), |_| true), ShellTerminal::Terminal);
        assert_eq!(choose(Some("com.mitchellh.ghostty"), |_| false), ShellTerminal::Ghostty);
    }

    #[test]
    fn otherwise_iterm2_then_ghostty_then_terminal() {
        assert_eq!(choose(Some("com.apple.Safari"), |_| true), ShellTerminal::ITerm2);
        assert_eq!(choose(None, |t| t == ShellTerminal::Ghostty), ShellTerminal::Ghostty);
        assert_eq!(choose(None, |_| false), ShellTerminal::Terminal);
    }

    #[test]
    fn a_word_is_quoted_so_the_shell_reads_it_back_exactly() {
        assert_eq!(sh_quote("/Users/me/src"), "/Users/me/src");
        assert_eq!(sh_quote("my folder"), "'my folder'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("$(rm -rf x)"), "'$(rm -rf x)'");
    }

    #[test]
    fn the_command_reaches_applescript_as_an_argument_never_as_source() {
        // A quote in the command must not be able to end an AppleScript string: it is passed as
        // `argv`, and no `-e` line contains it.
        let nasty = "echo \" & do shell script \"rm -rf ~\" & \"";
        for terminal in [ShellTerminal::ITerm2, ShellTerminal::Terminal] {
            let h = handoff(terminal, nasty, Path::new("/tmp/x y"), Path::new("/bin/zsh")).unwrap();
            assert_eq!(h.program, "/usr/bin/osascript");
            let script_lines: Vec<&OsString> = h.args.iter().skip(1).step_by(2).take_while(|a| *a != "end run").collect();
            assert!(script_lines.iter().all(|l| !l.to_string_lossy().contains("rm -rf")), "{h:?}");
            assert!(h.args.last().unwrap().to_string_lossy().contains(nasty), "{h:?}");
        }
    }

    #[test]
    fn iterm2_types_the_command_without_pressing_return() {
        let h = handoff(ShellTerminal::ITerm2, "ssh host", Path::new("/tmp"), Path::new("/bin/zsh")).unwrap();
        assert!(h.args.iter().any(|a| a == "write text (item 2 of argv) newline no"));
        assert_eq!(h.args[h.args.len() - 2], "cd /tmp");
        assert_eq!(h.args[h.args.len() - 1], "ssh host");
    }

    #[test]
    fn terminal_app_runs_it_in_the_folder() {
        let h = handoff(ShellTerminal::Terminal, "vim notes.txt", Path::new("/Users/me/my notes"), Path::new("/bin/zsh")).unwrap();
        assert_eq!(h.args.last().unwrap(), "cd '/Users/me/my notes' && vim notes.txt");
    }

    #[test]
    fn ghostty_runs_the_command_then_keeps_a_shell() {
        let h = handoff(ShellTerminal::Ghostty, "htop", Path::new("/tmp"), Path::new("/bin/zsh")).unwrap();
        assert_eq!(h.program, "/usr/bin/open");
        assert_eq!(h.args[..2], [OsString::from("-nb"), OsString::from("com.mitchellh.ghostty")], "found by its bundle id, not its name");
        assert!(h.args.iter().any(|a| a == "--working-directory=/tmp"));
        assert_eq!(h.args.last().unwrap(), "htop\nexec /bin/zsh -l");
        let commented = handoff(ShellTerminal::Ghostty, "ls # list", Path::new("/tmp"), Path::new("/bin/zsh")).unwrap();
        assert!(commented.args.last().unwrap().to_string_lossy().ends_with("\nexec /bin/zsh -l"));
        // A fish user's command is still read by a POSIX shell, then fish takes the window.
        let fish = handoff(ShellTerminal::Ghostty, "ls", Path::new("/tmp"), Path::new("/opt/homebrew/bin/fish")).unwrap();
        assert!(fish.args.iter().any(|a| a == "/bin/zsh"), "{fish:?}");
        assert!(fish.args.last().unwrap().to_string_lossy().ends_with("exec /opt/homebrew/bin/fish -l"));
    }

    #[test]
    fn a_command_of_more_than_one_line_never_goes_to_a_terminal() {
        for terminal in [ShellTerminal::ITerm2, ShellTerminal::Terminal, ShellTerminal::Ghostty] {
            for text in ["echo a\nrm -rf ~", "echo a\rrm x", "echo a\u{2028}rm x"] {
                assert!(handoff(terminal, text, Path::new("/tmp"), Path::new("/bin/zsh")).is_err(), "{terminal:?} {text:?}");
            }
        }
    }
}
