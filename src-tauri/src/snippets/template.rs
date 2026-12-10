//! A snippet's body, read: the text, and the placeholders in it (design §4.4).
//!
//! ## The one rule that decides everything else
//!
//! **Only known placeholder names are special.** `{clipboard}`, `{date}`, `{time}`, `{datetime}` and
//! `{input}` — lowercase, exactly — and nothing else. Every other brace is text and is pasted as
//! written: `{"a": 1}`, `function () { … }`, `{{name}}`, `{Date}`. That is what lets a snippet hold
//! JSON or code or a Mustache template without escaping anything, which is the irritation other
//! tools' users report (Espanso's rules change with the quoting; Raycast's and Alfred's are not
//! written down).
//!
//! ## The grammar
//!
//! ```text
//! token  = "{" name [offset] [":" arg] "}"
//! name   = "clipboard" | "date" | "time" | "datetime" | "input"
//! offset = ("+" | "-") DIGIT+                     ; date and datetime only, at most 3650 days
//! arg    = (any char but "{" "}" CR LF)+          ; at most 64 characters
//! ```
//!
//! - **Escape:** a run of *k* backslashes directly before a token pastes ⌊k/2⌋ of them, and when
//!   *k* is odd the token is pasted as written: `\{date}` is `{date}`, `\\{date}` is `\` and the
//!   date. A backslash anywhere else is a backslash.
//! - **A known name used wrongly is a problem** — `{clipboard:x}`, `{date:%Y}`, `{time+1}` — and a
//!   snippet with one cannot be pasted until it is fixed (`Template::blocked`): pasting half of
//!   what the user wrote would put the wrong text into someone's email.
//! - **Names kept for later** (`cursor`, `snippet`, `uuid`, `selection`, `random`, `argument`) are
//!   pasted as written, with a note that they are not supported yet — so a snippet that uses one
//!   keeps its meaning when it is.
//!
//! Linear and total: a scan that stops at the next brace, so no input is quadratic, and no input
//! panics (the `snippet_template` fuzz target).

use std::ops::Range;

use super::tr35;

/// The most placeholders one snippet may hold.
pub const MAX_TOKENS: usize = 32;
/// The most distinct questions one snippet may ask.
pub const MAX_INPUTS: usize = 8;
/// The longest argument a placeholder takes.
pub const MAX_ARG_CHARS: usize = 64;
/// The longest label an input may have.
pub const MAX_LABEL_CHARS: usize = 40;
/// The longest default an input may have — within `MAX_ARG_CHARS`, which bounds it first.
pub const MAX_OFFSET_DAYS: i64 = 3650;
/// The furthest back `{clipboard:N}` reaches.
pub const MAX_CLIPBOARD_BACK: u8 = 99;

/// The placeholder names that mean something.
const KNOWN: [&str; 5] = ["clipboard", "date", "time", "datetime", "input"];
/// Names kept for a later release: pasted as written, with a note.
pub const RESERVED: [&str; 6] = ["cursor", "snippet", "uuid", "selection", "random", "argument"];

/// What a placeholder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Clipboard,
    Date,
    Time,
    DateTime,
    Input,
}

impl Kind {
    fn of(name: &str) -> Option<Self> {
        Some(match name {
            "clipboard" => Kind::Clipboard,
            "date" => Kind::Date,
            "time" => Kind::Time,
            "datetime" => Kind::DateTime,
            "input" => Kind::Input,
            _ => return None,
        })
    }
}

/// One placeholder, as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placeholder {
    /// `{clipboard}` is 0; `{clipboard:N}` is N clips before it.
    Clipboard { back: u8 },
    /// `{date}`, `{date+N}`, `{date:PATTERN}`. `pattern` is `None` for the setting's.
    Date { days: i64, pattern: Option<String> },
    Time { pattern: Option<String> },
    DateTime { days: i64, pattern: Option<String> },
    /// `{input:Label}` or `{input:Label=default}`. `key` is the label's identity: the same key is
    /// one question.
    Input { label: String, key: String, default: Option<String> },
}

/// A piece of the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    Placeholder(Placeholder),
}

/// How much a problem matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// The snippet cannot be pasted until it is fixed.
    Blocks,
    /// Pasted as written; the editor says why.
    Note,
}

/// Something the editor shows under the body, with where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Byte range in the body.
    pub span: Range<usize>,
    pub severity: Severity,
    pub message: String,
}

/// One question a snippet asks before it is pasted, in the order the body first asks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub label: String,
    pub key: String,
    pub default: Option<String>,
}

/// A body, read. `spans` are where each placeholder sits, for the editor to mark.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Template {
    pub pieces: Vec<Piece>,
    pub problems: Vec<Problem>,
    pub spans: Vec<Range<usize>>,
}

impl Template {
    /// Whether any problem stops the snippet from being pasted.
    pub fn blocked(&self) -> bool {
        self.problems.iter().any(|p| p.severity == Severity::Blocks)
    }

    /// The questions, distinct by key, in the order the body first asks them.
    pub fn inputs(&self) -> Vec<Input> {
        let mut out: Vec<Input> = Vec::new();
        for piece in &self.pieces {
            if let Piece::Placeholder(Placeholder::Input { label, key, default }) = piece {
                match out.iter_mut().find(|i| &i.key == key) {
                    // A later spelling may carry the default the first did not.
                    Some(seen) if seen.default.is_none() => seen.default = default.clone(),
                    Some(_) => {}
                    None => out.push(Input { label: label.clone(), key: key.clone(), default: default.clone() }),
                }
            }
        }
        out
    }

    /// The body's text with no placeholder filled — what a template with none of them pastes.
    pub fn is_plain(&self) -> bool {
        self.pieces.iter().all(|p| matches!(p, Piece::Text(_)))
    }
}

/// An input's identity: trimmed, lowercased. `Name` and `name` are one question.
pub fn input_key(label: &str) -> String {
    crate::store::normalize::fold(label.trim(), crate::store::normalize::Accents::Keep)
}

// How many bytes `shape_at` has looked at on this thread: the linearity test's bounded count, so
// the claim "the scan stops at the next brace" is read rather than timed.
#[cfg(test)]
thread_local! {
    static SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn tick() {
    #[cfg(test)]
    SCANNED.with(|c| c.set(c.get() + 1));
}

/// What a `{` at `start` is, when it is the shape of a token: the name, the raw offset, the raw
/// argument and the byte just past the `}`.
struct Shape<'a> {
    name: &'a str,
    offset: Option<&'a str>,
    arg: Option<&'a str>,
    end: usize,
}

/// The token shape at `start` (which is a `{`), or `None` — and when the letters after the brace
/// are a placeholder name written in the wrong case, or followed by something no token has, a note
/// for the editor. Scans no further than the next brace or line end.
fn shape_at(body: &str, start: usize) -> (Option<Shape<'_>>, Option<String>) {
    let bytes = body.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        tick();
        i += 1;
    }
    let name = &body[start + 1..i];
    if name.is_empty() {
        return (None, None);
    }
    let lower = name.to_ascii_lowercase();
    let known = KNOWN.contains(&lower.as_str()) || RESERVED.contains(&lower.as_str());
    if !known {
        return (None, None);
    }
    if lower != name {
        return (None, Some(format!("Placeholders are written in lowercase: {{{lower}}}")));
    }
    let offset_start = i;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            tick();
            i += 1;
        }
    }
    let offset = (i > offset_start).then(|| &body[offset_start..i]);
    let mut arg = None;
    if i < bytes.len() && bytes[i] == b':' {
        let arg_start = i + 1;
        let mut j = arg_start;
        while j < bytes.len() && !matches!(bytes[j], b'{' | b'}' | b'\r' | b'\n') {
            tick();
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b'}' {
            return (None, Some(format!("{{{name}:…}} is not closed on this line, so it is pasted as written")));
        }
        arg = Some(&body[arg_start..j]);
        i = j;
    }
    if i < bytes.len() && bytes[i] == b'}' {
        (Some(Shape { name, offset, arg, end: i + 1 }), None)
    } else {
        (None, Some(format!("{{{name}}} is a placeholder only written like {{{name}}} or {{{name}:…}} — this is pasted as written")))
    }
}

/// Read a body. Never fails: what cannot be a placeholder is text, and what is one written wrongly
/// is a problem in the result.
pub fn parse(body: &str) -> Template {
    let bytes = body.as_bytes();
    let mut t = Template::default();
    let mut text = String::new();
    let mut i = 0;
    let mut tokens = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                let run_start = i;
                while i < bytes.len() && bytes[i] == b'\\' {
                    i += 1;
                }
                let run = i - run_start;
                // Special only directly before a token: anywhere else a backslash is a backslash.
                let escapes = i < bytes.len() && bytes[i] == b'{' && shape_at(body, i).0.is_some_and(|s| is_live_name(s.name));
                if !escapes {
                    text.push_str(&body[run_start..i]);
                    continue;
                }
                text.extend(std::iter::repeat_n('\\', run / 2));
                if run % 2 == 1 {
                    // The token is text.
                    let (shape, _) = shape_at(body, i);
                    let end = shape.map_or(i + 1, |s| s.end);
                    text.push_str(&body[i..end]);
                    i = end;
                }
                // An even run leaves the `{` for the next turn of the loop to read as a token.
            }
            b'{' => {
                let (shape, note) = shape_at(body, i);
                match shape {
                    Some(shape) if is_live_name(shape.name) => {
                        let span = i..shape.end;
                        tokens += 1;
                        if tokens > MAX_TOKENS {
                            t.problems.push(Problem {
                                span: span.clone(),
                                severity: Severity::Blocks,
                                message: format!("A snippet holds at most {MAX_TOKENS} placeholders"),
                            });
                        }
                        match read(&shape, span.clone()) {
                            Ok(placeholder) => {
                                if !text.is_empty() {
                                    t.pieces.push(Piece::Text(std::mem::take(&mut text)));
                                }
                                t.pieces.push(Piece::Placeholder(placeholder));
                            }
                            Err(problem) => {
                                // Kept as its text, so the pieces still say what the body says.
                                text.push_str(&body[span.clone()]);
                                t.problems.push(problem);
                            }
                        }
                        t.spans.push(span);
                        i = shape.end;
                    }
                    Some(shape) => {
                        // A name kept for later.
                        t.problems.push(Problem {
                            span: i..shape.end,
                            severity: Severity::Note,
                            message: format!("{{{}}} is not supported yet, so it is pasted as written", shape.name),
                        });
                        text.push_str(&body[i..shape.end]);
                        i = shape.end;
                    }
                    None => {
                        if let Some(message) = note {
                            t.problems.push(Problem { span: i..note_end(body, i), severity: Severity::Note, message });
                        }
                        text.push('{');
                        i += 1;
                    }
                }
            }
            _ => {
                // One whole character: `i` only ever stops on a char boundary.
                let c = body[i..].chars().next().unwrap_or_default();
                text.push(c);
                i += c.len_utf8().max(1);
            }
        }
    }
    if !text.is_empty() {
        t.pieces.push(Piece::Text(text));
    }
    let inputs = t.inputs();
    if inputs.len() > MAX_INPUTS {
        t.problems.push(Problem {
            span: 0..body.len(),
            severity: Severity::Blocks,
            message: format!("A snippet asks at most {MAX_INPUTS} questions; this one asks {}", inputs.len()),
        });
    }
    t
}

fn is_live_name(name: &str) -> bool {
    KNOWN.contains(&name)
}

/// Where a note about the brace at `start` ends: just past the next `}`, or at the end of the line
/// or the next `{`, whichever comes first. **Never past the next brace**, so notes never overlap and
/// reading a body full of near misses stays linear — a note that ran to the next `}` anywhere in the
/// body made `{date:` written 10,000 times a quadratic read, which the scan count did not see.
fn note_end(body: &str, start: usize) -> usize {
    let bytes = body.as_bytes();
    let mut j = start + 1;
    while j < bytes.len() {
        tick();
        match bytes[j] {
            b'}' => return j + 1,
            b'{' | b'\n' | b'\r' => return j,
            _ => j += 1,
        }
    }
    bytes.len()
}

fn blocks(span: Range<usize>, message: String) -> Problem {
    Problem { span, severity: Severity::Blocks, message }
}

fn read(shape: &Shape<'_>, span: Range<usize>) -> Result<Placeholder, Problem> {
    let kind = Kind::of(shape.name).ok_or_else(|| blocks(span.clone(), "not a placeholder".into()))?;
    let days = match shape.offset {
        None => 0,
        Some(raw) => {
            if !matches!(kind, Kind::Date | Kind::DateTime) {
                return Err(blocks(span, format!("Only {{date}} and {{datetime}} take a number of days, not {{{}}}", shape.name)));
            }
            let digits = &raw[1..];
            let n: i64 = digits
                .parse()
                .ok()
                .filter(|n| *n <= MAX_OFFSET_DAYS)
                .ok_or_else(|| blocks(span.clone(), format!("Days go up to {MAX_OFFSET_DAYS}: {{{}+1}} is tomorrow", shape.name)))?;
            if raw.starts_with('-') { -n } else { n }
        }
    };
    let arg = match shape.arg {
        None => None,
        Some("") => return Err(blocks(span, format!("{{{}:}} needs something after the colon", shape.name))),
        Some(arg) if arg.chars().count() > MAX_ARG_CHARS => {
            return Err(blocks(span, format!("What follows the colon is at most {MAX_ARG_CHARS} characters")));
        }
        Some(arg) => Some(arg),
    };
    let pattern = |arg: Option<&str>| -> Result<Option<String>, Problem> {
        match arg {
            None => Ok(None),
            Some(p) => tr35::check(p).map(|_| Some(p.to_owned())).map_err(|e| blocks(span.clone(), e.to_string())),
        }
    };
    Ok(match kind {
        Kind::Clipboard => {
            let back = match arg {
                None => 0,
                Some(n) => n
                    .trim()
                    .parse::<u8>()
                    .ok()
                    .filter(|n| (1..=MAX_CLIPBOARD_BACK).contains(n))
                    .ok_or_else(|| {
                        blocks(span.clone(), format!("{{clipboard:N}} takes a number from 1 to {MAX_CLIPBOARD_BACK}: {{clipboard:1}} is the clip before"))
                    })?,
            };
            Placeholder::Clipboard { back }
        }
        Kind::Date => Placeholder::Date { days, pattern: pattern(arg)? },
        Kind::Time => Placeholder::Time { pattern: pattern(arg)? },
        Kind::DateTime => Placeholder::DateTime { days, pattern: pattern(arg)? },
        Kind::Input => {
            let Some(arg) = arg else {
                return Err(blocks(span, "{input} needs a label, as in {input:Name}".into()));
            };
            let (label, default) = match arg.split_once('=') {
                Some((label, default)) => (label.trim(), Some(default.to_owned())),
                None => (arg.trim(), None),
            };
            if label.is_empty() {
                return Err(blocks(span, "{input} needs a label, as in {input:Name}".into()));
            }
            if label.chars().count() > MAX_LABEL_CHARS {
                return Err(blocks(span, format!("A label is at most {MAX_LABEL_CHARS} characters")));
            }
            Placeholder::Input { label: label.to_owned(), key: input_key(label), default }
        }
    })
}

/// `text` written so that [`parse`] reads it back as exactly `text`: every backslash run that sits
/// before a placeholder is doubled and one more backslash makes the placeholder text. What an
/// importer, or a "paste as written" toggle, would need — and the property test's other half.
pub fn escape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' || bytes[i] == b'{' {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'\\' {
                i += 1;
            }
            let run = i - run_start;
            let before_token = i < bytes.len() && bytes[i] == b'{' && shape_at(text, i).0.is_some_and(|s| is_live_name(s.name));
            if before_token {
                out.extend(std::iter::repeat_n('\\', run * 2 + 1));
                let end = shape_at(text, i).0.map_or(i + 1, |s| s.end);
                out.push_str(&text[i..end]);
                i = end;
            } else {
                out.push_str(&text[run_start..i]);
                if run == 0 {
                    out.push('{');
                    i += 1;
                }
            }
            continue;
        }
        let c = text[i..].chars().next().unwrap_or_default();
        out.push(c);
        i += c.len_utf8().max(1);
    }
    out
}

/// `body` as it reads once the escapes are gone: every backslash run before a placeholder halved,
/// as [`parse`] halves it, and nothing else touched — a placeholder stays as written. What the `;`
/// list shows (a body made by [`escape`] reads as the text it came from), and what the body cap
/// counts, so the backslashes an escape adds never make a body too long. The inverse of
/// [`escape`] on any text (`unescaped_undoes_escape`).
pub fn unescaped(body: &str) -> std::borrow::Cow<'_, str> {
    if !body.contains('\\') {
        return std::borrow::Cow::Borrowed(body);
    }
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'\\' {
                i += 1;
            }
            let run = i - run_start;
            let before_token = i < bytes.len() && bytes[i] == b'{' && shape_at(body, i).0.is_some_and(|s| is_live_name(s.name));
            if before_token {
                out.extend(std::iter::repeat_n('\\', run / 2));
            } else {
                out.push_str(&body[run_start..i]);
            }
            continue;
        }
        let c = body[i..].chars().next().unwrap_or_default();
        out.push(c);
        i += c.len_utf8().max(1);
    }
    std::borrow::Cow::Owned(out)
}

/// What a template pastes when nothing is filled — the text pieces joined, each placeholder as
/// written. For tests and the fuzz target's "text survives" property.
pub fn text_of(t: &Template) -> Option<String> {
    let mut out = String::new();
    for piece in &t.pieces {
        match piece {
            Piece::Text(s) => out.push_str(s),
            Piece::Placeholder(_) => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn pieces(body: &str) -> Vec<Piece> {
        parse(body).pieces
    }

    fn text(s: &str) -> Piece {
        Piece::Text(s.to_owned())
    }

    #[test]
    fn every_known_placeholder_is_read() {
        assert_eq!(
            pieces("Hi {input:Name}, {date} {time} {datetime} {clipboard}"),
            vec![
                text("Hi "),
                Piece::Placeholder(Placeholder::Input { label: "Name".into(), key: "name".into(), default: None }),
                text(", "),
                Piece::Placeholder(Placeholder::Date { days: 0, pattern: None }),
                text(" "),
                Piece::Placeholder(Placeholder::Time { pattern: None }),
                text(" "),
                Piece::Placeholder(Placeholder::DateTime { days: 0, pattern: None }),
                text(" "),
                Piece::Placeholder(Placeholder::Clipboard { back: 0 }),
            ]
        );
        assert_eq!(
            pieces("{date+1:EEEE}{date-7}{clipboard:3}{input:Who=Sam}"),
            vec![
                Piece::Placeholder(Placeholder::Date { days: 1, pattern: Some("EEEE".into()) }),
                Piece::Placeholder(Placeholder::Date { days: -7, pattern: None }),
                Piece::Placeholder(Placeholder::Clipboard { back: 3 }),
                Piece::Placeholder(Placeholder::Input { label: "Who".into(), key: "who".into(), default: Some("Sam".into()) }),
            ]
        );
    }

    /// The rule the whole grammar rests on: code, JSON and templates paste unchanged.
    #[test]
    fn braces_that_are_not_a_placeholder_are_text_exactly_as_written() {
        for body in [
            r#"{"a": 1, "b": [2]}"#,
            "function () { return x; }",
            "Hello {{name}}, see {{ url }}",
            "{Date} {DATE} {dates} {datum}",
            "{", "}", "{}", "{ date}", "{date x}", "{date: no close",
            "a\\b\\\\c \\n",
            "${HOME} %{y} #{x}",
            "{clipboardx} {input2}",
        ] {
            let t = parse(body);
            assert_eq!(text_of(&t).as_deref(), Some(body), "{body:?} came back as {:?}", t.pieces);
            assert!(!t.blocked(), "{body:?} blocked: {:?}", t.problems);
        }
    }

    #[test]
    fn a_backslash_escapes_a_placeholder_and_only_a_placeholder() {
        assert_eq!(pieces(r"\{date}"), vec![text("{date}")]);
        assert_eq!(pieces(r"\\{date}"), vec![text("\\"), Piece::Placeholder(Placeholder::Date { days: 0, pattern: None })]);
        assert_eq!(pieces(r"\\\{date}"), vec![text(r"\{date}")]);
        assert_eq!(pieces(r"C:\temp\{x}"), vec![text(r"C:\temp\{x}")], "not before a placeholder");
        assert_eq!(pieces(r"\{input:Name}"), vec![text("{input:Name}")]);
    }

    #[test]
    fn a_known_name_used_wrongly_blocks_the_paste_and_says_where() {
        for (body, says) in [
            ("{clipboard:x}", "1 to 99"),
            ("{clipboard:0}", "1 to 99"),
            ("{clipboard:100}", "1 to 99"),
            ("{date:%Y-%m-%d}", "not a date or time letter"),
            ("{time+1}", "Only {date} and {datetime}"),
            ("{clipboard+2}", "Only {date} and {datetime}"),
            ("{date+3651}", "3650"),
            ("{date+99999999999999999999}", "3650"),
            ("{input}", "needs a label"),
            ("{input: }", "needs a label"),
            ("{input:=x}", "needs a label"),
            ("{date:}", "after the colon"),
        ] {
            let t = parse(body);
            assert!(t.blocked(), "{body:?} did not block");
            let problem = t.problems.iter().find(|p| p.severity == Severity::Blocks).unwrap();
            assert!(problem.message.contains(says), "{body:?}: {}", problem.message);
            assert_eq!(problem.span, 0..body.len(), "{body:?}");
            assert_eq!(text_of(&t).as_deref(), Some(body), "the text is kept as written");
        }
        let long = format!("{{input:{}}}", "L".repeat(MAX_LABEL_CHARS + 1));
        assert!(parse(&long).blocked());
        let arg = format!("{{date:{}}}", "y".repeat(MAX_ARG_CHARS + 1));
        assert!(parse(&arg).blocked());
    }

    #[test]
    fn names_kept_for_later_and_near_misses_paste_as_written_with_a_note() {
        for body in ["{cursor}", "{snippet:sig}", "{uuid}", "{selection}", "{random:1..5}", "{argument:x}", "{Date}", "{date format=\"x\"}"] {
            let t = parse(body);
            assert!(!t.blocked(), "{body:?}");
            assert_eq!(text_of(&t).as_deref(), Some(body), "{body:?}");
            assert!(t.problems.iter().any(|p| p.severity == Severity::Note), "{body:?} said nothing");
        }
    }

    #[test]
    fn one_label_is_one_question_whatever_its_case_and_a_later_default_counts() {
        let t = parse("{input:Name} and {input:name=Sam} and {input:Topic}");
        assert_eq!(
            t.inputs(),
            vec![
                Input { label: "Name".into(), key: "name".into(), default: Some("Sam".into()) },
                Input { label: "Topic".into(), key: "topic".into(), default: None },
            ]
        );
        let many: String = (0..=MAX_INPUTS).map(|i| format!("{{input:Q{i}}}")).collect();
        assert!(parse(&many).blocked());
        let tokens: String = (0..=MAX_TOKENS).map(|_| "{date}").collect();
        assert!(parse(&tokens).blocked());
    }

    #[test]
    fn spans_mark_each_placeholder() {
        let body = "a {date} b {input:Name}";
        let t = parse(body);
        let marked: Vec<&str> = t.spans.iter().map(|s| &body[s.clone()]).collect();
        assert_eq!(marked, vec!["{date}", "{input:Name}"]);
    }

    /// Linear, by a bounded count rather than a clock: the bytes the token scan looks at grow with
    /// the body and not with its square, for the shapes that would make a careless scan quadratic —
    /// unclosed arguments, starts with no end, and a long argument that never closes.
    #[test]
    fn a_pathological_body_is_read_in_linear_time() {
        fn scanned(body: &str) -> usize {
            SCANNED.with(|c| c.set(0));
            let _ = parse(body);
            let _ = escape(body);
            SCANNED.with(|c| c.get())
        }
        for unit in ["{date:", "{date:x", "\\\\{date:", "{input:a=b{"] {
            let (small, large) = (scanned(&unit.repeat(200)), scanned(&unit.repeat(20_000)));
            assert!(small > 0, "{unit:?}: the count read nothing, so it proves nothing");
            // Per unit, the large body costs what the small one does (within a tenth): linear.
            let (per_small, per_large) = (small as f64 / 200.0, large as f64 / 20_000.0);
            assert!(per_large <= per_small * 1.1, "{unit:?}: 200 → {small} bytes looked at, 20,000 → {large}");
        }
        let open = format!("{{date:{}", "x".repeat(100_000));
        assert!(scanned(&open) <= 3 * open.len(), "one long unclosed argument is looked at a bounded number of times");
    }

    /// A note's span is what was read to place it, so together they say how much a body full of
    /// near misses costs: never more than the body itself. Each note used to run to the next `}`
    /// anywhere after it — the end of the body when there was none — so `{date:` written n times
    /// read n²/2 bytes, out of sight of the scan count above, on every `;` listing and every
    /// keystroke in the editor.
    #[test]
    fn notes_about_near_misses_never_overlap_so_reading_them_stays_linear() {
        for unit in ["{date:", "{Date", "{date x", "{date:a\n"] {
            let body = unit.repeat(2_000);
            let t = parse(&body);
            let notes: Vec<&Problem> = t.problems.iter().filter(|p| p.severity == Severity::Note).collect();
            assert_eq!(notes.len(), 2_000, "{unit:?}: one note a near miss");
            let covered: usize = notes.iter().map(|p| p.span.len()).sum();
            assert!(covered <= body.len(), "{unit:?}: the notes cover {covered} bytes of a {}-byte body", body.len());
            assert_eq!(text_of(&t).as_deref(), Some(body.as_str()), "{unit:?}: still pasted as written");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4_000))]

        #[test]
        fn any_body_parses_without_panicking_and_its_spans_are_char_boundaries(body in "\\PC{0,80}|[{}\\\\a-z:+\\-0-9=]{0,60}") {
            let t = parse(&body);
            for span in t.spans.iter().chain(t.problems.iter().map(|p| &p.span)) {
                prop_assert!(span.start <= span.end && span.end <= body.len());
                prop_assert!(body.is_char_boundary(span.start) && body.is_char_boundary(span.end));
            }
        }

        #[test]
        fn text_with_no_brace_is_itself(body in "[^{]{0,200}") {
            let t = parse(&body);
            prop_assert_eq!(text_of(&t), Some(body.clone()));
            prop_assert!(t.problems.is_empty());
        }

        #[test]
        fn unescaped_undoes_escape(body in "\\PC{0,60}|[{}\\\\a-z:+\\-0-9=]{0,60}|(\\\\{0,3}\\{(date|time|clipboard|input:N)\\}[ a]{0,2}){1,4}") {
            let escaped = escape(&body);
            prop_assert_eq!(unescaped(&escaped), body.as_str());
        }

        #[test]
        fn escaped_text_reads_back_as_itself(body in "\\PC{0,60}|[{}\\\\a-z:+\\-0-9=]{0,60}|(\\\\{0,3}\\{(date|time|clipboard|input:N)\\}[ a]{0,2}){1,4}") {
            let t = parse(&escape(&body));
            prop_assert_eq!(text_of(&t), Some(body.clone()), "escape({:?}) = {:?}", body, escape(&body));
        }
    }
}
