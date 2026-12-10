//! CRC-32, bitwise, with the reflected polynomial the app already uses.
//!
//! `DIBS-M57` names the seam: `src-tauri/src/capture/thumbnail.rs:448-463` already holds a CRC-32
//! with the reflected polynomial `0xEDB8_8320` at `:457`, written for PNG chunks, with a
//! known-value test at `:1243`. It is `fn crc32`, not `pub fn`, so a `sync` module cannot reach it
//! — which is why this model carries its own copy rather than pretending to share one.
//!
//! This is a MODEL. The real implementation has to decide whether to make that function `pub` or
//! to move it; this file is not that decision.

/// The reflected CRC-32 polynomial, the same constant as `capture/thumbnail.rs:457`.
const POLY: u32 = 0xEDB8_8320;

/// CRC-32 over a sequence of slices, so a caller can cover a header and a payload in one value
/// without concatenating them. `DIBS-M57`'s layout requires exactly that: the checksum covers
/// "the 6 header bytes that precede it, then the payload".
pub fn crc32_parts(parts: &[&[u8]]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for part in parts {
        for byte in *part {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                let mask = 0u32.wrapping_sub(crc & 1);
                crc = (crc >> 1) ^ (POLY & mask);
            }
        }
    }
    !crc
}

pub fn crc32(bytes: &[u8]) -> u32 {
    crc32_parts(&[bytes])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same known value `src-tauri/src/capture/thumbnail.rs:1243` asserts. If this model's CRC
    /// disagreed with the shipped one, every byte count in `DIBS-M57` would be measured against a
    /// different checksum than the product would compute.
    #[test]
    fn the_known_value_matches_the_shipped_crc32() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    /// `thumbnail.rs:1244`'s second assertion: splitting the input across two slices does not
    /// change the answer. This model depends on that property — the record checksum is computed
    /// over a header slice and a payload slice without joining them.
    #[test]
    fn splitting_the_input_does_not_change_the_answer() {
        assert_eq!(crc32_parts(&[b"1234", b"56789"]), 0xCBF4_3926);
        assert_eq!(crc32_parts(&[b"", b"123456789", b""]), 0xCBF4_3926);
    }
}
