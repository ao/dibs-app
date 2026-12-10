//! Snapshots in, deltas out: the one place FoundationModels' way of streaming becomes Ask's.
//!
//! `LanguageModelSession.streamResponse` yields **snapshots** — each element is the whole answer
//! so far — while everything downstream of a provider (`StreamEvent::Delta`, the panel, the
//! `answered` ledger) appends **deltas**. Sending the whole snapshot each time would make an
//! answer of n characters cost n²/2 to move across the bridge and redraw, so the bridge hands
//! over each snapshot as an edit of the one before it ([`encode`]): keep the first `base` bytes,
//! then add `text`. [`SnapshotDiffer`] applies those edits and says what is new to show.
//!
//! **What is shown is never taken back.** A delta stream cannot un-say text, so when a snapshot
//! rewrites something already shown (Apple documents no such thing for a `String` response, and
//! none has been seen; the differ does not assume it away), nothing more is shown until a later
//! snapshot again begins with everything shown so far. [`SnapshotDiffer::all_shown`] then says,
//! at the end, whether the screen holds the model's final text — the provider reports a turn
//! whose final text it could not show rather than ending it as if it had.
//!
//! Pure, and property-tested below: the encoding round-trips any sequence of snapshots, an
//! append-only sequence (the real one) is shown exactly, and the shown text is always a prefix of
//! a snapshot the model really produced.

/// Why an edit from the bridge could not be applied. Either is a broken bridge, not a model:
/// the provider reports it as a decode failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffError {
    /// `base` is past the end of the previous snapshot.
    BaseOutOfRange { base: usize, len: usize },
    /// `base` falls inside a UTF-8 character of the previous snapshot.
    BaseInsideACharacter { base: usize },
}

impl std::fmt::Display for DiffError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiffError::BaseOutOfRange { base, len } => {
                write!(f, "the bridge kept {base} bytes of a {len}-byte answer")
            }
            DiffError::BaseInsideACharacter { base } => {
                write!(f, "the bridge cut the answer inside a character at byte {base}")
            }
        }
    }
}

/// The edit that turns `previous` into `next`: keep `previous[..base]`, then add the `&str`.
///
/// `base` is the longest common prefix, backed off to a character boundary, so the kept part is
/// always valid UTF-8 on both sides. `FoundationModels.swift` computes the same thing over
/// Unicode scalars; this is here so the tests feed the differ exactly what the bridge sends.
pub fn encode<'a>(previous: &str, next: &'a str) -> (usize, &'a str) {
    let common = previous
        .bytes()
        .zip(next.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let mut base = common;
    while !next.is_char_boundary(base) || !previous.is_char_boundary(base) {
        base -= 1;
    }
    (base, &next[base..])
}

/// Applies the bridge's edits and hands back only what has not been shown.
#[derive(Debug, Default)]
pub struct SnapshotDiffer {
    /// The model's answer as of the last edit.
    snapshot: String,
    /// Everything handed out as deltas so far, in order.
    shown: String,
    /// `snapshot` starts with `shown`. Tracked so the common case — an edit that only appends —
    /// costs nothing beyond the append, rather than a comparison over the whole answer.
    rewritten: bool,
}

impl SnapshotDiffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply one edit and return the text that is new to show — empty when there is none, which
    /// includes a snapshot that rewrote text already shown.
    pub fn push(&mut self, base: usize, text: &str) -> Result<String, DiffError> {
        if base > self.snapshot.len() {
            return Err(DiffError::BaseOutOfRange { base, len: self.snapshot.len() });
        }
        if !self.snapshot.is_char_boundary(base) {
            return Err(DiffError::BaseInsideACharacter { base });
        }
        // An edit inside what is shown may have rewritten it; one at or past its end cannot.
        let touches_shown = base < self.shown.len();
        self.snapshot.truncate(base);
        self.snapshot.push_str(text);
        if touches_shown || self.rewritten {
            self.rewritten = !self.snapshot.starts_with(&self.shown);
        }
        if self.rewritten || self.snapshot.len() <= self.shown.len() {
            return Ok(String::new());
        }
        let delta = self.snapshot[self.shown.len()..].to_owned();
        self.shown.push_str(&delta);
        Ok(delta)
    }

    /// Everything shown so far.
    pub fn shown(&self) -> &str {
        &self.shown
    }

    /// The model's answer as of the last edit.
    pub fn snapshot(&self) -> &str {
        &self.snapshot
    }

    /// Whether what is shown is the model's whole answer as of the last edit.
    pub fn all_shown(&self) -> bool {
        !self.rewritten && self.shown.len() == self.snapshot.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(snapshots: &[&str]) -> (SnapshotDiffer, Vec<String>) {
        let mut differ = SnapshotDiffer::new();
        let mut previous = String::new();
        let mut deltas = Vec::new();
        for next in snapshots {
            let (base, text) = encode(&previous, next);
            deltas.push(differ.push(base, text).expect("a well-formed edit"));
            previous = (*next).to_owned();
        }
        (differ, deltas)
    }

    #[test]
    fn an_answer_that_only_grows_is_shown_as_exactly_its_new_parts() {
        // The real stream: each snapshot extends the last. Each delta is what was added, and
        // nothing is shown twice — a doubled word on screen is what a snapshot passed through
        // as a delta would look like.
        let (differ, deltas) = feed(&["The", "The cap", "The capital", "The capital of France is Paris."]);
        assert_eq!(deltas, ["The", " cap", "ital", " of France is Paris."]);
        assert_eq!(differ.shown(), "The capital of France is Paris.");
        assert!(differ.all_shown());
    }

    #[test]
    fn a_snapshot_that_repeats_the_last_one_adds_nothing() {
        let (differ, deltas) = feed(&["Hello", "Hello", "Hello, world"]);
        assert_eq!(deltas, ["Hello", "", ", world"]);
        assert!(differ.all_shown());
    }

    #[test]
    fn text_already_shown_is_never_taken_back_and_the_end_says_so() {
        // A rewrite of shown text: nothing more is shown until a snapshot again starts with all
        // of it — and if none does, the turn knows its screen is not the model's final answer.
        let (differ, deltas) = feed(&["The answer is 4", "The answer is four"]);
        assert_eq!(deltas, ["The answer is 4", ""]);
        assert_eq!(differ.shown(), "The answer is 4");
        assert!(!differ.all_shown(), "the final text was never shown");
    }

    #[test]
    fn a_rewrite_that_comes_back_to_what_was_shown_carries_on() {
        let (differ, deltas) = feed(&["Paris is", "Paris was", "Paris is the capital"]);
        assert_eq!(deltas, ["Paris is", "", " the capital"]);
        assert!(differ.all_shown());
    }

    #[test]
    fn a_tail_rewrite_inside_unshown_text_is_invisible() {
        // Only what was *shown* matters: an edit at or past the end of it is just more answer.
        let mut differ = SnapshotDiffer::new();
        assert_eq!(differ.push(0, "abc").unwrap(), "abc");
        assert_eq!(differ.push(3, "def").unwrap(), "def");
        assert_eq!(differ.push(6, "").unwrap(), "");
        assert!(differ.all_shown());
    }

    #[test]
    fn edits_never_split_a_character() {
        // `é` is two bytes and `日` three: a common prefix that ends inside one is backed off, so
        // neither side of the bridge ever holds half a character.
        assert_eq!(encode("café", "cafe"), (3, "e"));
        assert_eq!(encode("日本", "日曜"), (3, "曜"));
        let (differ, deltas) = feed(&["日", "日本", "日本語です"]);
        assert_eq!(deltas.concat(), "日本語です");
        assert!(differ.all_shown());
    }

    #[test]
    fn a_broken_bridge_is_an_error_not_a_garbled_answer() {
        let mut differ = SnapshotDiffer::new();
        differ.push(0, "héllo").unwrap();
        assert_eq!(differ.push(99, "x"), Err(DiffError::BaseOutOfRange { base: 99, len: 6 }));
        // Byte 2 is inside `é`.
        assert_eq!(differ.push(2, "x"), Err(DiffError::BaseInsideACharacter { base: 2 }));
        assert_eq!(differ.shown(), "héllo", "a refused edit changes nothing");
        assert_eq!(differ.snapshot(), "héllo");
    }

    #[test]
    fn a_long_append_only_answer_is_assembled_without_rescanning_it() {
        // 10,000 small pieces: the shown text is exactly the answer. (The comparison the
        // differ skips on an append is what keeps this linear; a quadratic version still passes
        // this test, which is about correctness — the chaos test bounds the cost.)
        let mut differ = SnapshotDiffer::new();
        let mut whole = String::new();
        for i in 0..10_000 {
            let piece = format!("w{i} ");
            let delta = differ.push(whole.len(), &piece).unwrap();
            assert_eq!(delta, piece);
            whole.push_str(&piece);
        }
        assert_eq!(differ.shown(), whole);
        assert!(differ.all_shown());
    }

    /// Properties over generated snapshot sequences, run by every `cargo test`.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        /// A small alphabet with one- two- three- and four-byte characters, so common prefixes and
        /// character boundaries are hit often.
        fn text() -> impl Strategy<Value = String> {
            proptest::collection::vec(prop_oneof![Just('a'), Just('b'), Just(' '), Just('é'), Just('日'), Just('🦊')], 0..24)
                .prop_map(|chars| chars.into_iter().collect())
        }

        proptest! {
            #[test]
            fn the_encoding_reproduces_every_snapshot_exactly(snapshots in proptest::collection::vec(text(), 1..12)) {
                // Whatever the model does, the differ's copy of its answer is the model's answer.
                let mut differ = SnapshotDiffer::new();
                let mut previous = String::new();
                for next in &snapshots {
                    let (base, rest) = encode(&previous, next);
                    prop_assert!(next.starts_with(&previous[..base]));
                    differ.push(base, rest).unwrap();
                    prop_assert_eq!(differ.snapshot(), next.as_str());
                    previous = next.clone();
                }
            }

            #[test]
            fn what_is_shown_is_always_a_prefix_of_a_snapshot_the_model_produced(snapshots in proptest::collection::vec(text(), 1..12)) {
                let mut differ = SnapshotDiffer::new();
                let mut previous = String::new();
                let mut concatenated = String::new();
                for next in &snapshots {
                    let (base, rest) = encode(&previous, next);
                    let before = differ.shown().to_owned();
                    let delta = differ.push(base, rest).unwrap();
                    concatenated.push_str(&delta);
                    // The deltas are the shown text, which only ever grows.
                    prop_assert_eq!(&concatenated, differ.shown());
                    prop_assert!(differ.shown().starts_with(&before));
                    // A snapshot that starts with everything shown is shown whole.
                    if next.starts_with(&before) {
                        prop_assert_eq!(differ.shown(), next.as_str());
                        prop_assert!(differ.all_shown());
                    }
                    prop_assert!(snapshots.iter().any(|s| s.starts_with(differ.shown())));
                    previous = next.clone();
                }
                prop_assert_eq!(differ.all_shown(), differ.shown() == previous.as_str());
            }

            #[test]
            fn an_append_only_stream_is_shown_exactly(pieces in proptest::collection::vec(text(), 0..16)) {
                let mut snapshots = Vec::new();
                let mut whole = String::new();
                for piece in &pieces {
                    whole.push_str(piece);
                    snapshots.push(whole.clone());
                }
                let mut differ = SnapshotDiffer::new();
                let mut previous = String::new();
                let mut concatenated = String::new();
                for next in &snapshots {
                    let (base, rest) = encode(&previous, next);
                    concatenated.push_str(&differ.push(base, rest).unwrap());
                    previous = next.clone();
                }
                prop_assert_eq!(concatenated, whole);
                prop_assert!(differ.all_shown());
            }
        }
    }
}
