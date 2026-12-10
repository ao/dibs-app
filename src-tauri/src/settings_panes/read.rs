//! Every file the catalogue reads, read one way: bounded, never through a link, never a FIFO.
//!
//! Most of what [`super::catalogue`] reads is on the sealed system volume, but not all of it:
//! `~/Library/PreferencePanes` is the user's to write, and anything there is untrusted input. So
//! one reader serves every path, and the rules are the untrusted ones (COMMON.md's bug class 10):
//!
//! - **The size is checked before a byte is read** ([`bounded`]), on the open handle's own
//!   `fstat`, and the read itself is capped at that size, so a file that grows mid-read is cut
//!   rather than followed.
//! - **`O_NOFOLLOW | O_NONBLOCK`**: a link at the last component is refused, and a FIFO swapped
//!   in opens without waiting for a writer and is then refused as not a regular file.
//! - **A plist's expansion is bounded too** ([`plist_bounded`]). A binary plist can share one
//!   object between many parents, and `plist`'s reader follows every reference — a few hundred
//!   bytes can name a tree of billions of nodes (the reason `recall::source` walks its archives
//!   itself). So its values, and the bytes of text and data they name, are counted first, and a
//!   plist over [`MAX_EVENTS`] values or [`EXPANSION`] × its own size is refused before any tree is
//!   built.

use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;

/// The most plist events one file may expand to. The largest file the catalogue reads on macOS
/// 26.7.1 is Privacy & Security's `Localizable.loctable` (2.2 MB, every language): about 200,000
/// events. Ten times that is room for a release with more languages and nothing like a bomb.
pub const MAX_EVENTS: usize = 2_000_000;

/// The bytes of the regular file at `path`, if it is at most `max` bytes — or `None` for a file
/// that is missing, larger, a link, a FIFO, a device or a directory.
pub fn bounded(path: &Path, max: u64) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > max {
        return None;
    }
    let file = open_no_follow(path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.file_type().is_file() || opened.len() > max {
        return None;
    }
    let mut out = Vec::with_capacity(usize::try_from(opened.len()).unwrap_or(0));
    // `take(max + 1)`, so a file that grew past the limit after the `fstat` is seen as too big
    // rather than read in part as if it were whole.
    file.take(max.saturating_add(1)).read_to_end(&mut out).ok()?;
    if out.len() as u64 > max {
        return None;
    }
    Some(out)
}

/// `bounded`, parsed as a plist (XML or binary) whose expansion is under [`MAX_EVENTS`].
pub fn plist_at(path: &Path, max: u64) -> Option<plist::Value> {
    plist_bounded(&bounded(path, max)?, MAX_EVENTS)
}

/// How many bytes of text and data a plist may name for each byte of the file: [`EXPANSION`] ×
/// the file, and never less than [`MIN_TEXT_BYTES`]. Apple's writer shares a string every table
/// repeats (a key in each of 42 languages), so a real loctable names more than it holds — measured
/// on macOS 26.7.1, at most 6.4× for an `InfoPlist` or `Localizable` table, 16.7× for any loctable
/// in the extensions folder, and under 2.5× for every one over 64 KB;
/// a shared-reference bomb names thousands of times more — 20 KB naming 67 MB, or a half-megabyte
/// `Info.plist` naming 38 GB, each under [`MAX_EVENTS`] (re-check #6). So a user-writable
/// `Info.plist` (512 KB at most) can name 16 MB, never gigabytes.
pub const EXPANSION: usize = 32;
pub const MIN_TEXT_BYTES: usize = 1024 * 1024;

/// The plist in `bytes`, or `None` when it is not one, or would expand past `max_events` values or
/// past [`EXPANSION`] × its own size in text and data.
///
/// Two passes: the values are counted first, through `plist`'s own deserializer, which is where a
/// shared-reference bomb shows itself — both counts stop at their bounds, before the tree it names
/// is ever built (`plist`'s binary reader copies a shared object again for every reference) — and
/// only a plist that passed is built into a [`plist::Value`].
pub fn plist_bounded(bytes: &[u8], max_events: usize) -> Option<plist::Value> {
    BUDGET.with(|left| left.set(max_events));
    TEXT_BUDGET.with(|left| left.set(bytes.len().saturating_mul(EXPANSION).max(MIN_TEXT_BYTES)));
    plist::from_bytes::<Counted>(bytes).ok()?;
    plist::Value::from_reader(Cursor::new(bytes)).ok()
}

thread_local! {
    /// How many more values the plist being counted on this thread may hold.
    static BUDGET: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many more bytes of text and data it may name.
    static TEXT_BUDGET: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A plist value counted and thrown away: every node spends one of [`BUDGET`], and every string or
/// data its length of [`TEXT_BUDGET`].
struct Counted;

impl<'de> serde::Deserialize<'de> for Counted {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Counting)
    }
}

struct Counting;

/// [`spend`], and `len` bytes of text or data.
fn spend_text<E: serde::de::Error>(len: usize) -> Result<Counted, E> {
    TEXT_BUDGET.with(|left| match left.get().checked_sub(len) {
        Some(rest) => {
            left.set(rest);
            Ok(())
        }
        None => Err(E::custom("the plist names more text than its bound")),
    })?;
    spend()
}

fn spend<E: serde::de::Error>() -> Result<Counted, E> {
    BUDGET.with(|left| match left.get() {
        0 => Err(E::custom("the plist expands past its bound")),
        n => {
            left.set(n - 1);
            Ok(Counted)
        }
    })
}

impl<'de> serde::de::Visitor<'de> for Counting {
    type Value = Counted;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a plist value")
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Counted, E> {
        spend()
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Counted, E> {
        spend()
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Counted, E> {
        spend()
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Counted, E> {
        spend()
    }
    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Counted, E> {
        spend_text(text.len())
    }
    fn visit_bytes<E: serde::de::Error>(self, data: &[u8]) -> Result<Counted, E> {
        spend_text(data.len())
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Counted, E> {
        spend()
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Counted, E> {
        spend()
    }
    fn visit_some<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Counted, D::Error> {
        spend()?;
        serde::Deserialize::deserialize(deserializer)
    }
    fn visit_newtype_struct<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Counted, D::Error> {
        spend()?;
        serde::Deserialize::deserialize(deserializer)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Counted, A::Error> {
        spend()?;
        while seq.next_element::<Counted>()?.is_some() {}
        Ok(Counted)
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Counted, A::Error> {
        spend()?;
        while map.next_key::<Counted>()?.is_some() {
            map.next_value::<Counted>()?;
        }
        Ok(Counted)
    }
}

fn open_no_follow(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_over_the_limit_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big");
        fs::write(&path, vec![b'x'; 101]).unwrap();
        assert!(bounded(&path, 100).is_none());
        assert_eq!(bounded(&path, 101).map(|b| b.len()), Some(101));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_never_followed() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.plist");
        fs::write(&real, b"<plist><string>x</string></plist>").unwrap();
        let link = dir.path().join("link.plist");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(bounded(&link, 1024).is_none());
        assert!(bounded(&real, 1024).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_waiting_for_a_writer() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("Info.plist");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: a valid NUL-terminated path and an ordinary mode.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(bounded(&fifo, 1024).is_none());
    }

    /// A binary plist whose objects share their children: n levels of a two-element array whose
    /// elements are both the next level, so 2^n leaves from about n objects.
    fn shared_reference_bomb(levels: u8) -> Vec<u8> {
        // Objects: 0 = the leaf (an empty string), 1..=levels = arrays [prev, prev].
        let count = usize::from(levels) + 1;
        let mut objects: Vec<Vec<u8>> = vec![vec![0x50]]; // ASCII string, length 0
        for i in 1..count {
            let prev = u8::try_from(i - 1).unwrap();
            objects.push(vec![0xA2, prev, prev]); // array of 2, one-byte refs
        }
        let mut out = b"bplist00".to_vec();
        let mut offsets = Vec::new();
        for object in &objects {
            offsets.push(u8::try_from(out.len()).unwrap());
            out.extend_from_slice(object);
        }
        let table = out.len();
        out.extend_from_slice(&offsets);
        // Trailer: 6 unused, offset size 1, ref size 1, object count, top object, table offset.
        out.extend_from_slice(&[0; 6]);
        out.push(1);
        out.push(1);
        out.extend_from_slice(&(count as u64).to_be_bytes());
        out.extend_from_slice(&((count - 1) as u64).to_be_bytes());
        out.extend_from_slice(&(table as u64).to_be_bytes());
        out
    }

    /// One string object, referenced `refs` times from one array: a file of `len + refs` bytes that
    /// names `len × refs` bytes of text (re-check #6: 20 KB naming 67 MB, under the value bound).
    fn shared_string_bomb(len: usize, refs: usize) -> Vec<u8> {
        let mut out = b"bplist00".to_vec();
        let string_at = out.len();
        out.push(0x5F); // ASCII string, length follows as an int
        out.push(0x12); // a 4-byte int
        out.extend_from_slice(&(len as u32).to_be_bytes());
        out.extend(std::iter::repeat_n(b'x', len));
        let array_at = out.len();
        out.push(0xAF); // array, length follows
        out.push(0x12);
        out.extend_from_slice(&(refs as u32).to_be_bytes());
        out.extend(std::iter::repeat_n(0u8, refs)); // every element is object 0, the string
        let table = out.len();
        out.extend_from_slice(&(string_at as u32).to_be_bytes());
        out.extend_from_slice(&(array_at as u32).to_be_bytes());
        // Trailer: 6 unused, offset size 4, ref size 1, two objects, the top is the array.
        out.extend_from_slice(&[0; 6]);
        out.push(4);
        out.push(1);
        out.extend_from_slice(&2u64.to_be_bytes());
        out.extend_from_slice(&1u64.to_be_bytes());
        out.extend_from_slice(&(table as u64).to_be_bytes());
        out
    }

    #[test]
    fn a_plist_whose_text_expands_past_its_byte_bound_is_refused_before_it_is_built() {
        let small = shared_string_bomb(10, 3);
        assert!(plist_bounded(&small, MAX_EVENTS).is_some(), "three references to a short string is a plist");
        let bomb = shared_string_bomb(20_000, 3_300);
        assert!(bomb.len() < 24_000, "23 KB…");
        assert!(plist_bounded(&bomb, MAX_EVENTS).is_none(), "…naming 66 MB of text is refused");
    }

    #[test]
    fn a_plist_that_expands_past_the_bound_is_refused_before_it_is_built() {
        let small = shared_reference_bomb(4);
        assert!(plist_bounded(&small, 1_000).is_some(), "16 leaves is a plist, not a bomb");
        let bomb = shared_reference_bomb(40);
        assert!(bomb.len() < 400, "a few hundred bytes…");
        assert!(plist_bounded(&bomb, MAX_EVENTS).is_none(), "…naming 2^40 leaves is refused");
    }
}
