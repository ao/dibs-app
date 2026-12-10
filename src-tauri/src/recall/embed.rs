//! Sentence vectors: the [`Embedder`] trait, what is embedded, and the deterministic fake.
//!
//! The macOS implementation is Apple's `NLEmbedding.sentenceEmbedding(for: .english)`
//! (`platform/macos/natural_language.rs`): on the device, shipped with the OS, no download. It
//! is behind this trait for the reason every native call is (`platform/mod.rs`): the indexer,
//! the store and the ranking are tested on Linux against [`FakeEmbedder`].
//!
//! ## What a vector is of
//!
//! [`prepare`]: the clip's name and the head of its text, whitespace collapsed, at most
//! [`MAX_EMBED_CHARS`]. A sentence embedding of a 50 MB log is one point that means nothing, and
//! costs the time of the whole log; the head is what a person remembers a clip by.

/// The most of a text that is embedded, in characters.
///
/// Apple does not publish `NLEmbedding`'s input window. A thousand characters is a few
/// paragraphs — past what one sentence vector can summarise — and bounds the cost of the one
/// call per clip on the indexer's thread.
pub const MAX_EMBED_CHARS: usize = 1_000;

/// The fewest letters a text needs to be worth a vector. A copied `42`, `)` or `#fff` has no
/// meaning to find it by, and a vector for it would come back as a near neighbour of anything.
pub const MIN_EMBED_LETTERS: usize = 3;

/// Something that turns text into a unit vector — `NLEmbedding` on macOS, [`FakeEmbedder`] in tests.
pub trait Embedder: Send + Sync {
    /// Which model wrote a vector. Vectors from two models are not comparable, so it is stored
    /// with each one, and a vector from another model is embedded again.
    fn model(&self) -> String;

    /// The text as an L2-normalised vector, or `None` when this embedder has nothing for it (an
    /// OS with no sentence model, a language it does not know).
    fn embed(&self, text: &str) -> Option<Vec<f32>>;

    /// Whether this embedder can embed anything at all. `false` for [`Unavailable`], so the
    /// indexer does not walk the history to learn that.
    fn available(&self) -> bool {
        true
    }
}

/// The text a vector is made of: `label` and `text`, whitespace collapsed, cut to
/// [`MAX_EMBED_CHARS`] on a character boundary. `None` when it has too few letters to mean
/// anything ([`MIN_EMBED_LETTERS`]).
pub fn prepare(label: Option<&str>, text: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = 0usize;
    let mut letters = 0usize;
    let parts = label.into_iter().chain(std::iter::once(text));
    'outer: for part in parts {
        for word in part.split_whitespace() {
            if chars > 0 {
                if chars + 1 > MAX_EMBED_CHARS {
                    break 'outer;
                }
                out.push(' ');
                chars += 1;
            }
            for c in word.chars() {
                if chars >= MAX_EMBED_CHARS {
                    break 'outer;
                }
                if c.is_alphabetic() {
                    letters += 1;
                }
                out.push(c);
                chars += 1;
            }
        }
    }
    (letters >= MIN_EMBED_LETTERS).then_some(out)
}

/// An L2-normalised copy of `v`, or `None` for a zero (or non-finite) vector.
pub fn normalized(mut v: Vec<f32>) -> Option<Vec<f32>> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !norm.is_finite() || norm == 0.0 {
        return None;
    }
    for x in &mut v {
        *x /= norm;
    }
    Some(v)
}

/// What a platform with no sentence model has. Every `embed` is `None`, and the indexer, seeing
/// `available() == false`, does nothing.
pub struct Unavailable;

impl Embedder for Unavailable {
    fn model(&self) -> String {
        "none".into()
    }
    fn embed(&self, _text: &str) -> Option<Vec<f32>> {
        None
    }
    fn available(&self) -> bool {
        false
    }
}

/// A deterministic embedder for tests and for Linux: feature hashing of words and character
/// trigrams into [`FakeEmbedder::DIM`] signed buckets, plus an optional table of *concepts* —
/// words that share a bucket on purpose — so a test can show a match by meaning that shares no
/// letters with the query (`car` ~ `automobile`).
///
/// Not a model of meaning. Its job is to make the indexer, the store, the quantisation and the
/// blend testable with numbers that are the same on every machine.
pub struct FakeEmbedder {
    concepts: Vec<(String, String)>,
}

impl FakeEmbedder {
    /// NLEmbedding's English sentence vectors have 512 dimensions; the fake has the same, so the
    /// throughput measured with it is the brute-force cost the real index pays.
    pub const DIM: usize = 512;

    pub fn new() -> Self {
        Self { concepts: Vec::new() }
    }

    /// A fake in which every word of a pair means the same thing.
    pub fn with_concepts(pairs: &[(&str, &str)]) -> Self {
        Self {
            concepts: pairs
                .iter()
                .map(|(a, b)| (a.to_lowercase(), b.to_lowercase()))
                .collect(),
        }
    }

    fn concept<'a>(&'a self, word: &'a str) -> &'a str {
        for (a, b) in &self.concepts {
            if word == b {
                return a;
            }
        }
        word
    }
}

impl Default for FakeEmbedder {
    fn default() -> Self {
        Self::new()
    }
}

/// FNV-1a, 64-bit, then SplitMix64's finaliser: stable across runs and platforms, unlike `std`'s
/// randomised hasher. The finaliser is not decoration — FNV's low bits, which pick the bucket,
/// are poorly mixed for three-byte inputs, and without it two unrelated sentences shared enough
/// buckets to score 0.27.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut z = h.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl Embedder for FakeEmbedder {
    fn model(&self) -> String {
        format!("fake-hash-{}-1", Self::DIM)
    }

    fn embed(&self, text: &str) -> Option<Vec<f32>> {
        let mut v = vec![0f32; Self::DIM];
        let lower = text.to_lowercase();
        let mut any = false;
        for raw in lower.split(|c: char| !c.is_alphanumeric()) {
            if raw.is_empty() {
                continue;
            }
            let word = self.concept(raw);
            any = true;
            // The word itself, heavily: meaning lives in words.
            let h = fnv1a(word.as_bytes());
            v[(h % Self::DIM as u64) as usize] += if h & (1 << 63) == 0 { 3.0 } else { -3.0 };
            // Its trigrams, lightly: `invoices` is near `invoice`.
            let chars: Vec<char> = format!(" {word} ").chars().collect();
            for gram in chars.windows(3) {
                let g: String = gram.iter().collect();
                let h = fnv1a(g.as_bytes());
                v[(h % Self::DIM as u64) as usize] += if h & (1 << 63) == 0 { 1.0 } else { -1.0 };
            }
        }
        if !any {
            return None;
        }
        normalized(v)
    }
}

/// A short, stable digest of the text a vector was made of — the version a vector is stored
/// under, so a clip whose name or text changed is embedded again and one whose did not is not.
pub fn digest(text: &str) -> String {
    format!("{:016x}", fnv1a(text.as_bytes()))
}

/// Cosine of two unit vectors.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_collapses_whitespace_and_puts_the_name_first() {
        assert_eq!(
            prepare(Some("prod  notes"), "line one\n\n\tline   two").as_deref(),
            Some("prod notes line one line two")
        );
    }

    #[test]
    fn prepare_refuses_what_has_no_words_to_mean_anything_by() {
        for text in ["42", ")", "#0f0", "  ", "1234 5678", "a1"] {
            assert_eq!(prepare(None, text), None, "{text:?}");
        }
        assert!(prepare(None, "tracking number").is_some());
    }

    #[test]
    fn prepare_stops_at_the_cap_on_a_character_boundary() {
        let long = "é".repeat(MAX_EMBED_CHARS * 3);
        let out = prepare(None, &long).unwrap();
        assert_eq!(out.chars().count(), MAX_EMBED_CHARS);
        let words = "word ".repeat(MAX_EMBED_CHARS);
        assert!(prepare(None, &words).unwrap().chars().count() <= MAX_EMBED_CHARS);
    }

    #[test]
    fn the_fake_is_deterministic_and_unit_length() {
        let e = FakeEmbedder::new();
        let a = e.embed("the quarterly invoice").unwrap();
        let b = e.embed("the quarterly invoice").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), FakeEmbedder::DIM);
        let norm: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5);
        assert!(e.embed("  !!  ").is_none());
    }

    #[test]
    fn the_fake_puts_shared_words_closer_than_unrelated_ones() {
        let e = FakeEmbedder::new();
        let q = e.embed("invoice from acme").unwrap();
        let near = e.embed("the acme invoices for october").unwrap();
        let far = e.embed("pasta recipe with basil").unwrap();
        assert!(cosine(&q, &near) > cosine(&q, &far) + 0.2);
    }

    #[test]
    fn a_concept_matches_a_word_that_shares_no_letters_with_it() {
        let e = FakeEmbedder::with_concepts(&[("car", "automobile")]);
        let q = e.embed("car").unwrap();
        let hit = e.embed("automobile").unwrap();
        let miss = e.embed("bicycle").unwrap();
        assert!(cosine(&q, &hit) > 0.8, "{}", cosine(&q, &hit));
        assert!(cosine(&q, &miss) < 0.3);
    }

    #[test]
    fn unavailable_embeds_nothing_and_says_so() {
        assert!(!Unavailable.available());
        assert!(Unavailable.embed("anything").is_none());
    }
}
