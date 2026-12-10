//! Just enough of a binary property list to read two of Finder's files: the sidebar's favourites
//! (`com.apple.LSSharedFileList.FavoriteItems.sfl4`, an `NSKeyedArchiver` archive) and its recent
//! folders (`FXRecentFolders` in `com.apple.finder.plist`).
//!
//! **The bytes are another program's, so every number in them is a claim to check.** A
//! `bplist00` ends with a 32-byte trailer naming the offset table; the table gives each object's
//! offset; a container is a count and then references. Every offset, count and reference is
//! checked against the length of the file before it is used; nothing recurses (a caller walks
//! one level at a time, and an archive's references are followed only as far as the caller
//! asks); and nothing is allocated for an object larger than the caller's own limit. The same
//! design as `recall::source::bplist`, which reads one kind of object; this one reads the five
//! these files hold — dictionaries, arrays, data, strings and the archiver's `UID`s.

/// Big-endian unsigned integer of one to eight bytes.
fn be(bytes: &[u8]) -> Option<u64> {
    (!bytes.is_empty() && bytes.len() <= 8).then(|| bytes.iter().fold(0u64, |acc, b| (acc << 8) | u64::from(*b)))
}

/// A parsed trailer over borrowed bytes.
pub struct Doc<'a> {
    bytes: &'a [u8],
    offset_size: usize,
    ref_size: usize,
    count: usize,
    table: usize,
    top: usize,
}

/// One object's type, as the marker's high nibble names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Int,
    Data,
    Ascii,
    Utf16,
    Uid,
    Array,
    Dict,
    Other,
}

impl<'a> Doc<'a> {
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < 8 + 32 || &bytes[..8] != b"bplist00" {
            return None;
        }
        let trailer = &bytes[bytes.len() - 32..];
        let offset_size = usize::from(trailer[6]);
        let ref_size = usize::from(trailer[7]);
        if !(1..=8).contains(&offset_size) || !(1..=8).contains(&ref_size) {
            return None;
        }
        let count = usize::try_from(be(&trailer[8..16])?).ok()?;
        let top = usize::try_from(be(&trailer[16..24])?).ok()?;
        let table = usize::try_from(be(&trailer[24..32])?).ok()?;
        let table_end = table.checked_add(count.checked_mul(offset_size)?)?;
        if count == 0 || top >= count || table < 8 || table_end > bytes.len() - 32 {
            return None;
        }
        Some(Self { bytes, offset_size, ref_size, count, table, top })
    }

    pub fn top(&self) -> usize {
        self.top
    }

    /// How many objects the file says it has.
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn offset(&self, object: usize) -> Option<usize> {
        if object >= self.count {
            return None;
        }
        let at = self.table.checked_add(object.checked_mul(self.offset_size)?)?;
        let offset = usize::try_from(be(self.bytes.get(at..at.checked_add(self.offset_size)?)?)?).ok()?;
        (8..self.table).contains(&offset).then_some(offset)
    }

    /// The marker's nibbles, the length it states, and where the contents begin.
    fn header(&self, object: usize) -> Option<(u8, usize, usize)> {
        let at = self.offset(object)?;
        let marker = *self.bytes.get(at)?;
        let (kind, short) = (marker >> 4, usize::from(marker & 0x0F));
        // Ints and UIDs carry their width in the low nibble, never an extended length.
        if kind == 0x1 || kind == 0x8 || short != 0x0F {
            return Some((kind, short, at + 1));
        }
        let int = *self.bytes.get(at + 1)?;
        if int >> 4 != 0x1 || int & 0x0F > 3 {
            return None;
        }
        let width = 1usize << (int & 0x0F);
        let len = usize::try_from(be(self.bytes.get(at + 2..at + 2 + width)?)?).ok()?;
        Some((kind, len, at + 2 + width))
    }

    pub fn kind(&self, object: usize) -> Kind {
        match self.header(object).map(|(k, _, _)| k) {
            Some(0x1) => Kind::Int,
            Some(0x4) => Kind::Data,
            Some(0x5) => Kind::Ascii,
            Some(0x6) => Kind::Utf16,
            Some(0x8) => Kind::Uid,
            Some(0xA) => Kind::Array,
            Some(0xD) => Kind::Dict,
            _ => Kind::Other,
        }
    }

    fn reference(&self, at: usize) -> Option<usize> {
        let r = usize::try_from(be(self.bytes.get(at..at.checked_add(self.ref_size)?)?)?).ok()?;
        (r < self.count).then_some(r)
    }

    /// An ASCII or UTF-16 string of at most `max` characters.
    pub fn string(&self, object: usize, max: usize) -> Option<String> {
        let (kind, len, at) = self.header(object)?;
        if len > max {
            return None;
        }
        match kind {
            0x5 => {
                let bytes = self.bytes.get(at..at.checked_add(len)?)?;
                bytes.is_ascii().then(|| String::from_utf8_lossy(bytes).into_owned())
            }
            0x6 => {
                let bytes = self.bytes.get(at..at.checked_add(len.checked_mul(2)?)?)?;
                let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                String::from_utf16(&units).ok()
            }
            _ => None,
        }
    }

    /// A data object's bytes, if it is one and holds at most `max` of them.
    pub fn data(&self, object: usize, max: usize) -> Option<&'a [u8]> {
        let (kind, len, at) = self.header(object)?;
        if kind != 0x4 || len > max {
            return None;
        }
        self.bytes.get(at..at.checked_add(len)?)
    }

    /// An unsigned integer or an archiver `UID`.
    pub fn uint(&self, object: usize) -> Option<u64> {
        let (kind, nibble, at) = self.header(object)?;
        let width = match kind {
            0x1 if nibble <= 3 => 1usize << nibble,
            0x8 => nibble + 1,
            _ => return None,
        };
        be(self.bytes.get(at..at.checked_add(width)?)?)
    }

    /// An array's elements, as object references — at most `max` of them.
    pub fn array(&self, object: usize, max: usize) -> Option<Vec<usize>> {
        let (kind, len, at) = self.header(object)?;
        if kind != 0xA || len > max || len > self.count {
            return None;
        }
        (0..len).map(|i| self.reference(at.checked_add(i.checked_mul(self.ref_size)?)?)).collect()
    }

    /// The value under `key` in the dictionary `object`.
    pub fn lookup(&self, object: usize, key: &str) -> Option<usize> {
        let (kind, len, at) = self.header(object)?;
        if kind != 0xD || len > self.count {
            return None;
        }
        let values = at.checked_add(len.checked_mul(self.ref_size)?)?;
        (0..len).find_map(|i| {
            let k = self.reference(at + i * self.ref_size)?;
            (self.string(k, 256).as_deref() == Some(key))
                .then(|| self.reference(values + i * self.ref_size))
                .flatten()
        })
    }

    /// Follow an archiver `UID` to the object it names — `$objects[uid]` — or return `object`
    /// itself when it is not one. `objects` is the archive's `$objects` array.
    pub fn deref(&self, object: usize, objects: &[usize]) -> Option<usize> {
        if self.kind(object) == Kind::Uid {
            let index = usize::try_from(self.uint(object)?).ok()?;
            objects.get(index).copied()
        } else {
            Some(object)
        }
    }
}

/// Writes small `bplist00` files, for tests and the fuzz seeds: objects in order, the first one
/// the top, two-byte references and four-byte offsets.
#[cfg(any(test, fuzzing))]
pub mod write {
    #[derive(Debug, Clone)]
    pub enum Obj {
        Ascii(String),
        Utf16(String),
        Data(Vec<u8>),
        Int(u64),
        Uid(u64),
        Array(Vec<u16>),
        Dict(Vec<(u16, u16)>),
    }

    fn len_marker(out: &mut Vec<u8>, kind: u8, len: usize) {
        if len < 15 {
            out.push((kind << 4) | len as u8);
        } else {
            out.push((kind << 4) | 0x0F);
            out.push(0x13);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
    }

    pub fn bplist(objects: &[Obj]) -> Vec<u8> {
        let mut out = b"bplist00".to_vec();
        let mut offsets = Vec::new();
        for obj in objects {
            offsets.push(out.len() as u32);
            match obj {
                Obj::Ascii(s) => {
                    len_marker(&mut out, 0x5, s.len());
                    out.extend_from_slice(s.as_bytes());
                }
                Obj::Utf16(s) => {
                    let units: Vec<u16> = s.encode_utf16().collect();
                    len_marker(&mut out, 0x6, units.len());
                    for u in units {
                        out.extend_from_slice(&u.to_be_bytes());
                    }
                }
                Obj::Data(d) => {
                    len_marker(&mut out, 0x4, d.len());
                    out.extend_from_slice(d);
                }
                Obj::Int(n) => {
                    out.push(0x13);
                    out.extend_from_slice(&n.to_be_bytes());
                }
                Obj::Uid(n) => {
                    out.push(0x83);
                    out.extend_from_slice(&(*n as u32).to_be_bytes());
                }
                Obj::Array(items) => {
                    len_marker(&mut out, 0xA, items.len());
                    for r in items {
                        out.extend_from_slice(&r.to_be_bytes());
                    }
                }
                Obj::Dict(pairs) => {
                    len_marker(&mut out, 0xD, pairs.len());
                    for (k, _) in pairs {
                        out.extend_from_slice(&k.to_be_bytes());
                    }
                    for (_, v) in pairs {
                        out.extend_from_slice(&v.to_be_bytes());
                    }
                }
            }
        }
        let table = out.len() as u64;
        for o in &offsets {
            out.extend_from_slice(&o.to_be_bytes());
        }
        let mut trailer = vec![0u8; 6];
        trailer.push(4);
        trailer.push(2);
        trailer.extend_from_slice(&(objects.len() as u64).to_be_bytes());
        trailer.extend_from_slice(&0u64.to_be_bytes());
        trailer.extend_from_slice(&table.to_be_bytes());
        out.extend_from_slice(&trailer);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::write::{bplist, Obj};
    use super::*;

    #[test]
    fn reads_the_five_kinds_it_needs() {
        let bytes = bplist(&[
            Obj::Dict(vec![(1, 2), (3, 4), (5, 6)]),
            Obj::Ascii("name".into()),
            Obj::Utf16("Café".into()),
            Obj::Ascii("blob".into()),
            Obj::Data(vec![1, 2, 3]),
            Obj::Ascii("list".into()),
            Obj::Array(vec![7, 8]),
            Obj::Uid(9),
            Obj::Int(300),
        ]);
        let doc = Doc::parse(&bytes).unwrap();
        let top = doc.top();
        assert_eq!(doc.string(doc.lookup(top, "name").unwrap(), 64).as_deref(), Some("Café"));
        assert_eq!(doc.data(doc.lookup(top, "blob").unwrap(), 64), Some(&[1u8, 2, 3][..]));
        let list = doc.array(doc.lookup(top, "list").unwrap(), 8).unwrap();
        assert_eq!(list, [7, 8]);
        assert_eq!(doc.kind(7), Kind::Uid);
        assert_eq!(doc.uint(7), Some(9));
        assert_eq!(doc.uint(8), Some(300));
        assert!(doc.lookup(top, "missing").is_none());
    }

    #[test]
    fn every_claim_in_the_bytes_is_checked_before_it_is_used() {
        let good = bplist(&[Obj::Array(vec![0, 0, 0]), Obj::Data(vec![0; 40])]);
        assert!(Doc::parse(&good).is_some());
        // A reference past the object count, a length past the end, a truncated trailer.
        let mut bad_ref = good.clone();
        bad_ref[10] = 0x7F;
        let doc = Doc::parse(&bad_ref).unwrap();
        assert!(doc.array(0, 8).is_none());
        let mut long = good.clone();
        // The data object's marker is at 15 (after the array's marker and three references),
        // then `0x13` and its eight-byte length: make that length enormous.
        assert_eq!((long[15], long[16]), (0x4F, 0x13));
        long[17] = 0x7F;
        let doc = Doc::parse(&long);
        assert!(doc.is_none_or(|d| d.data(1, usize::MAX).is_none()));
        assert!(Doc::parse(&good[..good.len() - 1]).is_none());
        assert!(Doc::parse(b"bplist00").is_none());
        // Limits are the caller's: a 40-byte blob is refused under a 10-byte limit.
        assert!(Doc::parse(&good).unwrap().data(1, 10).is_none());
    }
}
