//! The Nest's segment READER, end to end: the key a listing presents, the sealed object behind it,
//! the plaintext `crypto::open_prefix` recovers, the records `record::replay` frames out of that,
//! and the placement check against the key the object was found under.
//!
//! `sync_record` fuzzes the framing alone, over plaintext. This is the path a poll loop runs over
//! bytes another Mac — or a sync provider, or a stray file — put in the folder, and it reaches what
//! `sync_record` cannot: ciphertext cut mid-chunk or damaged, an object sealed with another Nest's
//! secret, a forgery wearing this Nest's key id, and a segment found under a key that does not
//! match its own header. `tests/sync_segment_reader.rs`
//! runs the same properties as a proptest in every `cargo test`.
//!
//! Properties:
//! - nothing panics, whatever the key or the bytes;
//! - one spelling per object: a key `keys::recognise` accepts is exactly the key the writer formats
//!   for what it recognised, so two listings cannot alias one object;
//! - the whole object opens to exactly its plaintext and replays to exactly its records, `Clean`
//!   if and only if it was sealed;
//! - cut anywhere short of its end, it opens to a PREFIX of its plaintext, replays to a prefix of its
//!   records byte for byte, is never called complete, and says more may arrive — a download in
//!   flight is never damage (`DIBS-M57`);
//! - more ciphertext never yields fewer records: a resume point only moves forward;
//! - one changed ciphertext byte is never the whole object and never yields a record that was not
//!   written;
//! - bytes nobody sealed with this Nest's secret never hand up a byte and are never complete;
//! - an object sealed with another Nest's secret is refused as a different key, and one wearing
//!   this Nest's key id over another secret's ciphertext — a FORGERY — yields nothing and is damage;
//! - the placement check passes under the segment's own key and names the mismatch under another
//!   device's or another number, and a segment copied under another prefix does not open there at
//!   all: the envelope binds the object's key into its encryption key. Authorship is the secret's:
//!   only a holder of it can seal an object that opens.
//!
//! The two secrets are generated once per process, so a saved crash reproduces its shape rather
//! than its exact ciphertext — sealing draws a fresh salt per object (`crypto.rs` says why) — and
//! every property above holds for any key pair.
#![no_main]

use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use dibs_lib::sync::crypto::{self, CryptoError, NestKey, Stop as Arrival};
use dibs_lib::sync::keys::{self, Series, Shape};
use dibs_lib::sync::record::{self, DeviceId, Misplaced, Stop, Write1};
use dibs_lib::sync::DeviceUuid;

#[derive(Debug, arbitrary::Arbitrary)]
struct Cut {
    /// Aimed within two bytes of a chunk boundary, or anywhere.
    aim: bool,
    at: u32,
    delta: i8,
}

impl Cut {
    fn resolve(&self, sealed: &[u8]) -> usize {
        let boundaries = chunk_boundaries(sealed);
        if self.aim && !boundaries.is_empty() {
            let boundary = boundaries[self.at as usize % boundaries.len()] as i64 + i64::from(self.delta % 3);
            boundary.clamp(0, sealed.len() as i64) as usize
        } else {
            self.at as usize % (sealed.len() + 1)
        }
    }
}

/// A key near a real one, built from parts: a uniform random string almost never holds a valid
/// device uuid, so a parser fed only those is barely exercised on the shapes that matter.
#[derive(Debug, arbitrary::Arbitrary)]
struct NearKey {
    shape: u8,
    device: [u8; 16],
    mangle: u8,
    stem: u8,
    number: u32,
    digits: u8,
    suffix: u8,
    blob: Vec<u8>,
}

impl NearKey {
    fn build(&self) -> String {
        let uuid = DeviceUuid::from_bytes(self.device).as_str().to_owned();
        let device = match self.mangle % 6 {
            0..=2 => uuid,
            3 => uuid.to_uppercase(),
            4 => uuid.replacen('-', "", 1),
            _ => format!("{uuid}0"),
        };
        let digits = match self.digits % 4 {
            0 => format!("{:06}", self.number % 1_000_000),
            1 => format!("{}", self.number % 100_000),
            2 => format!("{:06} {}", self.number % 1_000_000, self.number % 9 + 1),
            _ => format!("{}", self.number),
        };
        let stem = ["log", "snapshot", "keys", "LOG", "logs", "Log"][usize::from(self.stem % 6)];
        let suffix = [".dibs", ".dibs.tmp", ".DIBS", "", ".dibs.dibs"][usize::from(self.suffix % 5)];
        match self.shape % 4 {
            0 => format!("devices/{device}/{stem}-{digits}{suffix}"),
            1 => format!("devices/{device}/registry{suffix}"),
            3 => format!("devices/{device}/retired{suffix}"),
            _ => {
                let hex: String = self.blob.iter().map(|b| format!("{b:02x}")).collect();
                format!("devices/{device}/blobs/{hex}{suffix}")
            }
        }
    }
}

/// Where the envelope's chunks end in a sealed object, and where the first begins: after the 56-byte
/// header, every 64 KiB of plaintext plus its 16-byte tag.
fn chunk_boundaries(sealed: &[u8]) -> Vec<usize> {
    let start = crypto::HEADER_BYTES;
    let wire_chunk = crypto::CHUNK_PLAINTEXT_BYTES + crypto::CHUNK_TAG_BYTES;
    std::iter::once(start)
        .chain((1..).map(|k| start + k * wire_chunk).take_while(|b| *b < sealed.len()))
        .collect()
}

/// One spelling per object: anything `recognise` accepts is exactly what the writer formats for it.
fn assert_one_spelling(key: &str) {
    if let Some(shape) = keys::recognise(key) {
        let respelled = match &shape {
            Shape::Sealed { device, series, segment } => {
                keys::sealed_key(device, *series, *segment).expect("a recognised number is in range")
            }
            Shape::Blob { device, name } => keys::blob_key(device, name).expect("a recognised blob name is valid"),
            Shape::Registry { device } => keys::registry_key(device),
            Shape::Retired { device } => keys::retired_key(device),
        };
        assert_eq!(respelled, key, "two spellings for one object: {shape:?}");
    }
}

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    /// A key as a listing might present it, raw and built near a real one.
    key: String,
    near: NearKey,
    /// Bytes presented as an object.
    raw: Vec<u8>,
    author: [u8; 16],
    segment: u32,
    records: Vec<(u8, Vec<u8>)>,
    /// Each payload repeated 1-8 times, so a segment spans several 64 KiB chunks without
    /// the fuzzer having to write 64 KiB of input.
    stretch: u8,
    seal: bool,
    /// Two points the download had reached when a poll loop read it.
    cuts: (Cut, Cut),
    /// A changed byte: where, and what it is xored with.
    flip: (Cut, u8),
}

/// This Nest's secret, and another Nest's.
fn keys_pair() -> &'static (NestKey, NestKey) {
    static ONCE: OnceLock<(NestKey, NestKey)> = OnceLock::new();
    ONCE.get_or_init(|| (NestKey::generate().expect("random"), NestKey::generate().expect("random")))
}

fuzz_target!(|input: Input| {
    let (mine, theirs) = keys_pair();

    // The key, raw and near a real one. Anything recognised has exactly one spelling.
    assert_one_spelling(&input.key);
    assert_one_spelling(&input.near.build());

    // A real segment's key and plaintext.
    let segment = input.segment % (keys::MAX_SEGMENT + 1);
    let object = keys::log_key(&DeviceUuid::from_bytes(input.author), segment).expect("in range");

    // Hostile bytes under that key. They cannot authenticate to a secret minted in this process, so
    // this asks that the envelope reader never panics, never hands up a byte from a chunk that did
    // not authenticate, and never calls a forgery complete.
    if let Ok(opened) = crypto::open_prefix(mine, &object, &input.raw) {
        assert!(opened.plaintext.is_empty(), "bytes nobody sealed with this secret authenticated");
        assert_ne!(opened.stop, Arrival::Complete, "bytes nobody sealed were called a whole object");
    }

    let stretch = usize::from(input.stretch % 8) + 1;
    let writes: Vec<Write1> = input
        .records
        .iter()
        .map(|(kind, payload)| Write1::new(*kind, payload.repeat(stretch)))
        .collect();
    let Ok(plaintext) = record::encode_segment(DeviceId(input.author), segment, &writes, input.seal)
    else {
        return;
    };
    let sealed = crypto::seal(mine, &object, &plaintext).expect("seals");

    let opened = crypto::open_prefix(mine, &object, &sealed).expect("the whole object opens");
    assert_eq!(opened.stop, Arrival::Complete);
    assert_eq!(opened.plaintext, plaintext, "the whole object opens to exactly its plaintext");
    let whole = record::replay(&opened.plaintext);
    assert_eq!(whole.records.len(), writes.len(), "{:?}", whole.stop);
    for (n, (got, write)) in whole.records.iter().zip(&writes).enumerate() {
        assert_eq!((got.kind, &got.payload, got.ordinal), (write.kind, &write.payload, n as u32));
    }
    assert_eq!(whole.stop == Stop::Clean, input.seal, "{:?}", whole.stop);

    // A download in flight, read at two points: arrival at BOTH layers, never damage.
    let (a, b) = (input.cuts.0.resolve(&sealed), input.cuts.1.resolve(&sealed));
    let (early, late) = (a.min(b), a.max(b));
    let mut resumed = Vec::new();
    for cut in [early, late] {
        let opened = crypto::open_prefix(mine, &object, &sealed[..cut]).expect("a prefix of ours");
        assert!(
            plaintext.starts_with(&opened.plaintext),
            "a cut at {cut} of {} opened to bytes that are not a prefix of the plaintext",
            sealed.len()
        );
        let replay = record::replay(&opened.plaintext);
        assert!(whole.records.starts_with(&replay.records), "a cut at {cut} replayed records the whole did not have");
        if cut < sealed.len() {
            assert!(opened.stop.more_may_arrive() && !opened.stop.is_damage(), "a cut at {cut}: {:?}", opened.stop);
            assert!(
                replay.stop.more_may_arrive(),
                "a cut at {cut} of {} is {:?}: a download in flight is neither damage nor complete",
                sealed.len(),
                replay.stop
            );
        }
        resumed.push(replay.resume_point());
    }
    assert!(resumed[0] <= resumed[1], "more ciphertext yielded fewer records: {resumed:?}");

    // One changed byte.
    let mut damaged = sealed.clone();
    let at = input.flip.0.resolve(&sealed).min(damaged.len() - 1);
    damaged[at] ^= input.flip.1.max(1);
    if let Ok(opened) = crypto::open_prefix(mine, &object, &damaged) {
        assert_ne!(opened.stop, Arrival::Complete, "a changed byte at {at} of {} opened as the whole object", damaged.len());
        assert!(plaintext.starts_with(&opened.plaintext), "a changed byte at {at} handed up bytes never sealed");
        let replay = record::replay(&opened.plaintext);
        assert!(whole.records.starts_with(&replay.records), "a changed byte at {at} replayed a record never written");
    }

    // Another Nest's object, and a forgery wearing this Nest's key id.
    let foreign = crypto::seal(theirs, &object, &plaintext).expect("seals");
    assert_eq!(crypto::open_prefix(mine, &object, &foreign), Err(CryptoError::WrongKey));
    let mut forged = foreign;
    forged[8..16].copy_from_slice(&mine.key_id().0);
    let opened = crypto::open_prefix(mine, &object, &forged).expect("our key id");
    assert!(opened.plaintext.is_empty() && opened.stop.is_damage(), "a forgery opened: {:?}", opened.stop);

    // Placement: under its own key, under another device's, under another number.
    let header = whole.header.expect("a segment it wrote has a header");
    let Some(Shape::Sealed { device, series: Series::Log, segment: numbered }) = keys::recognise(&object) else {
        panic!("the writer's own key is not recognised: {object}");
    };
    assert_eq!(header.check_placement(device.as_record_id(), numbered), Ok(()));
    let elsewhere = DeviceId(input.author.map(|byte| byte ^ 0x5a));
    assert!(matches!(header.check_placement(elsewhere, numbered), Err(Misplaced::Author { .. })));
    assert!(matches!(
        header.check_placement(device.as_record_id(), numbered.wrapping_add(1)),
        Err(Misplaced::Segment { .. })
    ));
    let moved = keys::log_key(&DeviceUuid::from_bytes(elsewhere.0), numbered).expect("in range");
    let opened = crypto::open_prefix(mine, &moved, &sealed).expect("our key id");
    assert!(opened.plaintext.is_empty() && opened.stop.is_damage(), "a segment copied under another prefix opened there");
});
