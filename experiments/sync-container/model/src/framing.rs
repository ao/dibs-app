//! The record framing from `DIBS-M57`, as an executable model.
//!
//! LAYOUT, taken verbatim from `30-capabilities/sync/DIBS-M57-a-record-that-declares-its-own-length.md:59-71`:
//!
//! ```text
//! file header, once per segment, 8 bytes
//!   magic      6 bytes   b"MGNEST"
//!   format     u16 LE    the framing version, 1
//!
//! record header, 10 bytes, repeated
//!   kind       u8        1 clip - 2 tombstone - 3 pin-or-alias - 4 settings - 5 snippet
//!   flags      u8        zero in version 1
//!   length     u32 LE    the payload's byte count, not counting this header
//!   checksum   u32 LE    over the 6 header bytes that precede it, then the payload
//!
//! payload      `length` bytes
//! ```
//!
//! ONE ADDITION, WHICH IS THIS MODEL'S AND NOT ANY SPEC'S: an 8-byte seal trailer, `b"MGSEALED"`,
//! written when a device rolls a segment. `fn replay` demonstrates why: without a completeness
//! signal, `DIBS-M57` criterion 3 (a corrupted length must be reported as damage) and `DIBS-M57`
//! criterion 7 / `DIBS-496` criterion 1 (a short tail must be reported as not-yet-arrived) demand
//! different answers for BYTE-IDENTICAL input. `tests::two_criteria_demand_different_answers_for_identical_bytes`
//! constructs the identical pair and proves it. The trailer is one way out; a second checksum over
//! the header alone is another. The specs choose neither, and this model does not get to decide for
//! them — it only shows that something must be chosen.

use crate::crc::crc32_parts;

pub const FILE_MAGIC: &[u8; 6] = b"MGNEST";
pub const FORMAT_VERSION: u16 = 1;
pub const FILE_HEADER_BYTES: usize = 8;
pub const RECORD_HEADER_BYTES: usize = 10;
/// `DIBS-M57`'s PROPOSED ceiling: 1 MiB. Its job is to let the reader refuse a declared length
/// before allocating for it.
pub const MAX_RECORD_BYTES: u32 = 1024 * 1024;
/// PROPOSED BY THIS MODEL, not by any spec. See the module comment.
pub const SEAL_TRAILER: &[u8; 8] = b"MGSEALED";

pub const KIND_CLIP: u8 = 1;
pub const KIND_TOMBSTONE: u8 = 2;
pub const KIND_FIELD_EDIT: u8 = 3;
pub const KIND_SETTINGS: u8 = 4;
pub const KIND_SNIPPET: u8 = 5;

/// Why the reader stopped. The distinctions are the whole point of `DIBS-M57`: a truncated tail is
/// "the rest has not arrived yet" and damage is "this is permanently wrong", and a reader that
/// conflates them turns a lost record into a promise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// Every byte in the segment was consumed and the segment is sealed, or ended exactly on a
    /// record boundary with no seal trailer present.
    Clean { sealed: bool },
    /// The segment ends mid-record. Normal: the rest has not arrived.
    TruncatedTail { at_offset: usize, missing_bytes: usize },
    /// The segment is permanently wrong at this offset.
    Damaged { at_offset: usize, reason: String },
    /// A device from the future wrote this.
    UnsupportedFormat { got: u16 },
    /// The bytes are consistent with BOTH a corrupted length and an unarrived tail, and nothing in
    /// the segment says which. This variant exists to make the ambiguity visible rather than to
    /// resolve it; `DIBS-M57` criterion 3 and criterion 7 cannot both pass while it is reachable.
    AmbiguousShortfall { at_offset: usize, declared: u32, available: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawRecord {
    pub kind: u8,
    pub payload: Vec<u8>,
    /// Zero-based position within its own segment. Part of the record identity
    /// `(device_id, segment, ordinal)` that `DIBS-M62` criterion 3's idempotence needs and that
    /// `DIBS-M56` does not define.
    pub ordinal: u32,
    /// False when `kind` is outside the five values this build interprets. `DIBS-M57` criterion 6:
    /// such a record is RETURNED and reported, not dropped and not treated as a verification
    /// failure, because a newer device will write a sixth kind.
    pub interpreted: bool,
}

#[derive(Debug, Clone)]
pub struct Replay {
    pub records: Vec<RawRecord>,
    pub stop: Stop,
    /// Byte offset one past the last whole verified record. `DIBS-M67` criterion 2's resume point is
    /// taken from the record COUNT rather than from this, and the field is here so a test can
    /// assert the difference.
    pub verified_offset: usize,
    /// How many record payload bytes the reader allocated. `DIBS-M57` criterion 4 asserts 0 for an
    /// over-long declared length.
    pub allocated_bytes: usize,
}

pub fn file_header() -> Vec<u8> {
    let mut out = Vec::with_capacity(FILE_HEADER_BYTES);
    out.extend_from_slice(FILE_MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out
}

/// Frame one record. `DIBS-M57` criterion 1: a 100-byte payload frames to exactly 110 bytes.
pub fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let length = u32::try_from(payload.len()).expect("model records are small");
    let mut header6 = Vec::with_capacity(6);
    header6.push(kind);
    header6.push(0u8); // flags: zero in version 1
    header6.extend_from_slice(&length.to_le_bytes());
    let checksum = crc32_parts(&[&header6, payload]);
    let mut out = Vec::with_capacity(RECORD_HEADER_BYTES + payload.len());
    out.extend_from_slice(&header6);
    out.extend_from_slice(&checksum.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn is_known_kind(kind: u8) -> bool {
    matches!(
        kind,
        KIND_CLIP | KIND_TOMBSTONE | KIND_FIELD_EDIT | KIND_SETTINGS | KIND_SNIPPET
    )
}

/// Replay a segment. Stops at the first record that does not verify and never resynchronises,
/// which is the plan's rule at `docs/superpowers/plans/2026-09-16-dibs-m4-sync.md:38-39`.
pub fn replay(bytes: &[u8]) -> Replay {
    let mut out = Replay {
        records: Vec::new(),
        stop: Stop::Clean { sealed: false },
        verified_offset: 0,
        allocated_bytes: 0,
    };

    if bytes.len() < FILE_HEADER_BYTES {
        out.stop = Stop::TruncatedTail {
            at_offset: 0,
            missing_bytes: FILE_HEADER_BYTES - bytes.len(),
        };
        return out;
    }
    if &bytes[0..6] != FILE_MAGIC {
        out.stop = Stop::Damaged {
            at_offset: 0,
            reason: "file magic is not MGNEST".to_string(),
        };
        return out;
    }
    let format = u16::from_le_bytes([bytes[6], bytes[7]]);
    if format != FORMAT_VERSION {
        // `DIBS-M57` criterion 2: an unknown FORMAT is a device from the future and the honest
        // answer is to stop and say so. An unknown KIND inside a known format is criterion 6's
        // skip, which is a different thing.
        out.stop = Stop::UnsupportedFormat { got: format };
        return out;
    }

    // Is this segment sealed? The trailer, if present, is the last 8 bytes. Only the writer that
    // rolls a segment appends it. Checked up front so that a shortfall later can be classified.
    let sealed = bytes.len() >= FILE_HEADER_BYTES + SEAL_TRAILER.len()
        && &bytes[bytes.len() - SEAL_TRAILER.len()..] == SEAL_TRAILER;
    let body_end = if sealed {
        bytes.len() - SEAL_TRAILER.len()
    } else {
        bytes.len()
    };

    let mut offset = FILE_HEADER_BYTES;
    let mut ordinal: u32 = 0;
    out.verified_offset = offset;

    loop {
        let remaining = body_end.saturating_sub(offset);
        if remaining == 0 {
            out.stop = Stop::Clean { sealed };
            return out;
        }
        if remaining < RECORD_HEADER_BYTES {
            // A partial record header. In a sealed segment this is damage: the writer finished and
            // left a fragment. In an unsealed one it is the normal case the format exists for.
            out.stop = if sealed {
                Stop::Damaged {
                    at_offset: offset,
                    reason: format!("{remaining} trailing bytes inside a sealed segment"),
                }
            } else {
                Stop::TruncatedTail {
                    at_offset: offset,
                    missing_bytes: RECORD_HEADER_BYTES - remaining,
                }
            };
            return out;
        }

        let kind = bytes[offset];
        let flags = bytes[offset + 1];
        let declared = u32::from_le_bytes([
            bytes[offset + 2],
            bytes[offset + 3],
            bytes[offset + 4],
            bytes[offset + 5],
        ]);
        let stated_crc = u32::from_le_bytes([
            bytes[offset + 6],
            bytes[offset + 7],
            bytes[offset + 8],
            bytes[offset + 9],
        ]);

        if flags != 0 {
            out.stop = Stop::Damaged {
                at_offset: offset,
                reason: format!("flags byte is {flags}, and version 1 requires zero"),
            };
            return out;
        }

        // `DIBS-M57` criterion 4: refuse a declared length ABOVE the ceiling before allocating for
        // it, and accept one exactly AT the ceiling. `allocated_bytes` stays 0 on the refusal.
        if declared > MAX_RECORD_BYTES {
            out.stop = Stop::Damaged {
                at_offset: offset,
                reason: format!("declared length {declared} exceeds MAX_RECORD_BYTES {MAX_RECORD_BYTES}"),
            };
            return out;
        }

        let payload_start = offset + RECORD_HEADER_BYTES;
        let available = body_end.saturating_sub(payload_start);
        if (declared as usize) > available {
            // THE AMBIGUITY. These bytes are equally consistent with a length field whose high bit
            // was flipped upward (criterion 3: report damage, 0 records) and with a payload that
            // has not finished arriving (criterion 7 / `DIBS-496` criterion 1: report a truncated
            // tail). A checksum cannot break the tie, because the checksum covers the payload and
            // the payload is the thing that is absent.
            out.stop = if sealed {
                Stop::Damaged {
                    at_offset: offset,
                    reason: format!(
                        "declared length {declared} exceeds the {available} bytes left in a SEALED segment"
                    ),
                }
            } else {
                Stop::AmbiguousShortfall {
                    at_offset: offset,
                    declared,
                    available,
                }
            };
            return out;
        }

        let payload = &bytes[payload_start..payload_start + declared as usize];
        let header6 = &bytes[offset..offset + 6];
        let computed = crc32_parts(&[header6, payload]);
        if computed != stated_crc {
            out.stop = Stop::Damaged {
                at_offset: offset,
                reason: format!("checksum {computed:#010x} does not match the stated {stated_crc:#010x}"),
            };
            return out;
        }

        out.allocated_bytes += payload.len();
        out.records.push(RawRecord {
            kind,
            payload: payload.to_vec(),
            ordinal,
            interpreted: is_known_kind(kind),
        });
        ordinal += 1;
        offset = payload_start + declared as usize;
        out.verified_offset = offset;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(records: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut out = file_header();
        for (kind, payload) in records {
            out.extend_from_slice(&frame(*kind, payload));
        }
        out
    }

    /// `DIBS-M57` criterion 1. The number is the assertion: not 114 (a per-record magic), not 108
    /// (no flags byte and no kind).
    #[test]
    fn m57_c1_a_hundred_byte_payload_frames_to_exactly_a_hundred_and_ten() {
        let payload = vec![7u8; 100];
        let framed = frame(KIND_CLIP, &payload);
        assert_eq!(framed.len(), 110);
        assert_ne!(framed.len(), 114);
        assert_ne!(framed.len(), 108);

        let seg = segment(&[(KIND_CLIP, payload.clone())]);
        let r = replay(&seg);
        assert_eq!(r.records.len(), 1);
        assert_eq!(r.records[0].payload, payload);
        assert_eq!(r.records[0].kind, 1);
    }

    /// `DIBS-M57` criterion 2. An unknown FORMAT returns 0 records and says so, rather than
    /// reporting a truncated tail.
    #[test]
    fn m57_c2_an_unsupported_format_version_returns_nothing_and_says_which() {
        let mut seg = segment(&[(KIND_CLIP, vec![1u8; 10])]);
        seg[6] = 2;
        seg[7] = 0;
        let r = replay(&seg);
        assert_eq!(r.records.len(), 0);
        assert_eq!(r.stop, Stop::UnsupportedFormat { got: 2 });
    }

    /// `DIBS-M57` criterion 3, in the SEALED case — the only case in which it can pass. A complete
    /// two-record segment whose first length field has had its high byte raised returns 0 records
    /// and reports damage, not a truncated tail.
    #[test]
    fn m57_c3_a_lying_length_in_a_sealed_segment_is_damage_and_not_a_truncated_tail() {
        let mut seg = segment(&[(KIND_CLIP, vec![9u8; 100]), (KIND_CLIP, vec![8u8; 50])]);
        seg.extend_from_slice(SEAL_TRAILER);
        // Raise the high byte of the first record's u32 LE length at offset 8+2..8+6.
        seg[FILE_HEADER_BYTES + 4] = 0x02;
        let r = replay(&seg);
        assert_eq!(r.records.len(), 0);
        assert_eq!(r.allocated_bytes, 0);
        match r.stop {
            Stop::Damaged { reason, .. } => assert!(reason.contains("SEALED"), "{reason}"),
            other => panic!("expected damage, got {other:?}"),
        }
    }

    /// `DIBS-M57` criterion 3, in the UNSEALED case, which is the finding. The same corruption in a
    /// segment with no completeness signal is indistinguishable from an unarrived tail, so the
    /// reader can only report the ambiguity.
    #[test]
    fn m57_c3_fails_without_a_completeness_signal_and_the_reader_says_so() {
        let mut seg = segment(&[(KIND_CLIP, vec![9u8; 100]), (KIND_CLIP, vec![8u8; 50])]);
        seg[FILE_HEADER_BYTES + 4] = 0x02;
        let r = replay(&seg);
        assert_eq!(r.records.len(), 0);
        assert!(matches!(r.stop, Stop::AmbiguousShortfall { .. }), "{:?}", r.stop);
    }

    /// THE PROOF. Two fixtures that two different criteria require two different answers for are
    /// byte-identical, so no reader over the segment alone can satisfy both. This is the single
    /// most consequential thing this model establishes, and it is established by construction
    /// rather than by argument.
    #[test]
    fn two_criteria_demand_different_answers_for_identical_bytes() {
        // Fixture A, `DIBS-M57` criterion 3's shape: a record whose real payload is 500 bytes, whose
        // length field has then had a high byte raised to 0x0201F4 = 131,572.
        let payload_500 = vec![3u8; 500];
        let mut a = segment(&[(KIND_CLIP, payload_500.clone())]);
        a[FILE_HEADER_BYTES + 4] = 0x02; // 0x01F4 -> 0x0201F4
        let crc_in_a = u32::from_le_bytes([
            a[FILE_HEADER_BYTES + 6],
            a[FILE_HEADER_BYTES + 7],
            a[FILE_HEADER_BYTES + 8],
            a[FILE_HEADER_BYTES + 9],
        ]);

        // Fixture B, `DIBS-496` criterion 1's shape: a record that genuinely declares 131,572 bytes
        // and whose first 500 have arrived. Its checksum is whatever the writer computed over the
        // whole payload — unknowable from a prefix — so we write fixture A's checksum into it,
        // which a real writer could legitimately have produced.
        let mut b = file_header();
        let mut header6 = vec![KIND_CLIP, 0u8];
        header6.extend_from_slice(&131_572u32.to_le_bytes());
        b.extend_from_slice(&header6);
        b.extend_from_slice(&crc_in_a.to_le_bytes());
        b.extend_from_slice(&payload_500);

        assert_eq!(a, b, "the two fixtures must be byte-identical for the proof to mean anything");

        // One set of bytes; two criteria; two required answers. The reader reports the ambiguity
        // instead of guessing, and that is the only honest behaviour available to it.
        let r = replay(&a);
        assert!(matches!(r.stop, Stop::AmbiguousShortfall { .. }), "{:?}", r.stop);
    }

    /// `DIBS-M57` criterion 4, asserted at both sides of the bound.
    #[test]
    fn m57_c4_the_ceiling_is_asserted_at_both_sides_of_itself() {
        let mut over = file_header();
        let mut header6 = vec![KIND_CLIP, 0u8];
        header6.extend_from_slice(&(MAX_RECORD_BYTES + 1).to_le_bytes());
        over.extend_from_slice(&header6);
        over.extend_from_slice(&0u32.to_le_bytes());
        let r = replay(&over);
        assert_eq!(r.records.len(), 0);
        assert_eq!(r.allocated_bytes, 0);
        match r.stop {
            Stop::Damaged { reason, .. } => assert!(reason.contains("MAX_RECORD_BYTES"), "{reason}"),
            other => panic!("expected damage, got {other:?}"),
        }

        let at = segment(&[(KIND_CLIP, vec![0u8; MAX_RECORD_BYTES as usize])]);
        let r = replay(&at);
        assert_eq!(r.records.len(), 1);
        assert_eq!(r.allocated_bytes, MAX_RECORD_BYTES as usize);
    }

    /// `DIBS-M57` criterion 5. A zero-length record parses, is empty, and its checksum is the CRC of
    /// the six header bytes alone.
    #[test]
    fn m57_c5_a_zero_length_record_is_a_record() {
        let seg = segment(&[(KIND_SETTINGS, Vec::new()), (KIND_CLIP, vec![1u8; 4])]);
        let r = replay(&seg);
        assert_eq!(r.records.len(), 2);
        assert!(r.records[0].payload.is_empty());
        let header6 = [KIND_SETTINGS, 0, 0, 0, 0, 0];
        let stated = u32::from_le_bytes([
            seg[FILE_HEADER_BYTES + 6],
            seg[FILE_HEADER_BYTES + 7],
            seg[FILE_HEADER_BYTES + 8],
            seg[FILE_HEADER_BYTES + 9],
        ]);
        assert_eq!(stated, crc32_parts(&[&header6]));
    }

    /// `DIBS-M57` criterion 6. Three records, middle kind 99: returns 3, not 2 and not 1.
    #[test]
    fn m57_c6_an_unknown_kind_is_returned_and_reported_rather_than_dropped() {
        let seg = segment(&[
            (KIND_CLIP, vec![1u8; 4]),
            (99, vec![2u8; 4]),
            (KIND_CLIP, vec![3u8; 4]),
        ]);
        let r = replay(&seg);
        assert_eq!(r.records.len(), 3);
        assert_ne!(r.records.len(), 2);
        assert_ne!(r.records.len(), 1);
        assert!(!r.records[1].interpreted);
        assert!(r.records[0].interpreted && r.records[2].interpreted);
        assert_eq!(r.stop, Stop::Clean { sealed: false });
    }

    /// `DIBS-496` criterion 1. Five records, the fifth truncated to half its declared length:
    /// exactly 4 records, and the tail reported as incomplete rather than as an error. Not 5 (a
    /// reader that ignores the length prefix) and not 3 (one that discards the last complete record
    /// on suspicion).
    #[test]
    fn mag496_c1_a_truncated_tail_replays_every_whole_record_and_stops() {
        let mut seg = file_header();
        for i in 0..5u8 {
            seg.extend_from_slice(&frame(KIND_CLIP, &[i; 40]));
        }
        let last_record_bytes = RECORD_HEADER_BYTES + 40;
        seg.truncate(seg.len() - last_record_bytes / 2);
        let r = replay(&seg);
        assert_eq!(r.records.len(), 4);
        assert_ne!(r.records.len(), 5);
        assert_ne!(r.records.len(), 3);
        assert!(
            matches!(r.stop, Stop::AmbiguousShortfall { .. } | Stop::TruncatedTail { .. }),
            "{:?}",
            r.stop
        );
    }

    /// `DIBS-496` criterion 2. A bad checksum on the third record returns exactly 2 and does not
    /// resume at the fourth.
    #[test]
    fn mag496_c2_a_bad_checksum_stops_the_reader_rather_than_skipping_the_record() {
        let mut seg = file_header();
        let mut third_payload_at = 0usize;
        for i in 0..4u8 {
            if i == 2 {
                third_payload_at = seg.len() + RECORD_HEADER_BYTES;
            }
            seg.extend_from_slice(&frame(KIND_CLIP, &[i; 16]));
        }
        seg[third_payload_at] ^= 0xFF;
        let r = replay(&seg);
        assert_eq!(r.records.len(), 2);
        match r.stop {
            Stop::Damaged { reason, .. } => assert!(reason.contains("checksum"), "{reason}"),
            other => panic!("expected damage, got {other:?}"),
        }
    }

    /// A sealed segment that ends exactly on a record boundary reports Clean with `sealed: true`,
    /// which is what makes the classification above available at all.
    #[test]
    fn a_sealed_segment_reports_itself_sealed() {
        let mut seg = segment(&[(KIND_CLIP, vec![1u8; 8])]);
        seg.extend_from_slice(SEAL_TRAILER);
        let r = replay(&seg);
        assert_eq!(r.records.len(), 1);
        assert_eq!(r.stop, Stop::Clean { sealed: true });
    }
}
