//! Apple's sentence embedding — `NLEmbedding.sentenceEmbedding(for: .english)` — behind
//! `recall::embed::Embedder`.
//!
//! Shipped with macOS (11 and later), on the device, no download and no network. Loaded on first
//! use, on whichever thread asks first (the recall worker, in practice), so launching costs
//! nothing. `model()` carries the model's revision and dimension, so an OS update that changes
//! the model makes `semantic.db` embed everything again rather than compare vectors from two
//! models.
//!
//! **Uncompiled on the Linux builder** — this directory is macOS-only. Checked line by line
//! against `objc2-natural-language` 0.3.2's generated `NLEmbedding.rs` and `NLLanguage.rs`.

use crate::recall::embed::{normalized, Embedder};
use objc2::rc::{autoreleasepool, Retained};
use objc2_foundation::NSString;
use objc2_natural_language::{NLEmbedding, NLLanguageEnglish};
use std::ptr::NonNull;
use std::sync::Mutex;

/// The loaded model, or the fact that there is none on this Mac.
struct Loaded {
    embedding: Option<Retained<NLEmbedding>>,
    dimension: usize,
    revision: usize,
}

pub struct MacEmbedder {
    loaded: Mutex<Option<Loaded>>,
}

// SAFETY: `NLEmbedding` is a read-only model object with no thread affinity — it is not UI and
// not bound to a run loop — and every use of it here is inside the `Mutex`, so it is never used
// from two threads at once. objc2 does not mark it `Send`/`Sync` only because Apple's headers do
// not say either way.
unsafe impl Send for MacEmbedder {}
// SAFETY: as above.
unsafe impl Sync for MacEmbedder {}

impl MacEmbedder {
    pub fn new() -> Self {
        Self { loaded: Mutex::new(None) }
    }

    fn with<T>(&self, f: impl FnOnce(&Loaded) -> T) -> T {
        let mut guard = self.loaded.lock().unwrap_or_else(|p| p.into_inner());
        let loaded = guard.get_or_insert_with(load);
        f(loaded)
    }
}

impl Default for MacEmbedder {
    fn default() -> Self {
        Self::new()
    }
}

fn load() -> Loaded {
    autoreleasepool(|_| {
        let none = Loaded { embedding: None, dimension: 0, revision: 0 };
        // SAFETY: a framework constant, read once; `None` only if the framework lacks it.
        let Some(english) = (unsafe { NLLanguageEnglish }) else {
            return none;
        };
        // SAFETY: `english` is a valid `NLLanguage`; the class method returns nil when this Mac
        // has no sentence model for it, which is `None` here.
        let Some(embedding) = (unsafe { NLEmbedding::sentenceEmbeddingForLanguage(english) }) else {
            tracing::info!("recall: this Mac has no English sentence embedding");
            return none;
        };
        // SAFETY: plain property reads on a valid object.
        let (dimension, revision) = unsafe { (embedding.dimension(), embedding.revision()) };
        tracing::info!("recall: NLEmbedding sentence model, revision {revision}, {dimension} dimensions");
        Loaded { embedding: Some(embedding), dimension, revision }
    })
}

impl Embedder for MacEmbedder {
    fn model(&self) -> String {
        self.with(|l| format!("apple-nl-sentence-en-r{}-d{}", l.revision, l.dimension))
    }

    fn available(&self) -> bool {
        self.with(|l| l.embedding.is_some() && l.dimension > 0)
    }

    fn embed(&self, text: &str) -> Option<Vec<f32>> {
        self.with(|l| {
            let embedding = l.embedding.as_ref()?;
            if l.dimension == 0 {
                return None;
            }
            autoreleasepool(|_| {
                let string = NSString::from_str(text);
                let mut vector = vec![0f32; l.dimension];
                let out = NonNull::new(vector.as_mut_ptr())?;
                // SAFETY: `out` points at `dimension` floats, which is what `getVector:forString:`
                // writes for this model; `string` is valid for the call.
                let ok = unsafe { embedding.getVector_forString(out, &string) };
                if !ok {
                    return None;
                }
                normalized(vector)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a Mac only: the model loads, and two paraphrases are nearer than an unrelated text.
    #[test]
    fn the_sentence_model_puts_a_paraphrase_nearer_than_an_unrelated_text() {
        let e = MacEmbedder::new();
        if !e.available() {
            eprintln!("no English sentence embedding on this Mac; skipping");
            return;
        }
        let a = e.embed("Where is my parcel? The tracking number is 1Z999").unwrap();
        let b = e.embed("package delivery status").unwrap();
        let c = e.embed("a recipe for pasta with basil").unwrap();
        let cos = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(p, q)| p * q).sum::<f32>();
        assert!(cos(&a, &b) > cos(&a, &c), "{} vs {}", cos(&a, &b), cos(&a, &c));
        assert!(e.model().starts_with("apple-nl-sentence-en-r"));
    }

    /// On a Mac, for the report: how fast the real model embeds, which is the one number the
    /// Linux builder cannot give (`cargo test --lib -- --ignored measure_nlembedding`).
    #[test]
    #[ignore]
    fn measure_nlembedding_speed() {
        let e = MacEmbedder::new();
        assert!(e.available(), "no sentence model on this Mac");
        let texts: Vec<String> = (0..500)
            .map(|i| format!("Meeting notes {i}: the quarterly invoice from Acme is due on Friday, tracking 1Z{i:06}"))
            .collect();
        let start = std::time::Instant::now();
        for t in &texts {
            assert!(e.embed(t).is_some());
        }
        let per = start.elapsed().as_secs_f64() * 1000.0 / texts.len() as f64;
        eprintln!("MEASURE NLEmbedding: {per:.2} ms per sentence, model {}", e.model());
    }
}
