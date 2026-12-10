//! The Nest's record framing: one segment's plaintext, encoded and replayed.
//!
//! This is the layer that makes `DIBS-M57`'s central promise keepable — "a clip
//! either arrives whole or has not arrived yet, and never that their history is
//! reported as damaged". Everything here is a pure function of its arguments:
//! no clock, no filesystem, no randomness, no platform API, no `#[cfg]`. It
//! compiles and behaves identically on macOS, Windows and Linux, which matters
//! because the sync engine is the one half of Dibs that is portable at all.
//!
//! # LAYOUT
//!
//! Little-endian throughout, written with explicit `to_le_bytes`/`from_le_bytes`
//! and never a `#[repr]` pun or a transmute, so the bytes are the same on a
//! big-endian target that does not exist yet. (The big-endian writes in
//! `capture/thumbnail.rs` are big-endian because the PNG specification says so,
//! not because this codebase has a convention. `DIBS-M57` open question 2 is
//! closed here, in favour of little.)
//!
//! ```text
//! SEGMENT HEADER — once per segment — 32 bytes
//!   0   6   magic             b"MGNEST"
//!   6   2   format            u16 LE, 1
//!   8  16   author_device_id  the writing device's uuid, RAW bytes, not the 36-char form
//!  24   4   segment           u32 LE, the NNNNNN in `log-NNNNNN.dibs`
//!  28   4   header_crc        u32 LE, CRC-32 over bytes 0..28
//!
//! RECORD HEADER — 14 bytes — repeated
//!   0   1   kind              1 clip · 2 tombstone · 3 field-edit · 4 item edit · 5 item removal · 6 alias claim
//!   1   1   flags             low nibble CRITICAL, high nibble ADVISORY; 0x00 in version 1
//!   2   4   length            u32 LE, the payload's byte count, NOT counting this header
//!   6   4   header_crc        u32 LE, CRC-32 over bytes 0..6 of THIS header
//!  10   4   payload_crc       u32 LE, CRC-32 over the `length` payload bytes
//!  14 len   payload
//!
//! SEAL TRAILER — 88 bytes — present iff the segment is complete
//!   0   8   magic             b"MGSEALED"
//!   8   4   record_count      u32 LE
//!  12   8   body_len          u64 LE, plaintext bytes from 32 to the start of this trailer
//!  20  64   signature         Ed25519 over (segment header ‖ body) — RESERVED, SEE BELOW
//!  84   4   trailer_crc       u32 LE, CRC-32 over bytes 0..84
//! ```
//!
//! # WHY TWO CHECKSUMS PER RECORD, WHICH IS THE ONE DECISION THAT MATTERS
//!
//! `DIBS-M57`'s own proposed layout carries a single 10-byte record header whose
//! one checksum covers "the 6 header bytes that precede it, then the payload".
//! That layout **cannot satisfy its own criteria**, and the repository already
//! proves it: `experiments/sync-container/model/src/framing.rs`, in
//! `two_criteria_demand_different_answers_for_identical_bytes`, constructs the
//! fixture for `DIBS-M57` criterion 3 (a corrupted length field must be reported
//! as damage, 0 records) and the fixture for `DIBS-M57` criterion 7 / `DIBS-496`
//! criterion 1 (a short tail must be reported as not-yet-arrived, every whole
//! record returned), asserts the two byte strings are **equal**, and passes.
//!
//! The reason is structural, not a question of implementation quality: a single
//! checksum covering the payload cannot be verified when the declared length
//! overruns, because the payload is the absent thing. So the reader is asked to
//! give two different answers for one input and has nothing to tell them apart.
//!
//! Splitting the checksum dissolves it. `header_crc` covers the six bytes that
//! declare the record, and nothing else, so `length` is verifiable **on its
//! own**:
//!
//!   * `header_crc` verifies and the payload is short  → `length` is authentic,
//!     so the bytes genuinely have not arrived: `TruncatedTail`.
//!   * `header_crc` fails                              → the declaration itself
//!     is wrong, which is damage: `Damaged`.
//!
//! The two fixtures now differ in four bytes and both criteria pass. The cost
//! is four bytes per record (0.4% of a 1,058-byte record) and one number in a
//! spec: **a 100-byte payload frames to 114 bytes, not 110**. `DIBS-M57`
//! criterion 1 currently forbids 114 — but for a different layout's reason
//! ("that is what a layout carrying a four-byte per-record magic gives"), so
//! this is a re-point rather than a weakening. It needs a ruling, and the
//! ruling has to land before the first byte reaches a user's folder, because a
//! segment already in an iCloud Drive cannot be re-framed afterwards.
//!
//! `payload_crc` is kept even though it is redundant against media corruption —
//! no plaintext byte reaches this layer without having passed a Poly1305 tag
//! over its whole 64 KiB `age` chunk, so a flipped payload byte is impossible
//! in transit. It stays for two reasons: `DIBS-496` criterion 2 ("a checksum that
//! does not match its bytes → exactly 2 records") is **unsatisfiable without
//! it**, and it catches the writer-side bug class `DIBS-M57` open question 5
//! names, where a writer checksums a buffer it then writes with a different
//! length.
//!
//! # WHY `Unsealed` IS A STOP STATE AND NOT A KIND OF `Clean`
//!
//! `age` has no append: `StreamWriter::finish` consumes `self` and writes the
//! final chunk with the last-chunk nonce flag set, so a published segment is
//! always a whole file. Combined with `DIBS-M58`'s `link(2)` publish, **a
//! half-written segment never exists in a Nest** — only a half-*downloaded*
//! one. So the trailer's absence always and only means "the rest has not
//! arrived".
//!
//! That makes one state load-bearing which neither design document has a row
//! for: a plaintext prefix that ends **exactly** on a record boundary with no
//! trailer. `age` hands up whole 64 KiB chunks, so a chunk boundary landing on
//! a record boundary is ordinary rather than exotic. Reporting it as
//! `Clean { sealed: false }` would tell the caller "you have all of it", and the
//! caller would advance its resume point past records that exist — a silent
//! loss of real history with no error anywhere. It is reported as
//! [`Stop::Unsealed`]: every record before it is valid and may be used, and the
//! segment must be read again later.
//!
//! # WHAT IS RESERVED, AND WHY IT NO LONGER NEEDS FILLING
//!
//! The trailer's 64 signature bytes are **written as zero and not verified**. They were reserved for
//! an Ed25519 signature, because segments were sealed with `age` to public recipients and anyone who
//! could write to the folder could forge one. That is closed one layer down instead: every object is
//! now sealed with authenticated encryption under a secret only the owner's Macs hold, with the
//! object's key bound into the encryption key (`sync/crypto.rs`). A segment that decrypts was written
//! by a holder of the secret, for this key, and nothing else does. The field stays reserved so the
//! format does not change; [`SealTrailer::is_signed`] is still the one place that reads it.
//!
//! The placement check is kept as a second line: the segment header carries its own author and
//! sequence, so a segment published under the wrong key by a buggy writer that HOLDS the secret is
//! still caught. See [`SegmentHeader::check_placement`], which the caller hands the expected values.

use std::fmt;

/// `b"MGNEST"`, the first six bytes of every segment.
pub const SEGMENT_MAGIC: &[u8; 6] = b"MGNEST";
/// `b"MGSEALED"`, the first eight bytes of the seal trailer.
pub const SEAL_MAGIC: &[u8; 8] = b"MGSEALED";
/// The framing version. Bumped **only** for a change to the header or trailer
/// layout — never for a new record kind, which is additive and must stay
/// readable by an older build (see [`Stop::UnsupportedFormat`]).
pub const FORMAT_VERSION: u16 = 1;

/// Segment header width, frozen at 32 bytes for format 1.
pub const SEGMENT_HEADER_BYTES: usize = 32;
/// Record header width. 14, not `DIBS-M57`'s 10 — see the module comment.
pub const RECORD_HEADER_BYTES: usize = 14;
/// Seal trailer width, including the 64 reserved signature bytes.
pub const SEAL_TRAILER_BYTES: usize = 88;
/// Device ids are uuid-shaped, so 16 raw bytes on the wire rather than 36 of hex.
pub const DEVICE_ID_BYTES: usize = 16;

/// `DIBS-M57`'s ceiling on a declared payload length: 1 MiB. Its entire job is
/// to let a reader refuse a declared length **before allocating for it**, so a
/// corrupted four-byte field cannot ask for 4 GiB.
pub const MAX_RECORD_BYTES: u32 = 1024 * 1024;

/// The low nibble of `flags`: a bit here changes how the payload must be read,
/// so a reader that does not know the bit must not claim to have understood the
/// record.
pub const FLAGS_CRITICAL_MASK: u8 = 0x0F;

/// Record kinds defined in format 1. Values 7 and above are unallocated; see
/// [`Record::interpreted`]. The payload of each is `sync/codec.rs`'s.
pub const KIND_CLIP: u8 = 1;
/// A deletion, hash-keyed.
pub const KIND_TOMBSTONE: u8 = 2;
/// A single user-edited field of a clip and its stamp.
pub const KIND_FIELD_EDIT: u8 = 3;
/// One field of one item in a named collection: a note, a chosen setting — and, later, through
/// this same kind, a board or a snippet. A new collection is a new name, not a new kind.
///
/// Kinds 4 and 5 were reserved as "settings" and "snippet" before anything was written with them;
/// no Nest holds either, so they are re-allocated here rather than left as two kinds for one shape.
pub const KIND_ITEM_EDIT: u8 = 4;
/// An item removed from its collection.
pub const KIND_ITEM_REMOVAL: u8 = 5;
/// A pin-alias claim keyed on the letter (`merge::AliasClaim`), the kind `merge.rs` proposed.
pub const KIND_ALIAS_CLAIM: u8 = 6;

// ---------------------------------------------------------------------------
// CRC-32
// ---------------------------------------------------------------------------

/// CRC-32 over several slices as though they were concatenated.
///
/// The reflected polynomial `0xEDB8_8320` — the same constant, and the same
/// bitwise shape, as `capture::thumbnail::crc32`. That function is **private**
/// (`fn crc32` at `capture/thumbnail.rs:454`, not `pub fn`) and stays private,
/// so this is a deliberate second copy rather than a missed reuse. Making it
/// `pub(crate)` would be an edit to `capture/`, which this wave does not own.
/// Both copies carry the same independent known-answer vector, so they cannot
/// drift without a test going red.
fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for part in parts {
        for &byte in *part {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 0 {
                    crc >> 1
                } else {
                    (crc >> 1) ^ 0xEDB8_8320
                };
            }
        }
    }
    !crc
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// A device's uuid as it appears on the wire: 16 raw bytes.
///
/// `Debug` prints the canonical hyphenated lowercase form, because a device id
/// is not a secret and a reader staring at 16 decimal numbers cannot match it
/// against a directory name. Lowercase is not cosmetic: design §16.3 rules
/// every name emitted into the Nest lowercase-only, because on a
/// case-insensitive volume two spellings are one object and the first write's
/// bytes are gone with no error.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct DeviceId(pub [u8; DEVICE_ID_BYTES]);

impl DeviceId {
    /// The raw bytes, as written.
    pub fn as_bytes(&self) -> &[u8; DEVICE_ID_BYTES] {
        &self.0
    }

    /// The canonical hyphenated lowercase uuid form, 36 characters.
    pub fn to_hyphenated(self) -> String {
        let h: Vec<String> = self.0.iter().map(|b| format!("{b:02x}")).collect();
        let h = h.concat();
        format!(
            "{}-{}-{}-{}-{}",
            &h[0..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..32]
        )
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId({})", self.to_hyphenated())
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hyphenated())
    }
}

/// One record, as the reader recovered it.
#[derive(Clone, PartialEq, Eq)]
pub struct Record {
    /// The `kind` byte, uninterpreted. Not an enum: `DIBS-M57` criterion 6
    /// requires an unknown kind to be **returned and reported**, not dropped,
    /// and an enum with an `Unknown(u8)` arm would be the same thing spelled
    /// twice. The record enum proper is a later stream's.
    pub kind: u8,
    /// The `flags` byte, uninterpreted.
    pub flags: u8,
    /// The payload bytes, exactly `length` of them.
    pub payload: Vec<u8>,
    /// Zero-based position in this segment. With the author and the segment
    /// number — both of which the reader already has, two from the object's key
    /// and this one from the replay — it forms the `(device, segment, ordinal)`
    /// record identity that `DIBS-M62` criterion 3's idempotence needs. Nothing
    /// is added to the wire for it.
    ///
    /// An **uninterpreted record still consumes an ordinal**. If a later build
    /// starts understanding kind 6 and renumbers, every resume point and every
    /// idempotence key in every Nest shifts at once.
    pub ordinal: u32,
    /// `false` when this build does not know how to read the payload — an
    /// unallocated `kind`, or a `flags` bit set in the critical nibble. The
    /// record is still returned, still counted, and still consumes an ordinal;
    /// the caller must carry it forward rather than interpret or drop it.
    pub interpreted: bool,
}

impl fmt::Debug for Record {
    /// Prints the payload's **length**, never its bytes. A clip payload holds
    /// the user's clipboard, and a record the user marked secret is still
    /// plaintext at this layer: the hiding happens in the merge and the apply,
    /// not in the framing. A derived `Debug` here would put the contents of a
    /// hidden clip into any log line that formatted a `Replay`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Record")
            .field("kind", &self.kind)
            .field("flags", &self.flags)
            .field("payload", &format_args!("<{} bytes>", self.payload.len()))
            .field("ordinal", &self.ordinal)
            .field("interpreted", &self.interpreted)
            .finish()
    }
}

/// The parsed segment header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentHeader {
    /// The device that wrote this segment, by its own account.
    pub author: DeviceId,
    /// The segment number this file claims to be, which must equal the
    /// `NNNNNN` in its key.
    pub segment: u32,
    /// The framing version. Always [`FORMAT_VERSION`] in a header this module
    /// returned; a different value stops the replay before the header is built.
    pub format: u16,
}

/// Why a segment is not where it says it is. Both arms are `DIBS-M72`'s
/// `DeviceIdentityConflict`: two Macs that both believe they are the same
/// device publish the same key, and this is the half of the detection that
/// needs no signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Misplaced {
    /// The header's author is not the device whose directory this was found in.
    Author { declared: DeviceId, found_under: DeviceId },
    /// The header's segment number is not the one in the filename, so the file
    /// was renamed or copied.
    Segment { declared: u32, found_under: u32 },
}

impl SegmentHeader {
    /// Cross-check this header against the key the segment was read from.
    ///
    /// The expected values are **parameters** rather than something this module
    /// parses, because turning `devices/<uuid>/log-NNNNNN.dibs` into a uuid and
    /// a number is `sync/keys.rs`'s single job, and design §16.3 wants exactly
    /// one module composing and decomposing remote keys.
    pub fn check_placement(
        &self,
        found_under: DeviceId,
        segment: u32,
    ) -> Result<(), Misplaced> {
        if self.author != found_under {
            return Err(Misplaced::Author {
                declared: self.author,
                found_under,
            });
        }
        if self.segment != segment {
            return Err(Misplaced::Segment {
                declared: self.segment,
                found_under: segment,
            });
        }
        Ok(())
    }
}

/// The parsed seal trailer: the proof a segment is complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SealTrailer {
    /// How many records the writer put in this segment, including any the
    /// reader could not interpret. A writer and a reader of different vintages
    /// must agree on this or one of them is wrong about a complete segment.
    pub record_count: u32,
    /// Plaintext bytes from the end of the segment header to the start of this
    /// trailer.
    pub body_len: u64,
    /// Ed25519 over (segment header ‖ body). **Reserved**: written as zero and
    /// not verified by this wave. See the module comment.
    pub signature: [u8; 64],
}

impl SealTrailer {
    /// Whether the reserved signature field holds anything. All-zero means
    /// unsigned — no message has an all-zero Ed25519 signature, so the
    /// sentinel cannot be confused with a real one.
    pub fn is_signed(&self) -> bool {
        self.signature.iter().any(|&b| b != 0)
    }
}

/// What permanently wrong thing the reader found.
///
/// Typed rather than a `String`, so a caller can branch on it and a test can
/// assert it without matching prose. The prototype used a `String` here and its
/// own tests had to compare sentences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Damage {
    /// The first six bytes are not `b"MGNEST"`. Not one of ours at all.
    SegmentMagic,
    /// The segment header's own CRC failed, so nothing in it can be trusted —
    /// including the author and the segment number that the placement check
    /// would otherwise compare.
    SegmentHeaderChecksum,
    /// A record header's CRC failed, so its `kind`, `flags` and `length` are
    /// all unreliable. All 14 bytes were present, so this is not arrival.
    RecordHeaderChecksum,
    /// A record's payload did not match the checksum its verified header
    /// declared. Under `age` this cannot be media corruption, so it is a writer
    /// bug — but it is still permanently wrong.
    PayloadChecksum,
    /// A verified header declared more than [`MAX_RECORD_BYTES`]. Refused
    /// before allocating.
    DeclaredLengthExceedsMaximum { declared: u32 },
    /// A sealed segment ended mid-record. The trailer proves every byte is
    /// here, so the shortfall is not arrival — a writer wrote a fragment.
    ShortfallInSealedSegment { declared: u32, available: usize },
    /// A sealed segment ended with fewer than 14 bytes left over.
    FragmentInSealedSegment { available: usize },
    /// A trailer-shaped tail whose own CRC failed.
    TrailerChecksum,
    /// The trailer's record count does not match what the replay found.
    TrailerRecordCount { declared: u32, replayed: u32 },
}

/// Why the reader stopped.
///
/// The distinction between [`Stop::TruncatedTail`] and [`Stop::Damaged`] is the
/// whole subject of `DIBS-M57`. A reader that conflates them turns "your clip is
/// still uploading" into "your history is corrupt", which is the one thing the
/// row exists to prevent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// Every byte was consumed and the seal trailer verified: this segment is
    /// complete and will never change. The only state in which a caller may
    /// retire a segment from its poll set.
    Clean,
    /// Every byte parsed as whole, verified records, and there is no seal
    /// trailer. The records are good; the segment is **not** known to be
    /// complete and must be read again. See the module comment for why this is
    /// not a flavour of [`Stop::Clean`].
    Unsealed { at_offset: usize },
    /// The segment ends mid-record and no trailer says otherwise. Normal, and
    /// not an error: the rest has not arrived. Every record before `at_offset`
    /// is valid.
    TruncatedTail { at_offset: usize, missing_bytes: usize },
    /// Permanently wrong at this offset. Every record before it is still valid
    /// and still returned.
    Damaged { at_offset: usize, reason: Damage },
    /// A device from the future wrote this. A deliberately different answer
    /// from both damage and a truncated tail — nothing is wrong and nothing is
    /// missing, this build simply cannot read it, and the honest thing is to
    /// say so and leave the file alone rather than to report the user's history
    /// as broken.
    UnsupportedFormat { got: u16 },
}

impl Stop {
    /// Whether the caller should expect more bytes for this segment later.
    ///
    /// `true` for a truncated tail and for an unsealed prefix; `false` for
    /// clean, damaged and unreadable-format. This is the predicate a poll loop
    /// wants and the one it is most likely to get wrong by matching only
    /// `TruncatedTail`.
    pub fn more_may_arrive(&self) -> bool {
        matches!(self, Stop::TruncatedTail { .. } | Stop::Unsealed { .. })
    }

    /// Whether this is a permanent fault worth telling a human about. A
    /// truncated tail is not, which is the point.
    pub fn is_damage(&self) -> bool {
        matches!(self, Stop::Damaged { .. })
    }
}

/// The result of replaying one segment's plaintext.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay {
    /// The header, if 32 bytes were present and verified and the format was
    /// readable. `None` means `stop` says why.
    pub header: Option<SegmentHeader>,
    /// Every record that wholly arrived and verified, in segment order.
    pub records: Vec<Record>,
    /// The trailer, if the segment is sealed.
    pub trailer: Option<SealTrailer>,
    /// Why the reader stopped.
    pub stop: Stop,
    /// How many payload bytes this call copied out of the input.
    ///
    /// Exists so `DIBS-M57` criterion 4 is **assertable** rather than merely
    /// believed: a segment whose record declares more than
    /// [`MAX_RECORD_BYTES`] must leave this at 0, proving the length was
    /// refused before it was honoured. A test that only checked the returned
    /// record count would pass for a reader that allocated a gigabyte first.
    pub allocated_bytes: usize,
}

impl Replay {
    /// How many records arrived, including uninterpreted ones.
    pub fn record_count(&self) -> u32 {
        self.records.len() as u32
    }

    /// The number of records this segment contributes to a resume point.
    ///
    /// `DIBS-M67` criterion 2 takes the resume point from the record **count**,
    /// not a byte offset: a 10-record log whose 10th record is truncated
    /// resumes at 9, "and it is not 10". That is exactly `records.len()`,
    /// whatever the stop state — which is why this is a one-line method rather
    /// than arithmetic repeated at each call site.
    pub fn resume_point(&self) -> u32 {
        self.record_count()
    }
}

/// Why a segment could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// A payload exceeded [`MAX_RECORD_BYTES`]. The writer refuses rather than
    /// emitting a record no conforming reader will accept.
    PayloadTooLarge { ordinal: usize, len: usize },
    /// A `flags` byte had a bit set that format 1 does not define. Readers are
    /// forgiving of this by design (see [`Record::interpreted`]); writers must
    /// not be, or the forgiveness is load-bearing for our own bugs.
    UndefinedFlags { ordinal: usize, flags: u8 },
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::PayloadTooLarge { ordinal, len } => write!(
                f,
                "record {ordinal} has a {len}-byte payload, over the {MAX_RECORD_BYTES}-byte maximum"
            ),
            EncodeError::UndefinedFlags { ordinal, flags } => write!(
                f,
                "record {ordinal} sets flags {flags:#04x}, and format 1 defines none"
            ),
        }
    }
}

impl std::error::Error for EncodeError {}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

/// Frame one record: a 14-byte header and its payload.
///
/// Public because it is the unit `DIBS-M57` criterion 1 measures, and because a
/// writer that accumulates toward a segment-roll threshold needs to know a
/// record's framed size before it commits to including it.
pub fn frame_record(kind: u8, flags: u8, payload: &[u8]) -> Result<Vec<u8>, EncodeError> {
    frame_record_at(0, kind, flags, payload)
}

fn frame_record_at(
    ordinal: usize,
    kind: u8,
    flags: u8,
    payload: &[u8],
) -> Result<Vec<u8>, EncodeError> {
    if payload.len() > MAX_RECORD_BYTES as usize {
        return Err(EncodeError::PayloadTooLarge {
            ordinal,
            len: payload.len(),
        });
    }
    if flags != 0 {
        return Err(EncodeError::UndefinedFlags { ordinal, flags });
    }

    let length = payload.len() as u32;
    let mut head = [0u8; 6];
    head[0] = kind;
    head[1] = flags;
    head[2..6].copy_from_slice(&length.to_le_bytes());

    let mut out = Vec::with_capacity(RECORD_HEADER_BYTES + payload.len());
    out.extend_from_slice(&head);
    out.extend_from_slice(&crc32(&[&head]).to_le_bytes());
    out.extend_from_slice(&crc32(&[payload]).to_le_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Build the 32-byte segment header.
pub fn frame_segment_header(author: DeviceId, segment: u32) -> Vec<u8> {
    let mut head = [0u8; SEGMENT_HEADER_BYTES - 4];
    head[0..6].copy_from_slice(SEGMENT_MAGIC);
    head[6..8].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
    head[8..24].copy_from_slice(author.as_bytes());
    head[24..28].copy_from_slice(&segment.to_le_bytes());

    let mut out = Vec::with_capacity(SEGMENT_HEADER_BYTES);
    out.extend_from_slice(&head);
    out.extend_from_slice(&crc32(&[&head]).to_le_bytes());
    out
}

/// One record to write, before it is framed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write1 {
    /// One of the `KIND_*` constants.
    pub kind: u8,
    /// The payload bytes.
    pub payload: Vec<u8>,
}

impl Write1 {
    /// A record of `kind` carrying `payload`.
    pub fn new(kind: u8, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            kind,
            payload: payload.into(),
        }
    }
}

/// Encode a whole segment's plaintext.
///
/// `seal` writes the trailer, which declares the segment complete and
/// unchangeable. Because `age` cannot append and `DIBS-M58` publishes by
/// `link(2)` of a finished temporary, **every segment published to a Nest is
/// sealed**; an unsealed encoding is only useful to a test or to a writer still
/// accumulating in memory. The signature is written as zero — see the module
/// comment.
pub fn encode_segment(
    author: DeviceId,
    segment: u32,
    records: &[Write1],
    seal: bool,
) -> Result<Vec<u8>, EncodeError> {
    let mut out = frame_segment_header(author, segment);
    let body_start = out.len();

    for (ordinal, rec) in records.iter().enumerate() {
        let framed = frame_record_at(ordinal, rec.kind, 0, &rec.payload)?;
        out.extend_from_slice(&framed);
    }

    if seal {
        let body_len = (out.len() - body_start) as u64;
        let mut t = [0u8; SEAL_TRAILER_BYTES - 4];
        t[0..8].copy_from_slice(SEAL_MAGIC);
        t[8..12].copy_from_slice(&(records.len() as u32).to_le_bytes());
        t[12..20].copy_from_slice(&body_len.to_le_bytes());
        // t[20..84] is the reserved signature, left zero: unsigned.
        out.extend_from_slice(&t);
        out.extend_from_slice(&crc32(&[&t]).to_le_bytes());
    }

    Ok(out)
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

fn u16_le(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

fn u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn u64_le(b: &[u8]) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[0..8]);
    u64::from_le_bytes(a)
}

fn damaged(header: Option<SegmentHeader>, at_offset: usize, reason: Damage) -> Replay {
    Replay {
        header,
        records: Vec::new(),
        trailer: None,
        stop: Stop::Damaged { at_offset, reason },
        allocated_bytes: 0,
    }
}

/// Try to read the last [`SEAL_TRAILER_BYTES`] of `bytes` as a seal trailer.
///
/// Returns `Some` only when the tail is trailer-shaped, its own CRC verifies,
/// **and** its `body_len` agrees with where the trailer sits. That third check
/// is what stops a record payload whose last 88 bytes happen to begin with
/// `b"MGSEALED"` from being mistaken for a trailer: the payload would also have
/// to carry a correct CRC over itself and a correct length for its own
/// position.
///
/// It makes a **positive identification or none**, and never reports damage.
/// That is deliberate and was a bug here first. A trailer-shaped tail that does
/// not verify has two completely different causes — a record payload that
/// happens to contain these bytes, which is harmless, or a genuinely corrupt
/// trailer, which is not — and the tail's bytes alone cannot tell them apart.
/// What *can* tell them apart is **position**: a real trailer begins exactly at
/// a record boundary and a payload's contents never do. Only the replay knows
/// where the record boundaries are, so only the replay may call it damage. See
/// the trailer branch in [`replay`].
fn read_trailer(bytes: &[u8]) -> Option<(SealTrailer, usize)> {
    if bytes.len() < SEGMENT_HEADER_BYTES + SEAL_TRAILER_BYTES {
        return None;
    }
    let start = bytes.len() - SEAL_TRAILER_BYTES;
    let t = &bytes[start..];
    if &t[0..8] != SEAL_MAGIC {
        return None;
    }
    if crc32(&[&t[0..SEAL_TRAILER_BYTES - 4]]) != u32_le(&t[SEAL_TRAILER_BYTES - 4..]) {
        return None;
    }
    let body_len = u64_le(&t[12..20]);
    if body_len != (start - SEGMENT_HEADER_BYTES) as u64 {
        return None;
    }
    let mut signature = [0u8; 64];
    signature.copy_from_slice(&t[20..84]);
    Some((
        SealTrailer {
            record_count: u32_le(&t[8..12]),
            body_len,
            signature,
        },
        start,
    ))
}

/// Whether `tail` begins with [`SEAL_MAGIC`], or with a prefix of it when the
/// tail is shorter than the magic.
///
/// Called only at a record boundary, where a record header can never look like
/// this: the first two bytes would have to be `kind = 0x4D` and
/// `flags = 0x47`, and `0x47` sets three bits in the critical nibble, so no
/// conforming writer can emit it ([`frame_record`] rejects any nonzero `flags`).
fn looks_like_trailer_start(tail: &[u8]) -> bool {
    let n = tail.len().min(SEAL_MAGIC.len());
    n > 0 && tail[..n] == SEAL_MAGIC[..n]
}

/// Replay one segment's plaintext into the records that verified and a typed
/// reason the reader stopped.
///
/// Never returns an error and never panics: a truncated tail is a **result**,
/// not a failure, and so is damage. The caller gets every record that wholly
/// arrived in both cases.
///
/// The reader **stops at the first record that does not verify and never
/// resynchronises.** There is no per-record magic to hunt for, deliberately:
/// scanning forward over bytes that could not be verified is how a reader
/// invents history. `DIBS-496` criterion 2 asserts exactly this — a four-record
/// segment with a bad third record yields two records, and specifically not a
/// resume at the fourth.
///
/// Carrying an **uninterpreted** record forward is not resynchronisation and is
/// required rather than merely allowed. Its header CRC verified, its length
/// verified and its payload CRC verified, so the next record's offset is known
/// by arithmetic over twice-authenticated bytes. Nothing is guessed. The
/// forbidden thing is skipping a record whose checksum *failed*; the required
/// thing is carrying a record whose checksum *passed* and whose meaning is
/// unknown.
pub fn replay(bytes: &[u8]) -> Replay {
    // The magic is checked as soon as enough of it is present, because "not one
    // of ours" is a real and permanent answer that does not improve by waiting.
    let magic_available = bytes.len().min(SEGMENT_MAGIC.len());
    if bytes[..magic_available] != SEGMENT_MAGIC[..magic_available] {
        return damaged(None, 0, Damage::SegmentMagic);
    }

    // Too short to hold a header yet. THIS IS ARRIVAL, NOT DAMAGE, and an
    // earlier version of this function got it wrong in the single most
    // consequential place it could.
    //
    // `age` hands up whole 64 KiB chunks and nothing of a partial one, so a
    // segment that is still downloading yields **zero** plaintext bytes until
    // its first chunk completes. An ordinary segment is far smaller than
    // one chunk — five clips measured at 5,410 bytes — so for ordinary traffic
    // *every* partially-downloaded segment arrives here with 0 bytes. Reporting
    // that as damage told the user their history was corrupt for the entire
    // time their own upload was in flight: precisely the outcome `DIBS-M57`'s
    // "never that their history is reported as damaged" exists to forbid.
    //
    // An object that never completes is a stalled provider, which is
    // `DIBS-M72`'s `ProviderStalled` and belongs to the device-and-Nest layer,
    // not to a per-segment damage verdict. Found by composing this module with
    // `sync/crypto.rs` over the whole cut space; neither module's own tests
    // could see it.
    if bytes.len() < SEGMENT_HEADER_BYTES {
        return Replay {
            header: None,
            records: Vec::new(),
            trailer: None,
            stop: Stop::TruncatedTail {
                at_offset: 0,
                missing_bytes: SEGMENT_HEADER_BYTES - bytes.len(),
            },
            allocated_bytes: 0,
        };
    }

    // Format is read BEFORE the header CRC is checked, and the order is
    // load-bearing in the one direction that is easy to get backwards. A future
    // format may lay its header out differently and put its CRC somewhere else,
    // so there is no CRC this build could verify for it. Bytes 0..8 and the
    // placement of a format-1 CRC at 28..32 are therefore frozen for all
    // versions: magic and format are the only fields any build may read from
    // any other build's segment.
    let format = u16_le(&bytes[6..8]);
    if format != FORMAT_VERSION {
        return Replay {
            header: None,
            records: Vec::new(),
            trailer: None,
            stop: Stop::UnsupportedFormat { got: format },
            allocated_bytes: 0,
        };
    }

    if crc32(&[&bytes[0..SEGMENT_HEADER_BYTES - 4]])
        != u32_le(&bytes[SEGMENT_HEADER_BYTES - 4..SEGMENT_HEADER_BYTES])
    {
        return damaged(None, 0, Damage::SegmentHeaderChecksum);
    }

    let mut author = [0u8; DEVICE_ID_BYTES];
    author.copy_from_slice(&bytes[8..24]);
    let header = SegmentHeader {
        author: DeviceId(author),
        segment: u32_le(&bytes[24..28]),
        format,
    };

    let (trailer, body_end) = match read_trailer(bytes) {
        Some((t, start)) => (Some(t), start),
        None => (None, bytes.len()),
    };
    let sealed = trailer.is_some();

    let mut records: Vec<Record> = Vec::new();
    let mut allocated_bytes = 0usize;
    let mut off = SEGMENT_HEADER_BYTES;
    let mut ordinal = 0u32;

    macro_rules! stop_with {
        ($stop:expr) => {
            return Replay {
                header: Some(header),
                records,
                trailer,
                stop: $stop,
                allocated_bytes,
            }
        };
    }

    loop {
        let remaining = body_end - off;
        if remaining == 0 {
            break;
        }
        // Is this record boundary in fact where the seal trailer begins?
        //
        // THIS BRANCH IS A BUG FIX, and the bug it fixes is the exact failure
        // `DIBS-M57` exists to prevent. `read_trailer` only recognises a trailer
        // in the last 88 bytes of the input, so a download cut *part-way
        // through* the trailer leaves a 1..87-byte remainder at a record
        // boundary — and the first version of this loop read those bytes as a
        // record header, failed its CRC, and reported a perfectly healthy
        // partially-downloaded segment as **damage**. A 6-record segment cut at
        // 670 of 744 bytes reported `Damaged { RecordHeaderChecksum }`: the
        // user's history declared corrupt because their upload was 90% done.
        // Caught by `property_a_prefix_of_a_sealed_segment_is_always_retryable`.
        let is_trailer_position = looks_like_trailer_start(&bytes[off..body_end]);
        if is_trailer_position {
            if !sealed && remaining < SEAL_TRAILER_BYTES {
                // The trailer itself is still arriving. Every record is good.
                stop_with!(Stop::TruncatedTail {
                    at_offset: off,
                    missing_bytes: SEAL_TRAILER_BYTES - remaining,
                });
            }
            // A full-width trailer sitting at a record boundary that
            // `read_trailer` refused: its CRC or its `body_len` is wrong. Here,
            // and only here, that is damage rather than a coincidence, because
            // position has ruled out a payload.
            stop_with!(Stop::Damaged {
                at_offset: off,
                reason: Damage::TrailerChecksum,
            });
        }

        if remaining < RECORD_HEADER_BYTES {
            // A fragment. In a sealed segment every byte is present, so a
            // fragment is a writer bug; in an unsealed one it is the ordinary
            // mid-download state.
            if sealed {
                stop_with!(Stop::Damaged {
                    at_offset: off,
                    reason: Damage::FragmentInSealedSegment {
                        available: remaining
                    },
                });
            }
            stop_with!(Stop::TruncatedTail {
                at_offset: off,
                missing_bytes: RECORD_HEADER_BYTES - remaining,
            });
        }

        let head = &bytes[off..off + 6];
        if crc32(&[head]) != u32_le(&bytes[off + 6..off + 10]) {
            // All 14 bytes are here, so this is not arrival. The declaration
            // itself is wrong — which, under a split checksum, is the one
            // question a short tail can no longer be confused with.
            stop_with!(Stop::Damaged {
                at_offset: off,
                reason: Damage::RecordHeaderChecksum,
            });
        }

        let kind = head[0];
        let flags = head[1];
        let length = u32_le(&head[2..6]);

        if length > MAX_RECORD_BYTES {
            // Refused BEFORE allocating, which is the whole of criterion 4.
            // `allocated_bytes` is still whatever the earlier records cost and
            // not one byte more.
            stop_with!(Stop::Damaged {
                at_offset: off,
                reason: Damage::DeclaredLengthExceedsMaximum { declared: length },
            });
        }

        let payload_crc = u32_le(&bytes[off + 10..off + 14]);
        let body = off + RECORD_HEADER_BYTES;
        let available = body_end - body;
        if (length as usize) > available {
            if sealed {
                stop_with!(Stop::Damaged {
                    at_offset: off,
                    reason: Damage::ShortfallInSealedSegment {
                        declared: length,
                        available
                    },
                });
            }
            stop_with!(Stop::TruncatedTail {
                at_offset: off,
                missing_bytes: (RECORD_HEADER_BYTES + length as usize) - (body_end - off),
            });
        }

        let payload = &bytes[body..body + length as usize];
        if crc32(&[payload]) != payload_crc {
            stop_with!(Stop::Damaged {
                at_offset: off,
                reason: Damage::PayloadChecksum,
            });
        }

        let interpreted = (KIND_CLIP..=KIND_ALIAS_CLAIM).contains(&kind)
            && (flags & FLAGS_CRITICAL_MASK) == 0;

        allocated_bytes += payload.len();
        records.push(Record {
            kind,
            flags,
            payload: payload.to_vec(),
            ordinal,
            interpreted,
        });
        ordinal += 1;
        off = body + length as usize;
    }

    if let Some(t) = trailer {
        if t.record_count != records.len() as u32 {
            return Replay {
                header: Some(header),
                records: Vec::new(),
                trailer,
                stop: Stop::Damaged {
                    at_offset: body_end,
                    reason: Damage::TrailerRecordCount {
                        declared: t.record_count,
                        replayed: 0,
                    },
                },
                allocated_bytes: 0,
            };
        }
    }

    Replay {
        header: Some(header),
        records,
        trailer,
        stop: if sealed {
            Stop::Clean
        } else {
            Stop::Unsealed { at_offset: off }
        },
        allocated_bytes,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(b: u8) -> DeviceId {
        DeviceId([b; DEVICE_ID_BYTES])
    }

    fn recs(n: usize, len: usize) -> Vec<Write1> {
        (0..n)
            .map(|i| Write1::new(KIND_CLIP, vec![b'a' + (i as u8 % 26); len]))
            .collect()
    }

    // --- the CRC, against an independent vector -----------------------------

    #[test]
    fn the_crc_matches_its_published_value_for_a_known_input() {
        // The same independent vector `capture/thumbnail.rs:1249` asserts, so
        // this deliberate second copy of CRC-32 cannot drift from the first
        // without one of the two tests going red.
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
        assert_eq!(crc32(&[b"1234", b"56789"]), 0xCBF4_3926, "splitting changed it");
        // `DIBS-M57` criterion 5's assertable value under a split checksum: a
        // zero-length record's payload CRC. Criterion 5 as written says "the
        // CRC of the six header bytes alone", which a split checksum makes
        // trivially true of every record, so this is the number that still has
        // teeth.
        assert_eq!(crc32(&[b""]), 0x0000_0000);
    }

    // --- DIBS-M57 criterion 1: the framed size -------------------------------

    #[test]
    fn a_hundred_byte_payload_frames_to_one_hundred_and_fourteen_bytes() {
        let framed = frame_record(KIND_CLIP, 0, &[7u8; 100]).expect("framed");
        assert_eq!(
            framed.len(),
            114,
            "a 100-byte payload plus a 14-byte header; not 110 (one checksum, \
             which cannot satisfy DIBS-M57 c3 and DIBS-496 c1 together) and not \
             118 (a four-byte per-record magic, which would be a \
             resynchronisation point the plan forbids)"
        );
        assert_eq!(RECORD_HEADER_BYTES, 14);
        assert_eq!(SEGMENT_HEADER_BYTES, 32);
        assert_eq!(SEAL_TRAILER_BYTES, 88);
    }

    // --- round trip ---------------------------------------------------------

    #[test]
    fn a_sealed_segment_round_trips_with_its_header_and_every_record() {
        let written = recs(5, 200);
        let bytes = encode_segment(dev(0xAB), 42, &written, true).expect("encoded");
        let out = replay(&bytes);

        assert_eq!(out.stop, Stop::Clean);
        assert_eq!(out.header.expect("header").author, dev(0xAB));
        assert_eq!(out.header.expect("header").segment, 42);
        assert_eq!(out.header.expect("header").format, 1);
        assert_eq!(out.records.len(), 5);
        for (i, r) in out.records.iter().enumerate() {
            assert_eq!(r.kind, KIND_CLIP);
            assert_eq!(r.ordinal, i as u32);
            assert!(r.interpreted);
            assert_eq!(r.payload, written[i].payload);
        }
        let t = out.trailer.expect("sealed");
        assert_eq!(t.record_count, 5);
        assert_eq!(t.body_len, 5 * (14 + 200));
        assert!(!t.is_signed(), "this wave reserves the signature, it does not write one");
        assert!(!out.stop.more_may_arrive());
        assert!(!out.stop.is_damage());
    }

    #[test]
    fn a_zero_length_record_is_a_record() {
        // DIBS-M57 criterion 5: a zero-length payload is not an absence.
        let bytes = encode_segment(
            dev(1),
            0,
            &[Write1::new(KIND_TOMBSTONE, vec![]), Write1::new(KIND_CLIP, b"x".to_vec())],
            true,
        )
        .expect("encoded");
        let out = replay(&bytes);
        assert_eq!(out.stop, Stop::Clean);
        assert_eq!(out.records.len(), 2);
        assert!(out.records[0].payload.is_empty());
        assert_eq!(out.records[0].kind, KIND_TOMBSTONE);
        assert_eq!(out.records[1].payload, b"x");
    }

    // --- DIBS-M57 criterion 7 / DIBS-496 criterion 1: the truncated tail ------

    #[test]
    fn a_truncated_tail_yields_every_whole_record_before_it_and_says_so() {
        let bytes = encode_segment(dev(2), 7, &recs(5, 200), true).expect("encoded");
        // Cut the 5th record in half. Removing the trailer too, because a
        // truncated download loses the end of the file first — which is
        // exactly why the trailer's absence is a reliable arrival signal.
        let whole4 = SEGMENT_HEADER_BYTES + 4 * (14 + 200);
        let cut = whole4 + 14 + 100;
        let out = replay(&bytes[..cut]);

        assert_eq!(out.records.len(), 4, "the four whole records must survive");
        assert_eq!(out.resume_point(), 4);
        assert!(out.trailer.is_none());
        match out.stop {
            Stop::TruncatedTail { at_offset, missing_bytes } => {
                assert_eq!(at_offset, whole4);
                assert_eq!(missing_bytes, 100, "100 of the 5th payload's 200 bytes");
            }
            other => panic!("expected TruncatedTail, got {other:?}"),
        }
        assert!(out.stop.more_may_arrive(), "the rest has not arrived yet");
        assert!(!out.stop.is_damage(), "a short tail is NOT corruption");
    }

    #[test]
    fn a_tail_cut_inside_a_record_header_is_still_a_truncated_tail() {
        let bytes = encode_segment(dev(2), 7, &recs(3, 50), true).expect("encoded");
        let whole2 = SEGMENT_HEADER_BYTES + 2 * (14 + 50);
        let out = replay(&bytes[..whole2 + 5]);
        assert_eq!(out.records.len(), 2);
        assert_eq!(
            out.stop,
            Stop::TruncatedTail { at_offset: whole2, missing_bytes: 9 },
            "5 of the 14 header bytes arrived, so 9 are missing"
        );
    }

    #[test]
    fn a_prefix_ending_exactly_on_a_record_boundary_is_unsealed_not_clean() {
        // The state neither design document has a row for, and the one that is
        // a silent data-loss bug if it is reported as Clean: `age` hands up
        // whole 64 KiB chunks, so a chunk boundary landing on a record
        // boundary is ordinary. A caller told "Clean" would retire the segment
        // and never read the records that follow.
        let bytes = encode_segment(dev(3), 1, &recs(4, 64), true).expect("encoded");
        let whole2 = SEGMENT_HEADER_BYTES + 2 * (14 + 64);
        let out = replay(&bytes[..whole2]);
        assert_eq!(out.records.len(), 2);
        assert_eq!(out.stop, Stop::Unsealed { at_offset: whole2 });
        assert_ne!(out.stop, Stop::Clean);
        assert!(out.stop.more_may_arrive(), "the segment is NOT complete");
        assert!(!out.stop.is_damage());
    }

    // --- DIBS-M57 criterion 3: the corrupted length --------------------------

    #[test]
    fn a_corrupted_length_field_is_damage_and_yields_no_records() {
        let bytes = encode_segment(dev(4), 1, &recs(1, 500), true).expect("encoded");
        let mut broken = bytes.clone();
        // Raise the length's high byte, as DIBS-M57 criterion 3's fixture does.
        broken[SEGMENT_HEADER_BYTES + 4] = 2;
        let out = replay(&broken);

        assert_eq!(out.records.len(), 0, "criterion 3 demands 0 records");
        assert_eq!(out.allocated_bytes, 0);
        match &out.stop {
            Stop::Damaged { at_offset, reason } => {
                assert_eq!(*at_offset, SEGMENT_HEADER_BYTES);
                assert_eq!(
                    *reason,
                    Damage::RecordHeaderChecksum,
                    "the header CRC catches the lie in the length"
                );
            }
            other => panic!("expected Damaged, got {other:?}"),
        }
        assert!(out.stop.is_damage());
        assert!(!out.stop.more_may_arrive());
    }

    #[test]
    fn the_two_criteria_that_used_to_demand_one_answer_for_identical_bytes_no_longer_do() {
        // THE CENTRAL TEST OF THIS FILE. Under DIBS-M57's own single-checksum
        // layout these two fixtures are byte-identical, which the repository
        // proves at experiments/sync-container/model/src/framing.rs in
        // `two_criteria_demand_different_answers_for_identical_bytes`. The
        // split header CRC is the thing that makes them different bytes, and
        // therefore makes DIBS-M57 c3 and DIBS-496 c1 simultaneously passable.
        let payload = vec![9u8; 500];

        // A: an honest 500-byte record whose length field was then corrupted
        //    to declare 131,572. The header CRC still covers 500.
        let mut a = encode_segment(dev(5), 1, &[Write1::new(KIND_CLIP, payload.clone())], false)
            .expect("encoded");
        let declared = 131_572u32;
        a[SEGMENT_HEADER_BYTES + 2..SEGMENT_HEADER_BYTES + 6]
            .copy_from_slice(&declared.to_le_bytes());

        // B: a record that genuinely declares 131,572 bytes, of which 500 have
        //    arrived — framed by a real writer, so its header CRC covers the
        //    real declaration.
        let mut b = frame_segment_header(dev(5), 1);
        let mut head = [0u8; 6];
        head[0] = KIND_CLIP;
        head[2..6].copy_from_slice(&declared.to_le_bytes());
        b.extend_from_slice(&head);
        b.extend_from_slice(&crc32(&[&head]).to_le_bytes());
        b.extend_from_slice(&crc32(&[&vec![9u8; declared as usize]]).to_le_bytes());
        b.extend_from_slice(&payload);

        assert_eq!(a.len(), b.len(), "same length, as in the model's proof");
        assert_ne!(
            a, b,
            "under ONE checksum these were byte-identical; the split header CRC \
             is what distinguishes them"
        );

        let ra = replay(&a);
        let rb = replay(&b);

        assert_eq!(ra.records.len(), 0);
        assert!(matches!(
            ra.stop,
            Stop::Damaged { reason: Damage::RecordHeaderChecksum, .. }
        ), "A is damage: got {:?}", ra.stop);

        assert_eq!(rb.records.len(), 0, "B's one record has not wholly arrived");
        assert!(matches!(rb.stop, Stop::TruncatedTail { .. }), "B is arrival: got {:?}", rb.stop);
        assert!(rb.stop.more_may_arrive());
        assert!(!rb.stop.is_damage(), "B must NOT be reported as corruption");
    }

    // --- DIBS-496 criterion 2: the corrupted checksum ------------------------

    #[test]
    fn a_corrupted_payload_stops_the_replay_there_and_never_resynchronises() {
        let bytes = encode_segment(dev(6), 1, &recs(4, 60), true).expect("encoded");
        let mut broken = bytes.clone();
        // Flip a byte inside the THIRD record's payload.
        let third_payload = SEGMENT_HEADER_BYTES + 2 * (14 + 60) + 14;
        broken[third_payload] ^= 0xFF;
        let out = replay(&broken);

        assert_eq!(
            out.records.len(),
            2,
            "exactly 2 — and specifically NOT a resume at the fourth record, \
             which would be the resynchronisation the plan forbids"
        );
        match out.stop {
            Stop::Damaged { at_offset, reason } => {
                assert_eq!(at_offset, SEGMENT_HEADER_BYTES + 2 * (14 + 60));
                assert_eq!(reason, Damage::PayloadChecksum);
            }
            other => panic!("expected Damaged, got {other:?}"),
        }
    }

    #[test]
    fn a_corrupted_record_header_checksum_is_damage_not_arrival() {
        let bytes = encode_segment(dev(7), 1, &recs(2, 30), true).expect("encoded");
        let mut broken = bytes.clone();
        broken[SEGMENT_HEADER_BYTES + 14 + 30 + 6] ^= 0x01;
        let out = replay(&broken);
        assert_eq!(out.records.len(), 1);
        assert!(matches!(
            out.stop,
            Stop::Damaged { reason: Damage::RecordHeaderChecksum, .. }
        ), "got {:?}", out.stop);
    }

    // --- DIBS-M57 criterion 4: refuse before allocating ----------------------

    #[test]
    fn a_declared_length_over_the_maximum_is_refused_before_a_byte_is_allocated() {
        let mut b = frame_segment_header(dev(8), 1);
        let mut head = [0u8; 6];
        head[0] = KIND_CLIP;
        head[2..6].copy_from_slice(&(MAX_RECORD_BYTES + 1).to_le_bytes());
        b.extend_from_slice(&head);
        b.extend_from_slice(&crc32(&[&head]).to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());

        let out = replay(&b);
        assert_eq!(
            out.allocated_bytes, 0,
            "criterion 4's real subject: not that it was refused, but that \
             nothing was allocated for it first"
        );
        assert_eq!(out.records.len(), 0);
        assert!(matches!(
            out.stop,
            Stop::Damaged {
                reason: Damage::DeclaredLengthExceedsMaximum { declared },
                ..
            } if declared == MAX_RECORD_BYTES + 1
        ), "got {:?}", out.stop);
    }

    #[test]
    fn a_declared_length_exactly_at_the_maximum_is_accepted() {
        // Both sides of the bound, because an off-by-one here is the whole
        // difference between a 1 MiB clip syncing and a 1 MiB clip being
        // reported as corrupt.
        let big = vec![0u8; MAX_RECORD_BYTES as usize];
        let bytes =
            encode_segment(dev(8), 1, &[Write1::new(KIND_CLIP, big)], true).expect("encoded");
        let out = replay(&bytes);
        assert_eq!(out.stop, Stop::Clean);
        assert_eq!(out.records.len(), 1);
        assert_eq!(out.allocated_bytes, MAX_RECORD_BYTES as usize);
    }

    #[test]
    fn a_writer_refuses_a_payload_over_the_maximum() {
        let too_big = vec![0u8; MAX_RECORD_BYTES as usize + 1];
        assert_eq!(
            frame_record(KIND_CLIP, 0, &too_big),
            Err(EncodeError::PayloadTooLarge {
                ordinal: 0,
                len: MAX_RECORD_BYTES as usize + 1
            })
        );
        assert_eq!(
            frame_record(KIND_CLIP, 0x01, b"x"),
            Err(EncodeError::UndefinedFlags { ordinal: 0, flags: 1 })
        );
    }

    // --- DIBS-M57 criterion 6: the unknown kind ------------------------------

    #[test]
    fn an_unknown_kind_is_returned_and_reported_not_dropped() {
        // Criterion 6 asserts 3 records from a three-record segment whose
        // middle kind is 99 — "not 2 and not 1".
        let mut bytes = frame_segment_header(dev(9), 1);
        let mut count = 0u32;
        for kind in [KIND_CLIP, 99u8, KIND_CLIP] {
            bytes.extend_from_slice(&frame_record(kind, 0, b"body").expect("framed"));
            count += 1;
        }
        let body_len = (bytes.len() - SEGMENT_HEADER_BYTES) as u64;
        let mut t = [0u8; SEAL_TRAILER_BYTES - 4];
        t[0..8].copy_from_slice(SEAL_MAGIC);
        t[8..12].copy_from_slice(&count.to_le_bytes());
        t[12..20].copy_from_slice(&body_len.to_le_bytes());
        bytes.extend_from_slice(&t);
        bytes.extend_from_slice(&crc32(&[&t]).to_le_bytes());

        let out = replay(&bytes);
        assert_eq!(out.stop, Stop::Clean);
        assert_eq!(out.records.len(), 3, "3 — not 2 and not 1");
        assert!(out.records[0].interpreted);
        assert!(!out.records[1].interpreted, "kind 99 is carried, not understood");
        assert!(out.records[2].interpreted);
        assert_eq!(out.records[1].kind, 99);
        assert_eq!(out.records[1].payload, b"body");
        // The ordinals do not renumber around it.
        assert_eq!(
            out.records.iter().map(|r| r.ordinal).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }

    #[test]
    fn an_unknown_critical_flag_bit_is_carried_but_not_interpreted() {
        // The forward-compatibility bomb the prototype carries at
        // framing.rs:207-213, where ANY nonzero flags byte is reported as
        // damage — which would make the first future device to set a flag bit
        // turn every older reader's whole segment into "corrupt", the exact
        // outcome criterion 6 forbids for an unknown kind.
        let mut bytes = frame_segment_header(dev(10), 1);
        let mut head = [0u8; 6];
        head[0] = KIND_CLIP;
        head[1] = 0x01; // critical nibble
        head[2..6].copy_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&head);
        bytes.extend_from_slice(&crc32(&[&head]).to_le_bytes());
        bytes.extend_from_slice(&crc32(&[b"body"]).to_le_bytes());
        bytes.extend_from_slice(b"body");
        // And an advisory-only bit, which is ignorable.
        let mut head2 = [0u8; 6];
        head2[0] = KIND_CLIP;
        head2[1] = 0x10; // advisory nibble
        head2[2..6].copy_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&head2);
        bytes.extend_from_slice(&crc32(&[&head2]).to_le_bytes());
        bytes.extend_from_slice(&crc32(&[b"body"]).to_le_bytes());
        bytes.extend_from_slice(b"body");

        let out = replay(&bytes);
        assert_eq!(out.records.len(), 2, "neither is damage");
        assert!(!out.stop.is_damage());
        assert!(!out.records[0].interpreted, "a critical bit we do not know");
        assert!(out.records[1].interpreted, "an advisory bit is ignorable");
    }

    // --- DIBS-M57 criterion 2: the unreadable format -------------------------

    #[test]
    fn a_future_format_is_a_different_answer_from_damage_and_from_arrival() {
        let mut bytes = encode_segment(dev(11), 1, &recs(2, 10), true).expect("encoded");
        bytes[6..8].copy_from_slice(&2u16.to_le_bytes());
        let out = replay(&bytes);
        assert_eq!(out.stop, Stop::UnsupportedFormat { got: 2 });
        assert_eq!(out.records.len(), 0);
        assert!(out.header.is_none());
        assert!(!out.stop.is_damage(), "a device from the future is not corruption");
        assert!(
            !out.stop.more_may_arrive(),
            "and it is not an arrival problem either — rereading will not help"
        );
    }

    #[test]
    fn a_segment_that_is_not_ours_and_one_whose_header_is_broken_are_different() {
        let good = encode_segment(dev(12), 1, &recs(1, 10), true).expect("encoded");

        let mut alien = good.clone();
        alien[0] = b'X';
        assert!(matches!(
            replay(&alien).stop,
            Stop::Damaged { reason: Damage::SegmentMagic, .. }
        ));

        let mut bad_crc = good.clone();
        bad_crc[24] ^= 0xFF; // the segment number, covered by the header CRC
        assert!(matches!(
            replay(&bad_crc).stop,
            Stop::Damaged { reason: Damage::SegmentHeaderChecksum, .. }
        ), "got {:?}", replay(&bad_crc).stop);

        // Six bytes of correct magic and nothing else is still "not ours"-clear
        // but header-short, so it is arrival.
        assert_eq!(
            replay(&good[..10]).stop,
            Stop::TruncatedTail { at_offset: 0, missing_bytes: 22 }
        );
        // Whereas a short object whose magic is already wrong is permanently
        // not ours, and waiting will not change that.
        assert!(matches!(
            replay(b"XGNES").stop,
            Stop::Damaged { reason: Damage::SegmentMagic, .. }
        ));
    }

    #[test]
    fn a_segment_whose_first_chunk_has_not_arrived_is_arrival_not_damage() {
        // THE REGRESSION TEST for the worst bug this file had. `age` yields
        // nothing until a whole 64 KiB chunk lands, and an ordinary segment is
        // a few KiB, so 0 plaintext bytes is the normal state of a segment
        // that is still downloading — not a corrupt one.
        //
        // Every prefix shorter than the 32-byte header, including empty, must
        // be retryable and must not be damage.
        for n in 0..SEGMENT_HEADER_BYTES {
            let prefix = &frame_segment_header(dev(0x5E), 4)[..n];
            let out = replay(prefix);
            assert_eq!(
                out.stop,
                Stop::TruncatedTail {
                    at_offset: 0,
                    missing_bytes: SEGMENT_HEADER_BYTES - n
                },
                "{n} bytes of a segment"
            );
            assert!(!out.stop.is_damage(), "{n} bytes reported as damage");
            assert!(out.stop.more_may_arrive(), "{n} bytes is not retryable");
            assert!(out.records.is_empty());
            assert_eq!(out.allocated_bytes, 0);
        }
    }

    // --- the trailer and the placement check --------------------------------

    #[test]
    fn a_sealed_segment_that_ends_mid_record_is_damage_not_arrival() {
        // The trailer is the completeness signal, so once it verifies a
        // shortfall can no longer mean "not arrived".
        let bytes = encode_segment(dev(13), 1, &recs(2, 40), true).expect("encoded");
        // Splice out 10 payload bytes from the second record and fix up the
        // trailer's body_len so the trailer still verifies.
        let mut spliced = bytes[..bytes.len() - SEAL_TRAILER_BYTES].to_vec();
        spliced.truncate(spliced.len() - 10);
        let body_len = (spliced.len() - SEGMENT_HEADER_BYTES) as u64;
        let mut t = [0u8; SEAL_TRAILER_BYTES - 4];
        t[0..8].copy_from_slice(SEAL_MAGIC);
        t[8..12].copy_from_slice(&2u32.to_le_bytes());
        t[12..20].copy_from_slice(&body_len.to_le_bytes());
        spliced.extend_from_slice(&t);
        spliced.extend_from_slice(&crc32(&[&t]).to_le_bytes());

        let out = replay(&spliced);
        assert_eq!(out.records.len(), 1);
        assert!(matches!(
            out.stop,
            Stop::Damaged {
                reason: Damage::ShortfallInSealedSegment { declared: 40, available: 30 },
                ..
            }
        ), "got {:?}", out.stop);
        assert!(!out.stop.more_may_arrive(), "rereading a sealed segment will not help");
    }

    #[test]
    fn a_sealed_segment_ending_in_a_sub_header_fragment_is_damage() {
        // Only reachable from a writer bug: a sealed trailer proves every byte
        // arrived, so a 1..13-byte remainder at the end of the body is a
        // fragment nobody could have downloaded their way into. Covered because
        // an uncovered arm of `Damage` is an arm that could be reporting the
        // wrong thing.
        let mut bytes = frame_segment_header(dev(0x7F), 5);
        bytes.extend_from_slice(&frame_record(KIND_CLIP, 0, b"ok").expect("framed"));
        bytes.extend_from_slice(&[0u8; 9]); // nine orphan bytes
        let body_len = (bytes.len() - SEGMENT_HEADER_BYTES) as u64;
        let mut t = [0u8; SEAL_TRAILER_BYTES - 4];
        t[0..8].copy_from_slice(SEAL_MAGIC);
        t[8..12].copy_from_slice(&1u32.to_le_bytes());
        t[12..20].copy_from_slice(&body_len.to_le_bytes());
        bytes.extend_from_slice(&t);
        bytes.extend_from_slice(&crc32(&[&t]).to_le_bytes());

        let out = replay(&bytes);
        assert_eq!(out.records.len(), 1, "the good record survives");
        assert!(matches!(
            out.stop,
            Stop::Damaged {
                reason: Damage::FragmentInSealedSegment { available: 9 },
                ..
            }
        ), "got {:?}", out.stop);
        assert!(!out.stop.more_may_arrive(), "a sealed fragment will not heal");
    }

    #[test]
    fn a_trailer_whose_record_count_disagrees_with_the_replay_is_damage() {
        let mut bytes = encode_segment(dev(14), 1, &recs(3, 20), true).expect("encoded");
        let t0 = bytes.len() - SEAL_TRAILER_BYTES;
        let mut t = [0u8; SEAL_TRAILER_BYTES - 4];
        t.copy_from_slice(&bytes[t0..t0 + SEAL_TRAILER_BYTES - 4]);
        t[8..12].copy_from_slice(&9u32.to_le_bytes()); // claim 9 records
        bytes[t0..t0 + SEAL_TRAILER_BYTES - 4].copy_from_slice(&t);
        let crc = crc32(&[&t]);
        bytes[t0 + SEAL_TRAILER_BYTES - 4..].copy_from_slice(&crc.to_le_bytes());

        let out = replay(&bytes);
        assert!(matches!(
            out.stop,
            Stop::Damaged { reason: Damage::TrailerRecordCount { declared: 9, .. }, .. }
        ), "got {:?}", out.stop);
        assert_eq!(out.records.len(), 0);
    }

    /// A well-formed 88-byte seal trailer, CRC and all. Used as a *payload*, to
    /// attack `read_trailer`'s positive identification.
    fn valid_trailer_blob(record_count: u32, body_len: u64) -> Vec<u8> {
        let mut t = [0u8; SEAL_TRAILER_BYTES - 4];
        t[0..8].copy_from_slice(SEAL_MAGIC);
        t[8..12].copy_from_slice(&record_count.to_le_bytes());
        t[12..20].copy_from_slice(&body_len.to_le_bytes());
        let mut out = t.to_vec();
        out.extend_from_slice(&crc32(&[&t]).to_le_bytes());
        out
    }

    #[test]
    fn a_payload_that_looks_like_a_seal_trailer_is_not_mistaken_for_one() {
        // Trailer magic, but nothing else right — rejected on the CRC.
        let mut shaped = vec![0u8; SEAL_TRAILER_BYTES];
        shaped[0..8].copy_from_slice(SEAL_MAGIC);
        let bytes =
            encode_segment(dev(15), 1, &[Write1::new(KIND_CLIP, shaped)], false).expect("encoded");
        let out = replay(&bytes);
        assert!(out.trailer.is_none(), "a payload cannot forge completeness");
        assert_eq!(out.records.len(), 1);
        assert!(matches!(out.stop, Stop::Unsealed { .. }), "got {:?}", out.stop);
    }

    #[test]
    fn a_payload_holding_a_fully_valid_trailer_is_still_not_mistaken_for_one() {
        // The fixture that actually defends `read_trailer`'s `body_len` check,
        // and the reason the weaker test above is not enough: here the payload
        // is a trailer a real writer could have produced, with a CORRECT CRC.
        // Magic and checksum both pass, so the only thing standing between this
        // and a forged "the segment is complete" is that its `body_len` does
        // not match the position it was found at.
        //
        // Without that check the segment reads as sealed with its body ending
        // before its one record, and a healthy segment comes back as damage
        // with zero records. A mutation removing the check was watched staying
        // GREEN against the weaker fixture, which is how this test exists.
        let blob = valid_trailer_blob(0, 0);
        assert_eq!(blob.len(), SEAL_TRAILER_BYTES);
        let bytes =
            encode_segment(dev(16), 1, &[Write1::new(KIND_CLIP, blob.clone())], false)
                .expect("encoded");
        // The payload sits at 46 and the segment is 134 long, so the last 88
        // bytes ARE the payload: the attack is positioned exactly right.
        assert_eq!(bytes.len(), SEGMENT_HEADER_BYTES + RECORD_HEADER_BYTES + SEAL_TRAILER_BYTES);
        assert_eq!(&bytes[bytes.len() - SEAL_TRAILER_BYTES..], &blob[..]);

        let out = replay(&bytes);
        assert!(
            out.trailer.is_none(),
            "a record payload forged a completeness signal"
        );
        assert_eq!(out.records.len(), 1, "the real record was lost");
        assert_eq!(out.records[0].payload, blob);
        assert!(matches!(out.stop, Stop::Unsealed { .. }), "got {:?}", out.stop);
        assert!(!out.stop.is_damage());
    }

    #[test]
    fn a_download_cut_part_way_through_the_seal_trailer_is_arrival_not_damage() {
        // THE REGRESSION TEST for the bug this file shipped first. The trailer
        // is the last thing to arrive, so a cut inside it is the single most
        // likely state in which a reader sees a nearly-complete segment. The
        // first version of `replay` read the partial trailer as a record
        // header, failed its CRC and reported DAMAGE — telling a user their
        // history was corrupt because their upload was 90% finished.
        let bytes = encode_segment(dev(0x6B), 9, &recs(6, 90), true).expect("encoded");
        let body_end = SEGMENT_HEADER_BYTES + 6 * (14 + 90);
        assert_eq!(bytes.len(), body_end + SEAL_TRAILER_BYTES);

        for into_trailer in 1..SEAL_TRAILER_BYTES {
            let cut = body_end + into_trailer;
            let out = replay(&bytes[..cut]);
            assert_eq!(
                out.records.len(),
                6,
                "cut {into_trailer} bytes into the trailer lost a record"
            );
            assert_eq!(
                out.stop,
                Stop::TruncatedTail {
                    at_offset: body_end,
                    missing_bytes: SEAL_TRAILER_BYTES - into_trailer,
                },
                "cut {into_trailer} bytes into the trailer"
            );
            assert!(!out.stop.is_damage(), "cut {into_trailer}: reported as damage");
            assert!(out.stop.more_may_arrive(), "cut {into_trailer}");
            assert!(out.trailer.is_none());
        }
    }

    #[test]
    fn a_corrupt_trailer_at_a_record_boundary_is_still_reported_as_a_bad_trailer() {
        // The other side of the same fix: `read_trailer` no longer declares
        // damage on its own, so the reason code has to survive being decided by
        // position instead. A genuinely corrupt trailer must not come back as
        // `RecordHeaderChecksum`, which would send a reader looking in the
        // wrong place.
        let mut bytes = encode_segment(dev(0x6C), 2, &recs(2, 48), true).expect("encoded");
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF; // the trailer's own CRC
        let out = replay(&bytes);
        assert!(matches!(
            out.stop,
            Stop::Damaged { reason: Damage::TrailerChecksum, .. }
        ), "got {:?}", out.stop);
        assert_eq!(out.records.len(), 2, "the records themselves are fine");
        assert!(!out.stop.more_may_arrive(), "a bad trailer will not fix itself");
    }

    #[test]
    fn a_segment_found_under_the_wrong_device_or_number_is_detected() {
        // DIBS-M72's DeviceIdentityConflict, the half that needs no signature:
        // two Macs that both think they are the same device both publish
        // log-000043.dibs, and the header's own author is what gives it away.
        let bytes = encode_segment(dev(0x11), 43, &recs(1, 8), true).expect("encoded");
        let h = replay(&bytes).header.expect("header");

        assert_eq!(h.check_placement(dev(0x11), 43), Ok(()));
        assert_eq!(
            h.check_placement(dev(0x22), 43),
            Err(Misplaced::Author { declared: dev(0x11), found_under: dev(0x22) })
        );
        assert_eq!(
            h.check_placement(dev(0x11), 44),
            Err(Misplaced::Segment { declared: 43, found_under: 44 })
        );
    }

    #[test]
    fn a_device_id_renders_lowercase_and_hyphenated() {
        let d = DeviceId([
            0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A,
            0x0B, 0x0C,
        ]);
        assert_eq!(d.to_hyphenated(), "deadbeef-0102-0304-0506-0708090a0b0c");
        assert_eq!(format!("{d}"), "deadbeef-0102-0304-0506-0708090a0b0c");
        assert!(
            !format!("{d:?}").contains("DEADBEEF"),
            "design §16.3 rules every emitted name lowercase"
        );
    }

    #[test]
    fn a_record_debug_prints_its_payload_length_and_never_its_bytes() {
        // A clip payload is the user's clipboard, and the framing layer has no
        // idea whether the merge will resolve it as secret. A derived Debug
        // would put a hidden clip's plaintext into any log line.
        let r = Record {
            kind: KIND_CLIP,
            flags: 0,
            payload: b"correct horse battery staple".to_vec(),
            ordinal: 0,
            interpreted: true,
        };
        let shown = format!("{r:?}");
        assert!(!shown.contains("horse"), "payload leaked into Debug: {shown}");
        assert!(shown.contains("<28 bytes>"), "got {shown}");
    }

    // --- properties ---------------------------------------------------------

    /// A deterministic 32-bit PRNG, so the property tests are reproducible and
    /// bring in no dev-dependency. `proptest` and `quickcheck` are not in
    /// `[dependencies]` or `[dev-dependencies]` and `Cargo.toml` is owned
    /// elsewhere, so this is the honest way to get many cases.
    struct Rng(u32);

    impl Rng {
        fn next(&mut self) -> u32 {
            // xorshift32
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            x
        }

        fn below(&mut self, n: u32) -> u32 {
            self.next() % n
        }
    }

    #[test]
    fn property_encode_then_decode_is_identity_for_any_record_list() {
        let mut rng = Rng(0x1234_5678);
        for case in 0..400u32 {
            let n = rng.below(12) as usize;
            let written: Vec<Write1> = (0..n)
                .map(|_| {
                    let kind = 1 + rng.below(5) as u8;
                    let len = rng.below(300) as usize;
                    let b = rng.next() as u8;
                    Write1::new(kind, vec![b; len])
                })
                .collect();
            let seg = rng.below(1_000_000);
            let author = DeviceId([(rng.next() & 0xFF) as u8; DEVICE_ID_BYTES]);

            let bytes = encode_segment(author, seg, &written, true).expect("encoded");
            let out = replay(&bytes);

            assert_eq!(out.stop, Stop::Clean, "case {case}");
            assert_eq!(out.header.expect("header").author, author, "case {case}");
            assert_eq!(out.header.expect("header").segment, seg, "case {case}");
            assert_eq!(out.records.len(), n, "case {case}");
            for (i, r) in out.records.iter().enumerate() {
                assert_eq!(r.kind, written[i].kind, "case {case} record {i}");
                assert_eq!(r.payload, written[i].payload, "case {case} record {i}");
                assert_eq!(r.ordinal, i as u32, "case {case} record {i}");
            }
            assert_eq!(
                out.allocated_bytes,
                written.iter().map(|w| w.payload.len()).sum::<usize>(),
                "case {case}"
            );
        }
    }

    #[test]
    fn property_decoding_a_prefix_never_yields_a_record_that_was_not_wholly_present() {
        // The property that makes the truncated-tail guarantee worth anything:
        // for EVERY prefix length, the records returned are exactly a prefix of
        // the records written, byte for byte, and the reader never invents or
        // half-reads one.
        let mut rng = Rng(0x9E37_79B9);
        for case in 0..60u32 {
            let n = 1 + rng.below(6) as usize;
            let written: Vec<Write1> = (0..n)
                .map(|_| {
                    let len = rng.below(120) as usize;
                    Write1::new(1 + rng.below(5) as u8, vec![rng.next() as u8; len])
                })
                .collect();
            let bytes = encode_segment(dev(0x5A), 1, &written, true).expect("encoded");

            // Offsets at which a whole record has just finished.
            let mut boundaries = vec![SEGMENT_HEADER_BYTES];
            let mut acc = SEGMENT_HEADER_BYTES;
            for w in &written {
                acc += RECORD_HEADER_BYTES + w.payload.len();
                boundaries.push(acc);
            }

            for cut in 0..=bytes.len() {
                let out = replay(&bytes[..cut]);

                // How many records were WHOLLY present in this prefix?
                // `saturating_sub`, because a cut below the 32-byte segment
                // header matches no boundary at all.
                let whole = boundaries
                    .iter()
                    .filter(|&&b| b <= cut)
                    .count()
                    .saturating_sub(1);
                // The trailer only counts as present if the whole file is.
                let expect = if cut < bytes.len() {
                    whole
                } else {
                    n
                };

                assert_eq!(
                    out.records.len(),
                    expect,
                    "case {case} cut {cut}: a record was invented or lost"
                );
                for (i, r) in out.records.iter().enumerate() {
                    assert_eq!(
                        r.payload, written[i].payload,
                        "case {case} cut {cut} record {i}: half-read payload"
                    );
                }
                assert_eq!(out.resume_point(), expect as u32, "case {case} cut {cut}");

                // And the stop state never cries damage over a mere prefix —
                // for EVERY cut, including those below the segment header,
                // which is where this property was weakened to pass and where
                // the bug lived.
                assert!(
                    !out.stop.is_damage(),
                    "case {case} cut {cut}: a prefix of a good segment was \
                     reported as damage ({:?})",
                    out.stop
                );
                // A prefix is never Clean; only the whole file is.
                if cut < bytes.len() {
                    assert_ne!(out.stop, Stop::Clean, "case {case} cut {cut}");
                } else {
                    assert_eq!(out.stop, Stop::Clean, "case {case} cut {cut}");
                }
            }
        }
    }

    #[test]
    fn property_a_prefix_of_a_sealed_segment_is_always_retryable_and_never_final() {
        // The predicate a poll loop actually branches on.
        let written = recs(6, 90);
        let bytes = encode_segment(dev(0x77), 9, &written, true).expect("encoded");
        for cut in SEGMENT_HEADER_BYTES..bytes.len() {
            let out = replay(&bytes[..cut]);
            assert!(
                out.stop.more_may_arrive(),
                "cut {cut} reported {:?}, which would retire an incomplete segment",
                out.stop
            );
        }
        assert!(!replay(&bytes).stop.more_may_arrive());
    }
}
