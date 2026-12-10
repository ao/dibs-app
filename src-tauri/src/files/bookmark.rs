//! The path inside a macOS bookmark — the `book…` blob Finder stores for a sidebar favourite, a
//! recent folder and an alias file — read from its bytes, never resolved.
//!
//! **Read, not resolved**, on purpose. `NSURL URLByResolvingBookmarkData:` would find a file
//! that has moved, and to do that it may mount a server, wake a disk or ask a File Provider to
//! enumerate a cloud folder — none of which listing the user's places should ever do. The path
//! as it was saved is all a place row needs; whether it is still there is one `stat` the caller
//! makes, or does not.
//!
//! The layout (little-endian): `book`, the total length, a version, and the header's size; at
//! the header's end, the offset of the first table of contents; each TOC a count of
//! `(key, offset)` records and the offset of the next; each record an item of `(length, type,
//! bytes)`. Three keys are read: `0x1004`, the path's components (an array of UTF-8 strings);
//! `0x2002`, the volume's mount point; and `0xF017`, the name Finder shows. Every offset is
//! checked against the blob, every count against a limit, and a component that could climb
//! (`..`, `.`, empty, or holding a `/`) refuses the whole bookmark.

use std::path::PathBuf;

const MAGIC: &[u8; 4] = b"book";
const KEY_PATH: u32 = 0x1004;
const KEY_VOLUME_PATH: u32 = 0x2002;
const KEY_NAME: u32 = 0xF017;
const TYPE_STRING: u32 = 0x0101;
const TYPE_ARRAY: u32 = 0x0601;
const TOC_MAGIC: u32 = 0xFFFF_FFFE;

/// Limits on what one bookmark may claim.
const MAX_TOCS: usize = 8;
const MAX_RECORDS: usize = 512;
const MAX_COMPONENTS: usize = 128;
const MAX_STRING: usize = 4096;

/// What a bookmark names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub path: PathBuf,
    /// What Finder calls it, when the bookmark says.
    pub name: Option<String>,
    /// The mount point of the volume it is on (`/` for the start-up disk).
    pub volume: Option<PathBuf>,
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

struct Blob<'a> {
    bytes: &'a [u8],
    base: usize,
}

impl Blob<'_> {
    /// The item at `offset` (from the data area): its type and its bytes.
    fn item(&self, offset: u32) -> Option<(u32, &[u8])> {
        let at = self.base.checked_add(usize::try_from(offset).ok()?)?;
        let len = usize::try_from(u32_at(self.bytes, at)?).ok()?;
        let kind = u32_at(self.bytes, at.checked_add(4)?)?;
        let start = at.checked_add(8)?;
        Some((kind, self.bytes.get(start..start.checked_add(len)?)?))
    }

    fn string(&self, offset: u32) -> Option<String> {
        let (kind, body) = self.item(offset)?;
        if kind != TYPE_STRING || body.len() > MAX_STRING {
            return None;
        }
        String::from_utf8(body.to_vec()).ok()
    }

    fn strings(&self, offset: u32) -> Option<Vec<String>> {
        let (kind, body) = self.item(offset)?;
        if kind != TYPE_ARRAY || body.len() % 4 != 0 || body.len() / 4 > MAX_COMPONENTS {
            return None;
        }
        body.chunks_exact(4)
            .map(|c| self.string(u32::from_le_bytes([c[0], c[1], c[2], c[3]])))
            .collect()
    }
}

/// The path, name and volume a bookmark's bytes name, or `None` for anything that is not a
/// well-formed bookmark with a safe absolute path in it.
pub fn parse(bytes: &[u8]) -> Option<Bookmark> {
    if bytes.len() < 16 || &bytes[..4] != MAGIC {
        return None;
    }
    let base = usize::try_from(u32_at(bytes, 12)?).ok()?;
    if base < 16 || base >= bytes.len() {
        return None;
    }
    let blob = Blob { bytes, base };
    let mut toc = u32_at(bytes, base)?;
    let (mut components, mut name, mut volume) = (None, None, None);
    for _ in 0..MAX_TOCS {
        if toc == 0 {
            break;
        }
        let at = base.checked_add(usize::try_from(toc).ok()?)?;
        if u32_at(bytes, at.checked_add(4)?)? != TOC_MAGIC {
            return None;
        }
        let next = u32_at(bytes, at.checked_add(12)?)?;
        let count = usize::try_from(u32_at(bytes, at.checked_add(16)?)?).ok()?;
        if count > MAX_RECORDS {
            return None;
        }
        for i in 0..count {
            let record = at.checked_add(20)?.checked_add(i.checked_mul(12)?)?;
            let key = u32_at(bytes, record)?;
            let offset = u32_at(bytes, record.checked_add(4)?)?;
            // The first table describes the bookmark's target; a later one can describe something
            // else — for a folder on a mounted disk image, the image's own file in
            // `/private/var/folders/…` — so the first answer for each key is the one kept.
            match key {
                KEY_PATH if components.is_none() => components = blob.strings(offset),
                KEY_NAME if name.is_none() => name = blob.string(offset),
                KEY_VOLUME_PATH if volume.is_none() => volume = blob.string(offset),
                _ => {}
            }
        }
        // A table naming itself as the next one is a loop, not a list.
        if next == toc {
            break;
        }
        toc = next;
    }
    let components = components?;
    if components.is_empty()
        || components.iter().any(|c| c.is_empty() || c == "." || c == ".." || c.contains('/') || c.contains('\0'))
    {
        return None;
    }
    let mut path = PathBuf::from("/");
    path.extend(&components);
    let volume = volume.filter(|v| v.starts_with('/') && !v.contains('\0')).map(PathBuf::from);
    Some(Bookmark { path, name: name.filter(|n| !n.trim().is_empty() && !n.contains('\0')), volume })
}

/// Writes a minimal bookmark, for tests and the fuzz seeds.
#[cfg(any(test, fuzzing))]
pub fn write(components: &[&str], name: Option<&str>, volume: &str) -> Vec<u8> {
    write_with_second(components, name, volume, None)
}

/// [`write`], with a second table of contents describing something else (as macOS writes for a
/// folder on a disk image: the image's own file).
#[cfg(any(test, fuzzing))]
pub fn write_with_second(components: &[&str], name: Option<&str>, volume: &str, second: Option<&[&str]>) -> Vec<u8> {
    let mut data: Vec<u8> = Vec::new();
    // The data area starts with the first TOC's offset, filled in at the end.
    data.extend_from_slice(&0u32.to_le_bytes());
    let item = |data: &mut Vec<u8>, kind: u32, body: &[u8]| -> u32 {
        while data.len() % 4 != 0 {
            data.push(0);
        }
        let at = data.len() as u32;
        data.extend_from_slice(&(body.len() as u32).to_le_bytes());
        data.extend_from_slice(&kind.to_le_bytes());
        data.extend_from_slice(body);
        at
    };
    let parts: Vec<u32> = components.iter().map(|c| item(&mut data, TYPE_STRING, c.as_bytes())).collect();
    let array: Vec<u8> = parts.iter().flat_map(|o| o.to_le_bytes()).collect();
    let path = item(&mut data, TYPE_ARRAY, &array);
    let vol = item(&mut data, TYPE_STRING, volume.as_bytes());
    let mut records = vec![(KEY_PATH, path), (KEY_VOLUME_PATH, vol)];
    if let Some(name) = name {
        records.push((KEY_NAME, item(&mut data, TYPE_STRING, name.as_bytes())));
    }
    let second_records = second.map(|parts| {
        let offs: Vec<u32> = parts.iter().map(|c| item(&mut data, TYPE_STRING, c.as_bytes())).collect();
        let array: Vec<u8> = offs.iter().flat_map(|o| o.to_le_bytes()).collect();
        let path = item(&mut data, TYPE_ARRAY, &array);
        let vol = item(&mut data, TYPE_STRING, b"/");
        vec![(KEY_PATH, path), (KEY_VOLUME_PATH, vol)]
    });
    let toc_of = |data: &mut Vec<u8>, records: &[(u32, u32)], next: u32| -> usize {
        while data.len() % 4 != 0 {
            data.push(0);
        }
        let at = data.len();
        data.extend_from_slice(&((records.len() * 12 + 12) as u32).to_le_bytes());
        data.extend_from_slice(&TOC_MAGIC.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&next.to_le_bytes());
        data.extend_from_slice(&(records.len() as u32).to_le_bytes());
        for (key, offset) in records {
            data.extend_from_slice(&key.to_le_bytes());
            data.extend_from_slice(&offset.to_le_bytes());
            data.extend_from_slice(&0u32.to_le_bytes());
        }
        at
    };
    let toc = toc_of(&mut data, &records, 0) as u32;
    if let Some(second) = second_records {
        let next = toc_of(&mut data, &second, 0) as u32;
        // Link the first table to the second: its `next` field is 12 bytes in.
        let at = toc as usize + 12;
        data[at..at + 4].copy_from_slice(&next.to_le_bytes());
    }
    data[0..4].copy_from_slice(&toc.to_le_bytes());
    let header = 48u32;
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&(header + data.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x1004_0000u32.to_le_bytes());
    out.extend_from_slice(&header.to_le_bytes());
    out.resize(header as usize, 0);
    out.extend_from_slice(&data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_bookmark_names_its_path_volume_and_finders_name() {
        let bytes = write(&["Users", "me", "Library", "CloudStorage", "OneDrive-contoso.com", "Customers"], Some("Customers"), "/");
        let got = parse(&bytes).unwrap();
        assert_eq!(got.path, PathBuf::from("/Users/me/Library/CloudStorage/OneDrive-contoso.com/Customers"));
        assert_eq!(got.name.as_deref(), Some("Customers"));
        assert_eq!(got.volume, Some(PathBuf::from("/")));
    }

    #[test]
    fn the_first_table_names_the_target_and_a_later_one_never_replaces_it() {
        // Measured on this Mac: a bookmark of `/Volumes/Some Installer/Applications` (a mounted disk
        // image) carries a second table whose path is the image's file in `/private/var/folders`.
        let bytes = write_with_second(
            &["Volumes", "Some Installer", "Applications"],
            None,
            "/Volumes/Some Installer",
            Some(&["private", "var", "folders", "x", "Some Installer.dmg"]),
        );
        let got = parse(&bytes).unwrap();
        assert_eq!(got.path, PathBuf::from("/Volumes/Some Installer/Applications"));
        assert_eq!(got.volume, Some(PathBuf::from("/Volumes/Some Installer")));
    }

    #[test]
    fn a_path_that_could_climb_or_hide_refuses_the_whole_bookmark() {
        for bad in [&["Users", "..", "etc"][..], &["Users", ""], &["a/b"], &["."], &["x\0y"]] {
            assert!(parse(&write(bad, None, "/")).is_none(), "{bad:?}");
        }
        assert!(parse(b"alis0000000000000000").is_none());
        assert!(parse(b"book").is_none());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        /// Whatever a bookmark's bytes are, reading one never panics, and what it names is
        /// absolute with nothing in it that climbs.
        #[test]
        fn any_bytes_are_either_refused_or_a_safe_absolute_path(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
            let mut bytes = bytes;
            if bytes.len() >= 4 {
                bytes[..4].copy_from_slice(MAGIC);
            }
            if let Some(b) = parse(&bytes) {
                prop_assert!(b.path.is_absolute());
                prop_assert!(b.path.components().all(|c| !matches!(c, std::path::Component::ParentDir)));
            }
        }

        /// A well-formed bookmark round-trips its components.
        #[test]
        fn a_written_path_reads_back(parts in proptest::collection::vec("[A-Za-z0-9 ._-]{1,12}", 1..8)) {
            prop_assume!(parts.iter().all(|p| p != "." && p != ".."));
            let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
            let got = parse(&write(&refs, None, "/")).unwrap();
            let mut want = PathBuf::from("/");
            want.extend(&parts);
            prop_assert_eq!(got.path, want);
        }
    }
}
