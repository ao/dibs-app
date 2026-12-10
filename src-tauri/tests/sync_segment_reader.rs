//! The segment reader end to end, as properties: the key a listing presents, the sealed object,
//! the plaintext `crypto::open_prefix` recovers, the records `record::replay` frames from it, and the
//! placement check. The twin of the `sync_segment` fuzz target (`fuzz/fuzz_targets/sync_segment.rs`),
//! which states the same properties; this runs them in every `cargo test`, at a fixed seed and a
//! bounded number of cases, with real encryption under the Nest's shared secret.
//!
//! `sync_nest.rs` asserts the cut property at eleven fixed fractions of one 400-record segment. This
//! asserts it at generated cuts of generated segments — single-chunk and multi-chunk, sealed and
//! unsealed — together with the damage, wrong-key, forgery and placement properties that file does
//! not state.
//!
//! # AIMED, AND COUNTED
//!
//! Uniform cuts almost never land where the reader's hardest case is: EXACTLY on a chunk boundary,
//! one cut in 65,552. So half the cuts are aimed at the chunk boundaries, worked out from the
//! envelope's layout (a 56-byte header, then 64 KiB of plaintext plus a 16-byte tag per chunk).
//! Likewise a key parser fed random strings almost never sees a valid device uuid, so the keys are
//! built from real uuids with near-miss perturbations. Each property counts how often it reached
//! those shapes and asserts a floor, so a generator that stopped producing them fails rather than
//! passing over nothing.

use std::cell::RefCell;

use dibs_lib::sync::crypto::{self, CryptoError, NestKey, Stop as Arrival};
use dibs_lib::sync::keys::{self, Series, Shape};
use dibs_lib::sync::record::{self, DeviceId, Misplaced, Stop, Write1};
use dibs_lib::sync::DeviceUuid;
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::test_runner::{RngSeed, TestCaseError, TestRunner};

fn config(cases: u32, seed: u64) -> ProptestConfig {
    let base = ProptestConfig::default();
    ProptestConfig {
        cases: if std::env::var_os("PROPTEST_CASES").is_some() { base.cases } else { cases },
        rng_seed: if std::env::var_os("PROPTEST_RNG_SEED").is_some() {
            base.rng_seed
        } else {
            RngSeed::Fixed(seed)
        },
        failure_persistence: None,
        max_shrink_iters: 512,
        ..base
    }
}

/// Where the envelope's chunks end in a sealed object, and where the first begins — so a cut can be
/// aimed at a chunk boundary rather than hoping to hit one.
fn chunk_boundaries(sealed: &[u8]) -> Vec<usize> {
    let start = crypto::HEADER_BYTES;
    let wire_chunk = crypto::CHUNK_PLAINTEXT_BYTES + crypto::CHUNK_TAG_BYTES;
    std::iter::once(start)
        .chain((1..).map(|k| start + k * wire_chunk).take_while(|b| *b < sealed.len()))
        .collect()
}

#[derive(Debug, Clone)]
struct Cut {
    aim: bool,
    at: Index,
    delta: i8,
}

impl Cut {
    fn resolve(&self, sealed: &[u8]) -> usize {
        let boundaries = chunk_boundaries(sealed);
        if self.aim && !boundaries.is_empty() {
            let boundary = boundaries[self.at.index(boundaries.len())] as i64 + i64::from(self.delta);
            boundary.clamp(0, sealed.len() as i64) as usize
        } else {
            self.at.index(sealed.len() + 1)
        }
    }
}

fn arb_cut() -> impl Strategy<Value = Cut> {
    (any::<bool>(), any::<Index>(), -2i8..=2).prop_map(|(aim, at, delta)| Cut { aim, at, delta })
}

#[derive(Debug, Clone)]
struct Segment {
    author: [u8; 16],
    segment: u32,
    writes: Vec<(u8, Vec<u8>)>,
    seal: bool,
    cuts: (Cut, Cut),
    flip: (Cut, u8),
}

fn arb_segment() -> impl Strategy<Value = Segment> {
    (
        any::<[u8; 16]>(),
        0u32..=keys::MAX_SEGMENT,
        // Kinds 1-6 are the allocated ones, 99 an uninterpreted one. Payloads up to 2 KiB, and up to
        // 80 of them, so some segments span several 64 KiB chunks.
        prop::collection::vec(
            (
                prop::sample::select(vec![1u8, 2, 3, 4, 5, 6, 99]),
                (0usize..=2048, any::<u8>()).prop_map(|(len, byte)| vec![byte; len]),
            ),
            0..=80,
        ),
        any::<bool>(),
        (arb_cut(), arb_cut()),
        (arb_cut(), 1u8..=255),
    )
        .prop_map(|(author, segment, writes, seal, cuts, flip)| Segment {
            author,
            segment,
            writes,
            seal,
            cuts,
            flip,
        })
}

#[derive(Debug, Default)]
struct Reach {
    cases: u64,
    multi_chunk: u64,
    /// A cut exactly on a chunk boundary.
    cut_on_a_boundary: u64,
    /// A cut inside a chunk.
    cut_inside_a_chunk: u64,
    /// A damaged object that still opened to a non-empty prefix of records.
    damaged_but_yielding: u64,
}

#[test]
fn the_segment_reader_hands_up_a_prefix_of_what_was_written_and_nothing_else() {
    let mine = NestKey::generate().expect("random");
    let theirs = NestKey::generate().expect("random");
    let reach = RefCell::new(Reach::default());

    let mut runner = TestRunner::new(config(512, 0x5157_0101));
    let result = runner.run(&arb_segment(), |input| {
        let writes: Vec<Write1> =
            input.writes.iter().map(|(kind, payload)| Write1::new(*kind, payload.clone())).collect();
        let plaintext = record::encode_segment(DeviceId(input.author), input.segment, &writes, input.seal)
            .expect("payloads are under the record ceiling");
        let object = keys::log_key(&DeviceUuid::from_bytes(input.author), input.segment).expect("in range");
        let sealed = crypto::seal(&mine, &object, &plaintext).expect("seals");
        let mut reach = reach.borrow_mut();
        reach.cases += 1;
        if plaintext.len() > crypto::CHUNK_PLAINTEXT_BYTES {
            reach.multi_chunk += 1;
        }

        // The whole object.
        let opened = crypto::open_prefix(&mine, &object, &sealed).expect("opens");
        prop_assert_eq!(&opened.stop, &Arrival::Complete);
        prop_assert_eq!(&opened.plaintext, &plaintext);
        let whole = record::replay(&opened.plaintext);
        prop_assert_eq!(whole.records.len(), writes.len());
        for (n, (got, write)) in whole.records.iter().zip(&writes).enumerate() {
            prop_assert_eq!((got.kind, &got.payload, got.ordinal), (write.kind, &write.payload, n as u32));
        }
        prop_assert_eq!(whole.stop == Stop::Clean, input.seal, "{:?}", whole.stop);

        // Two reads of a download in flight. The envelope now says ARRIVAL itself, which `age`
        // could not: a cut is never damage at either layer.
        let boundaries = chunk_boundaries(&sealed);
        let (a, b) = (input.cuts.0.resolve(&sealed), input.cuts.1.resolve(&sealed));
        let mut resumed = Vec::new();
        for cut in [a.min(b), a.max(b)] {
            let opened = crypto::open_prefix(&mine, &object, &sealed[..cut]).expect("a prefix of ours");
            prop_assert!(plaintext.starts_with(&opened.plaintext), "cut {}: not a prefix", cut);
            let replay = record::replay(&opened.plaintext);
            prop_assert!(whole.records.starts_with(&replay.records), "cut {}: invented records", cut);
            if cut < sealed.len() {
                prop_assert!(opened.stop.more_may_arrive(), "cut {}: {:?}", cut, opened.stop);
                prop_assert!(!opened.stop.is_damage(), "cut {} called damage", cut);
                prop_assert!(
                    replay.stop.more_may_arrive(),
                    "cut {} of {}: {:?} — a download in flight is neither damage nor complete",
                    cut,
                    sealed.len(),
                    replay.stop
                );
                if boundaries.contains(&cut) {
                    reach.cut_on_a_boundary += 1;
                } else {
                    reach.cut_inside_a_chunk += 1;
                }
            }
            resumed.push(replay.resume_point());
        }
        prop_assert!(resumed[0] <= resumed[1], "the resume point went backwards: {:?}", resumed);

        // One changed byte, also aimed: a tag, a nonce and a chunk edge are where it matters most.
        let mut damaged = sealed.clone();
        let at = input.flip.0.resolve(&sealed).min(damaged.len() - 1);
        damaged[at] ^= input.flip.1;
        if let Ok(opened) = crypto::open_prefix(&mine, &object, &damaged) {
            prop_assert_ne!(&opened.stop, &Arrival::Complete, "a changed byte at {} was the whole object", at);
            prop_assert!(plaintext.starts_with(&opened.plaintext), "a changed byte at {} invented plaintext", at);
            let replay = record::replay(&opened.plaintext);
            prop_assert!(whole.records.starts_with(&replay.records), "a changed byte at {} invented a record", at);
            if !replay.records.is_empty() {
                reach.damaged_but_yielding += 1;
            }
        }

        // Another Nest's object: refused before decryption, as another key.
        let foreign = crypto::seal(&theirs, &object, &plaintext).expect("seals");
        prop_assert_eq!(crypto::open_prefix(&mine, &object, &foreign), Err(CryptoError::WrongKey));
        // A FORGERY: another secret's ciphertext wearing this Nest's key id. Nothing is handed up.
        let mut forged = foreign.clone();
        forged[8..16].copy_from_slice(&mine.key_id().0);
        let opened = crypto::open_prefix(&mine, &object, &forged).expect("our key id");
        prop_assert!(opened.plaintext.is_empty(), "a forged object yielded plaintext");
        prop_assert!(opened.stop.is_damage(), "a forged object was not damage: {:?}", opened.stop);

        // Placement, against the key the writer would publish under: the cipher binds the key, so a
        // copy under another key does not open, and the header catches a writer that holds the
        // secret and sealed under the wrong one.
        let header = whole.header.expect("a segment it wrote has a header");
        let Some(Shape::Sealed { device, series: Series::Log, segment }) = keys::recognise(&object) else {
            return Err(TestCaseError::fail(format!("the writer's own key is not recognised: {object}")));
        };
        prop_assert_eq!(header.check_placement(device.as_record_id(), segment), Ok(()));
        let elsewhere = DeviceId(input.author.map(|byte| byte ^ 0x5a));
        let moved = keys::log_key(&DeviceUuid::from_bytes(elsewhere.0), segment).expect("in range");
        prop_assert!(
            crypto::open_prefix(&mine, &moved, &sealed).is_ok_and(|o| o.stop.is_damage() && o.plaintext.is_empty()),
            "a segment copied under another device's prefix opened there"
        );
        prop_assert!(
            matches!(header.check_placement(elsewhere, segment), Err(Misplaced::Author { .. })),
            "found under another device and not reported"
        );
        prop_assert!(
            matches!(
                header.check_placement(device.as_record_id(), segment.wrapping_add(1)),
                Err(Misplaced::Segment { .. })
            ),
            "found under another number and not reported"
        );
        Ok(())
    });
    if let Err(error) = result {
        panic!("segment reader: {error}");
    }

    let reach = reach.into_inner();
    eprintln!("segment reader: {reach:?}");
    // Floors: the multi-chunk path, a cut on a boundary and a cut inside a chunk, and a damaged
    // object that still yields records — the case where "a prefix, and nothing else" constrains.
    assert!(reach.multi_chunk * 10 >= reach.cases, "multi-chunk segments: {reach:?}");
    assert!(reach.cut_on_a_boundary * 20 >= reach.cases, "cuts on a chunk boundary: {reach:?}");
    assert!(reach.cut_inside_a_chunk * 10 >= reach.cases, "cuts inside a chunk: {reach:?}");
    assert!(reach.damaged_but_yielding * 50 >= reach.cases, "damaged but yielding: {reach:?}");
}

/// A key near a real one. Half are exactly what the writer formats; the rest are wrong in exactly
/// ONE part — the device uuid upper-cased, de-hyphenated or one character long; the stem
/// respelled; the number unpadded, too wide, or an iCloud conflict copy's "000042 2"; the suffix
/// doubled, upper-cased, missing or a leftover `.tmp`; a blob name upper-cased or of odd length.
/// One wrong part at a time is the near-miss a lenient parser aliases, and it is what a uniform
/// random string almost never produces.
#[derive(Debug, Clone)]
enum Wrong {
    Nothing,
    Device(u8),
    Stem(u8),
    Number(u8),
    Suffix(u8),
}

fn arb_wrong() -> impl Strategy<Value = Wrong> {
    prop_oneof![
        8 => Just(Wrong::Nothing),
        2 => (0u8..3).prop_map(Wrong::Device),
        2 => (0u8..3).prop_map(Wrong::Stem),
        2 => (0u8..3).prop_map(Wrong::Number),
        2 => (0u8..4).prop_map(Wrong::Suffix),
    ]
}

fn build_key(shape: u8, device: [u8; 16], series: Series, number: u32, blob: &[u8], wrong: &Wrong) -> String {
    let mut uuid = DeviceUuid::from_bytes(device).as_str().to_owned();
    let mut stem = series.stem().to_owned();
    let mut digits = format!("{:06}", number % 1_000_000);
    let mut suffix = ".dibs".to_owned();
    let mut hex: String = blob.iter().map(|b| format!("{b:02x}")).collect();
    match wrong {
        Wrong::Nothing => {}
        Wrong::Device(0) => uuid = uuid.to_uppercase(),
        Wrong::Device(1) => uuid = uuid.replacen('-', "", 1),
        Wrong::Device(_) => uuid.push('0'),
        Wrong::Stem(0) => stem = stem.to_uppercase(),
        Wrong::Stem(1) => stem.push('s'),
        Wrong::Stem(_) => stem = format!("x{stem}"),
        Wrong::Number(0) => digits = format!("{}", number % 100_000),
        Wrong::Number(1) => digits = format!("{}", 1_000_000 + number % 9_000_000),
        Wrong::Number(_) => digits = format!("{digits} 2"),
        Wrong::Suffix(0) => suffix = ".dibs.tmp".to_owned(),
        Wrong::Suffix(1) => suffix = ".DIBS".to_owned(),
        Wrong::Suffix(2) => suffix = String::new(),
        Wrong::Suffix(_) => suffix = ".dibs.dibs".to_owned(),
    }
    match shape % 4 {
        0 => format!("devices/{uuid}/{stem}-{digits}{suffix}"),
        1 => format!("devices/{uuid}/registry{suffix}"),
        3 => format!("devices/{uuid}/retired{suffix}"),
        _ => {
            // For a blob, the "stem" mistakes become the blob's own: upper case, and an odd length.
            // A device mistake stays the device's: the blob is under its Mac (providers.md R15).
            match wrong {
                Wrong::Stem(0) => hex = hex.to_uppercase(),
                Wrong::Stem(_) => hex.push('a'),
                _ => {}
            }
            format!("devices/{uuid}/blobs/{hex}{suffix}")
        }
    }
}

fn arb_key() -> impl Strategy<Value = String> {
    let near = (
        0u8..4,
        any::<[u8; 16]>(),
        prop::sample::select(Series::all().to_vec()),
        any::<u32>(),
        prop::collection::vec(any::<u8>(), 1..=32),
        arb_wrong(),
    )
        .prop_map(|(shape, device, series, number, blob, wrong)| {
            build_key(shape, device, series, number, &blob, &wrong)
        });
    prop_oneof![9 => near, 1 => ".{0,80}"]
}

/// The key parser: never a panic, and one spelling per object. A listing is input from outside — a
/// sync provider's conflict copy, a user's rename, a stray file — and a parser that accepted two
/// spellings of one key would let two names alias one object.
#[test]
fn a_key_the_reader_recognises_has_exactly_one_spelling() {
    let recognised = RefCell::new([0u64; 4]);
    let cases = RefCell::new(0u64);
    let mut runner = TestRunner::new(config(4096, 0x5157_0102));
    let result = runner.run(&arb_key(), |key| {
        *cases.borrow_mut() += 1;
        if let Some(shape) = keys::recognise(&key) {
            let (slot, respelled) = match &shape {
                Shape::Sealed { device, series, segment } => {
                    (0, keys::sealed_key(device, *series, *segment).expect("in range"))
                }
                Shape::Blob { device, name } => (1, keys::blob_key(device, name).expect("valid")),
                Shape::Registry { device } => (2, keys::registry_key(device)),
                Shape::Retired { device } => (3, keys::retired_key(device)),
            };
            recognised.borrow_mut()[slot] += 1;
            prop_assert_eq!(respelled, key, "two spellings for one object: {:?}", shape);
        }
        Ok(())
    });
    if let Err(error) = result {
        panic!("key parser: {error}");
    }
    let [sealed, blobs, registry, retired] = recognised.into_inner();
    let cases = cases.into_inner();
    eprintln!("key parser: {cases} keys; recognised {sealed} sealed, {blobs} blobs, {registry} registry, {retired} retired");
    // Each shape reached, and declined near-misses too: a parser that accepted everything would pass
    // the spelling check vacuously only if it also respelled everything, and one that accepted
    // nothing would pass it over nothing.
    // About half the near keys are canonical and spread over four shapes, so each shape should be
    // recognised in roughly an eighth of the cases; a fifteenth is the floor.
    for (shape, count) in [("sealed", sealed), ("blob", blobs), ("registry", registry), ("retired", retired)] {
        assert!(count * 15 >= cases, "{shape} keys recognised: {count} of {cases}");
    }
    assert!((sealed + blobs + registry + retired) * 10 <= cases * 7, "and the near-misses are declined");
}
