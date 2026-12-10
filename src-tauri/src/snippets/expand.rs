//! A snippet, filled in: the text that is pasted (design §4.4–§4.5).
//!
//! Pure. The clock, the 12-hour preference, the date and time patterns, the clips behind
//! `{clipboard}` and the answers to the questions are all passed in, so a test fixes every one and
//! the fuzz target runs it with none of them real.
//!
//! **All or nothing.** A placeholder that cannot be filled — a question not answered, a
//! `{clipboard:3}` with only two clips before it, a date pattern that is not one — refuses the
//! whole expansion with a sentence saying which, rather than pasting the rest. Half a snippet in
//! someone's email is worse than none.

use std::collections::BTreeMap;
use std::fmt;

use super::template::{Piece, Placeholder, Template};
use super::tr35;

/// The largest expansion that is pasted: a megabyte. A `{clipboard}` can bring in a long clip.
pub const MAX_EXPANSION_BYTES: usize = 1024 * 1024;
/// The longest answer to one question.
pub const MAX_INPUT_BYTES: usize = 4096;

/// The default date pattern: unambiguous in every locale (design §6).
pub const DEFAULT_DATE_PATTERN: &str = "yyyy-MM-dd";

/// The patterns a snippet's dates and times are drawn in when it names none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Formats {
    /// `snippets.dateFormat`.
    pub date: String,
    /// `snippets.timeFormat`; empty follows the Mac's clock ([`Formats::time_for`]).
    pub time: String,
}

impl Default for Formats {
    fn default() -> Self {
        Self { date: DEFAULT_DATE_PATTERN.to_owned(), time: String::new() }
    }
}

impl Formats {
    /// The time pattern: the setting's, or `h:mm a` on a 12-hour clock and `HH:mm` on a 24-hour one.
    pub fn time_for(&self, hour12: bool) -> &str {
        match self.time.trim() {
            "" if hour12 => "h:mm a",
            "" => "HH:mm",
            _ => &self.time,
        }
    }
}

/// Where `{clipboard:N}` comes from: the text of the clip N back from the newest text clip that is
/// not hidden, or `None` when there are not that many. An error is a read that failed.
pub type ClipboardSource<'a> = &'a dyn Fn(u8) -> Result<Option<String>, String>;

/// Everything an expansion depends on that is not the template.
pub struct Env<'a> {
    pub now: jiff::Zoned,
    pub hour12: bool,
    pub formats: Formats,
    pub clipboard: ClipboardSource<'a>,
}

/// Why a snippet was not filled in. Every message is one the panel can show as it is, and none
/// quotes a clip, an answer or the snippet's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpandError {
    /// The body has a problem that blocks pasting (`Template::blocked`).
    Blocked(String),
    /// A question with no answer and no default.
    Unanswered(String),
    InputTooLong(String),
    /// Fewer text clips than `{clipboard:N}` reaches.
    NotThatManyClips { wanted: u8, have: u8 },
    ClipboardRead(String),
    /// A pattern from Settings that is not one.
    BadSetting { key: &'static str, why: String },
    /// A day offset past the calendar's end.
    BadDay,
    TooLarge,
}

impl fmt::Display for ExpandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExpandError::Blocked(why) => write!(f, "Fix the snippet first: {why}"),
            ExpandError::Unanswered(label) => write!(f, "“{label}” has no answer yet"),
            ExpandError::InputTooLong(label) => {
                write!(f, "The answer to “{label}” is longer than {} KB", MAX_INPUT_BYTES / 1024)
            }
            ExpandError::NotThatManyClips { wanted: 0, .. } => write!(f, "There is no text clip for {{clipboard}} yet"),
            ExpandError::NotThatManyClips { wanted, have } => write!(
                f,
                "{{clipboard:{wanted}}} reaches {wanted} clips back, and there {} only {have} before the newest",
                if *have == 1 { "is" } else { "are" }
            ),
            ExpandError::ClipboardRead(why) => write!(f, "The clip for {{clipboard}} could not be read: {why}"),
            ExpandError::BadSetting { key, why } => write!(f, "Settings › Snippets › {key} is not a pattern: {why}"),
            ExpandError::BadDay => write!(f, "That date is past the calendar's end"),
            ExpandError::TooLarge => write!(f, "The snippet came to more than {} MB", MAX_EXPANSION_BYTES / (1024 * 1024)),
        }
    }
}

/// The answers to a snippet's questions, keyed by `template::input_key`. Its `Debug` prints the
/// keys and the lengths, never an answer (AGENTS.md §1.4): an answer can be anything typed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Answers(pub BTreeMap<String, String>);

impl fmt::Debug for Answers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.0.iter().map(|(k, v)| (k, format!("<{} bytes>", v.len())))).finish()
    }
}

impl Answers {
    /// From labels as the panel sends them: each is keyed by its label's identity, so the panel
    /// may send `Name` for `{input:name}`.
    pub fn from_labels(pairs: impl IntoIterator<Item = (String, String)>) -> Self {
        Self(pairs.into_iter().map(|(label, value)| (super::template::input_key(&label), value)).collect())
    }
}

fn moment(now: &jiff::Zoned, days: i64) -> Result<jiff::Zoned, ExpandError> {
    if days == 0 {
        return Ok(now.clone());
    }
    now.checked_add(jiff::Span::new().try_days(days).map_err(|_| ExpandError::BadDay)?).map_err(|_| ExpandError::BadDay)
}

fn draw(pattern: &str, at: &jiff::Zoned, setting: Option<&'static str>) -> Result<String, ExpandError> {
    tr35::format(pattern, at).map_err(|e| match setting {
        Some(key) => ExpandError::BadSetting { key, why: e.to_string() },
        // A pattern in the body was checked when it was read; this is unreachable from a parsed
        // template, and reported rather than assumed.
        None => ExpandError::Blocked(e.to_string()),
    })
}

/// Fill `template` in. `answers` are keyed by `template::input_key`.
pub fn expand(template: &Template, env: &Env<'_>, answers: &Answers) -> Result<String, ExpandError> {
    if let Some(problem) = template.problems.iter().find(|p| p.severity == super::template::Severity::Blocks) {
        return Err(ExpandError::Blocked(problem.message.clone()));
    }
    let questions = template.inputs();
    let mut out = String::new();
    // `{clipboard:N}` read once per N, however often the body names it.
    let mut clips: BTreeMap<u8, String> = BTreeMap::new();
    for piece in &template.pieces {
        match piece {
            Piece::Text(text) => out.push_str(text),
            Piece::Placeholder(p) => match p {
                Placeholder::Clipboard { back } => {
                    if !clips.contains_key(back) {
                        let text = (env.clipboard)(*back).map_err(ExpandError::ClipboardRead)?;
                        let Some(text) = text else {
                            let mut have = 0u8;
                            while have < *back && (env.clipboard)(have + 1).ok().flatten().is_some() {
                                have += 1;
                            }
                            // `have` counted from the one before the newest; with none at all it is 0.
                            return Err(ExpandError::NotThatManyClips { wanted: *back, have });
                        };
                        clips.insert(*back, text);
                    }
                    out.push_str(&clips[back]);
                }
                Placeholder::Date { days, pattern } => {
                    let at = moment(&env.now, *days)?;
                    match pattern {
                        Some(pattern) => out.push_str(&draw(pattern, &at, None)?),
                        None => out.push_str(&draw(&env.formats.date, &at, Some("Date format"))?),
                    }
                }
                Placeholder::Time { pattern } => match pattern {
                    Some(pattern) => out.push_str(&draw(pattern, &env.now, None)?),
                    None => out.push_str(&draw(env.formats.time_for(env.hour12), &env.now, Some("Time format"))?),
                },
                Placeholder::DateTime { days, pattern } => {
                    let at = moment(&env.now, *days)?;
                    match pattern {
                        Some(pattern) => out.push_str(&draw(pattern, &at, None)?),
                        None => {
                            out.push_str(&draw(&env.formats.date, &at, Some("Date format"))?);
                            out.push(' ');
                            out.push_str(&draw(env.formats.time_for(env.hour12), &at, Some("Time format"))?);
                        }
                    }
                }
                Placeholder::Input { label, key, .. } => {
                    // The question's default is wherever the body gave one, not only here.
                    let value = match answers.0.get(key) {
                        Some(value) => value.clone(),
                        None => questions
                            .iter()
                            .find(|q| &q.key == key)
                            .and_then(|q| q.default.clone())
                            .ok_or_else(|| ExpandError::Unanswered(label.clone()))?,
                    };
                    if value.len() > MAX_INPUT_BYTES {
                        return Err(ExpandError::InputTooLong(label.clone()));
                    }
                    out.push_str(&value);
                }
            },
        }
        if out.len() > MAX_EXPANSION_BYTES {
            return Err(ExpandError::TooLarge);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::template::parse;
    use super::*;
    use proptest::prelude::*;

    fn thursday() -> jiff::Zoned {
        "2026-10-29T14:05:09[Asia/Dubai]".parse().unwrap()
    }

    fn no_clips(_: u8) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn three_clips(back: u8) -> Result<Option<String>, String> {
        Ok(["newest", "second", "third"].get(usize::from(back)).map(|s| s.to_string()))
    }

    fn env(clipboard: ClipboardSource<'_>) -> Env<'_> {
        Env { now: thursday(), hour12: false, formats: Formats::default(), clipboard }
    }

    fn fill(body: &str, answers: &[(&str, &str)]) -> Result<String, ExpandError> {
        let answers = Answers::from_labels(answers.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        expand(&parse(body), &env(&three_clips), &answers)
    }

    #[test]
    fn dates_and_times_draw_in_the_settings_and_in_the_body_s_own_patterns() {
        assert_eq!(fill("{date}", &[]).unwrap(), "2026-10-29");
        assert_eq!(fill("{date+1:EEEE}", &[]).unwrap(), "Friday");
        assert_eq!(fill("{date-7}", &[]).unwrap(), "2026-10-22");
        assert_eq!(fill("{time}", &[]).unwrap(), "14:05");
        assert_eq!(fill("{datetime}", &[]).unwrap(), "2026-10-29 14:05");
        assert_eq!(fill("{datetime+2:d MMM, HH:mm}", &[]).unwrap(), "31 Oct, 14:05");
        let twelve = Env { hour12: true, ..env(&three_clips) };
        assert_eq!(expand(&parse("{time}"), &twelve, &Answers::default()).unwrap(), "2:05 PM");
        let mut uk = env(&three_clips);
        uk.formats = Formats { date: "dd/MM/yyyy".into(), time: "HH.mm".into() };
        assert_eq!(expand(&parse("{date} {time}"), &uk, &Answers::default()).unwrap(), "29/10/2026 14.05");
    }

    #[test]
    fn a_day_offset_is_calendar_days_across_a_month_end_and_a_clock_change() {
        let jan31: jiff::Zoned = "2027-01-31T09:00:00[Europe/London]".parse().unwrap();
        let e = Env { now: jan31, ..env(&no_clips) };
        assert_eq!(expand(&parse("{date+1}"), &e, &Answers::default()).unwrap(), "2027-02-01");
        // The night the clocks go forward in London: a day is still a day.
        let before: jiff::Zoned = "2027-03-27T01:30:00[Europe/London]".parse().unwrap();
        let e = Env { now: before, ..env(&no_clips) };
        assert_eq!(expand(&parse("{datetime+1}"), &e, &Answers::default()).unwrap(), "2027-03-28 02:30");
    }

    #[test]
    fn the_clipboard_is_the_newest_text_clip_and_a_number_reaches_back() {
        assert_eq!(fill("[{clipboard}] [{clipboard:2}] [{clipboard}]", &[]).unwrap(), "[newest] [third] [newest]");
        assert_eq!(fill("{clipboard:3}", &[]), Err(ExpandError::NotThatManyClips { wanted: 3, have: 2 }));
        assert_eq!(expand(&parse("{clipboard}"), &env(&no_clips), &Answers::default()), Err(ExpandError::NotThatManyClips { wanted: 0, have: 0 }));
        let broken = |_: u8| -> Result<Option<String>, String> { Err("the file is gone".into()) };
        assert!(matches!(expand(&parse("{clipboard}"), &env(&broken), &Answers::default()), Err(ExpandError::ClipboardRead(_))));
    }

    #[test]
    fn a_question_is_answered_once_wherever_it_is_asked_and_falls_back_to_its_default() {
        assert_eq!(fill("Hi {input:Name}, bye {input:name}", &[("NAME", "Sam")]).unwrap(), "Hi Sam, bye Sam");
        assert_eq!(fill("Hi {input:Name=there}", &[]).unwrap(), "Hi there");
        assert_eq!(fill("Hi {input:Name} {input:name=you}", &[]).unwrap(), "Hi you you", "a later default counts");
        assert_eq!(fill("Hi {input:Name}", &[("Name", "")]).unwrap(), "Hi ", "an empty answer is an answer");
        assert_eq!(fill("Hi {input:Name}", &[]), Err(ExpandError::Unanswered("Name".into())));
        let long = "x".repeat(MAX_INPUT_BYTES + 1);
        assert_eq!(fill("{input:Name}", &[("Name", &long)]), Err(ExpandError::InputTooLong("Name".into())));
    }

    #[test]
    fn nothing_is_pasted_from_a_snippet_that_has_a_blocking_problem() {
        assert!(matches!(fill("ok {clipboard:x} ok", &[]), Err(ExpandError::Blocked(_))));
        let mut bad = env(&no_clips);
        bad.formats.date = "%Y".into();
        assert!(matches!(expand(&parse("{date}"), &bad, &Answers::default()), Err(ExpandError::BadSetting { key: "Date format", .. })));
        // A setting that is wrong costs only the snippets that use it.
        assert_eq!(expand(&parse("plain"), &bad, &Answers::default()).unwrap(), "plain");
    }

    #[test]
    fn an_expansion_past_a_megabyte_is_refused() {
        let big = "x".repeat(MAX_EXPANSION_BYTES / 2 + 1);
        let clip = move |_: u8| -> Result<Option<String>, String> { Ok(Some(big.clone())) };
        assert_eq!(expand(&parse("{clipboard}{clipboard}"), &env(&clip), &Answers::default()), Err(ExpandError::TooLarge));
    }

    #[test]
    fn no_message_quotes_what_it_is_about() {
        let secret = "hunter2";
        let clip = move |_: u8| -> Result<Option<String>, String> { Ok(Some(secret.to_owned())) };
        for body in ["{input:Name} {clipboard:5}", "{clipboard:9}"] {
            let err = expand(&parse(body), &env(&clip), &Answers::from_labels([("x".to_string(), secret.to_string())]));
            if let Err(e) = err {
                assert!(!e.to_string().contains(secret), "{e}");
            }
        }
        assert!(!format!("{:?}", Answers::from_labels([("Name".to_string(), secret.to_string())])).contains(secret));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2_000))]

        #[test]
        fn any_body_expands_or_refuses_and_never_panics(body in "\\PC{0,60}|[{}\\\\a-z:+\\-0-9=]{0,60}", answer in ".{0,20}") {
            let t = parse(&body);
            let answers = Answers(t.inputs().into_iter().map(|i| (i.key, answer.clone())).collect());
            let result = expand(&t, &env(&three_clips), &answers);
            if let Ok(text) = result {
                prop_assert!(text.len() <= MAX_EXPANSION_BYTES);
            }
        }
    }
}
