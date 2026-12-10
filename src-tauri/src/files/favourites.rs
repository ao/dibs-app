//! Finder's own lists of places: the sidebar's Favourites and its recent folders. Best effort —
//! both are another program's private files, and when either is missing, unreadable or in a
//! shape this does not know, the answer is "no favourites", never an error.
//!
//! - **Favourites**, `~/Library/Application Support/com.apple.sharedfilelist/
//!   com.apple.LSSharedFileList.FavoriteItems.sfl4` (`.sfl3`, `.sfl2` on older systems): an
//!   `NSKeyedArchiver` archive whose root dictionary's `items` are dictionaries with a
//!   `Bookmark`. The owner's include `OneDrive › Customers`, which is the reason this exists.
//! - **Recent folders**, `FXRecentFolders` in `~/Library/Preferences/com.apple.finder.plist`: an
//!   array of `{ name, file-bookmark }`.
//!
//! Both are read through [`super::bplist`] and [`super::bookmark`], so neither resolves a
//! bookmark (no mounting, no File Provider), and both are bounded: the file by size, the items
//! by count.

use std::path::{Path, PathBuf};

use super::bookmark::{self, Bookmark};
use super::bplist::{Doc, Kind};

/// Neither file is anywhere near this; a larger one is not one Finder wrote.
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// More items than any sidebar holds.
pub const MAX_ITEMS: usize = 256;
const MAX_BOOKMARK_BYTES: usize = 64 * 1024;

/// Where the favourites live, newest format first.
pub fn favourites_files(home: &Path) -> Vec<PathBuf> {
    let dir = home.join("Library/Application Support/com.apple.sharedfilelist");
    ["sfl4", "sfl3", "sfl2"]
        .iter()
        .map(|ext| dir.join(format!("com.apple.LSSharedFileList.FavoriteItems.{ext}")))
        .collect()
}

/// Finder's preferences, where its recent folders are.
pub fn finder_preferences(home: &Path) -> PathBuf {
    home.join("Library/Preferences/com.apple.finder.plist")
}

/// A file's bytes, if it is a regular file of at most `MAX_FILE_BYTES` — read through the
/// counted, non-blocking door.
pub fn read_small(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let file = super::disk::open_regular(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_FILE_BYTES).then_some(bytes)
}

/// The value under `key` in a keyed-archiver dictionary (`NS.keys` / `NS.objects`).
fn archived_get(doc: &Doc<'_>, objects: &[usize], dict: usize, key: &str) -> Option<usize> {
    let keys = doc.array(doc.lookup(dict, "NS.keys")?, MAX_ITEMS)?;
    let values = doc.array(doc.lookup(dict, "NS.objects")?, MAX_ITEMS)?;
    if keys.len() != values.len() {
        return None;
    }
    keys.iter().zip(&values).find_map(|(k, v)| {
        let k = doc.deref(*k, objects)?;
        (doc.string(k, 256).as_deref() == Some(key)).then(|| doc.deref(*v, objects)).flatten()
    })
}

/// The sidebar's favourites, in the sidebar's order, from an archive's bytes.
pub fn parse_favourites(bytes: &[u8]) -> Vec<Bookmark> {
    parse_favourites_inner(bytes).unwrap_or_default()
}

fn parse_favourites_inner(bytes: &[u8]) -> Option<Vec<Bookmark>> {
    let doc = Doc::parse(bytes)?;
    let top = doc.top();
    let objects = doc.array(doc.lookup(top, "$objects")?, 100_000)?;
    let root = doc.deref(doc.lookup(doc.lookup(top, "$top")?, "root")?, &objects)?;
    let items = archived_get(&doc, &objects, root, "items")?;
    let list = doc.array(doc.lookup(items, "NS.objects")?, MAX_ITEMS)?;
    let mut out = Vec::new();
    for item in list {
        let Some(item) = doc.deref(item, &objects) else { continue };
        // A hidden favourite (unticked in Finder's settings) is not one to offer.
        if let Some(visibility) = archived_get(&doc, &objects, item, "visibility") {
            if doc.kind(visibility) == Kind::Int && doc.uint(visibility).is_some_and(|v| v != 0) {
                continue;
            }
        }
        let Some(data) = archived_get(&doc, &objects, item, "Bookmark").and_then(|b| doc.data(b, MAX_BOOKMARK_BYTES)) else {
            continue;
        };
        if let Some(mark) = bookmark::parse(data) {
            out.push(mark);
        }
    }
    Some(out)
}

/// Finder's recent folders, most recent first, from its preferences' bytes.
pub fn parse_recent_folders(bytes: &[u8]) -> Vec<Bookmark> {
    let Some(doc) = Doc::parse(bytes) else { return Vec::new() };
    let Some(list) = doc.lookup(doc.top(), "FXRecentFolders").and_then(|l| doc.array(l, MAX_ITEMS)) else {
        return Vec::new();
    };
    list.into_iter()
        .filter_map(|entry| {
            let data = doc.data(doc.lookup(entry, "file-bookmark")?, MAX_BOOKMARK_BYTES)?;
            let mut mark = bookmark::parse(data)?;
            if mark.name.is_none() {
                mark.name = doc.lookup(entry, "name").and_then(|n| doc.string(n, 1024));
            }
            Some(mark)
        })
        .collect()
}

/// The favourites on this Mac: the first archive that reads.
pub fn favourites(home: &Path) -> Vec<Bookmark> {
    favourites_files(home)
        .iter()
        .find_map(|file| read_small(file).map(|bytes| parse_favourites(&bytes)))
        .unwrap_or_default()
}

/// Finder's recent folders on this Mac.
pub fn recent_folders(home: &Path) -> Vec<Bookmark> {
    read_small(&finder_preferences(home)).map(|bytes| parse_recent_folders(&bytes)).unwrap_or_default()
}

/// An archive shaped as Finder writes one, for tests and the fuzz seeds.
#[cfg(any(test, fuzzing))]
pub fn write_favourites(items: &[(&[&str], u64)]) -> Vec<u8> {
    use super::bplist::write::{bplist, Obj};
    // 0 top, 1 "$objects" key, 2 the objects array, 3 "$top", 4 {root}, 5 "root",
    // then the archive's own objects from 6: 6 "$null", 7 root dict, 8 "items", 9 items array,
    // 10 "Bookmark", 11 "visibility", then per item: dict, data, int.
    let mut objs: Vec<Obj> = vec![
        Obj::Dict(vec![(1, 2), (3, 4)]),
        Obj::Ascii("$objects".into()),
        Obj::Array(vec![]),
        Obj::Ascii("$top".into()),
        Obj::Dict(vec![(5, 0)]),
        Obj::Ascii("root".into()),
        Obj::Ascii("$null".into()),
        Obj::Dict(vec![]),
        Obj::Ascii("items".into()),
        Obj::Dict(vec![]),
        Obj::Ascii("Bookmark".into()),
        Obj::Ascii("visibility".into()),
        Obj::Ascii("NS.keys".into()),
        Obj::Ascii("NS.objects".into()),
    ];
    // Archive indices (positions in `$objects`) are object numbers minus 6.
    let uid = |object: usize| (object - 6) as u64;
    let mut item_uids = Vec::new();
    for (components, visibility) in items {
        let dict_at = objs.len();
        let data_at = dict_at + 1;
        let vis_at = dict_at + 2;
        let keys_at = dict_at + 3;
        let vals_at = dict_at + 4;
        let k_book = dict_at + 5;
        let k_vis = dict_at + 6;
        let v_book = dict_at + 7;
        let v_vis = dict_at + 8;
        objs.push(Obj::Dict(vec![(12, keys_at as u16), (13, vals_at as u16)]));
        objs.push(Obj::Data(bookmark::write(components, None, "/")));
        objs.push(Obj::Int(*visibility));
        objs.push(Obj::Array(vec![k_book as u16, k_vis as u16]));
        objs.push(Obj::Array(vec![v_book as u16, v_vis as u16]));
        objs.push(Obj::Uid(uid(10)));
        objs.push(Obj::Uid(uid(11)));
        objs.push(Obj::Uid(uid(data_at)));
        objs.push(Obj::Uid(uid(vis_at)));
        item_uids.push(objs.len());
        objs.push(Obj::Uid(uid(dict_at)));
    }
    // The items array: {NS.objects: [uids]}.
    let list_at = objs.len();
    objs.push(Obj::Array(item_uids.iter().map(|i| *i as u16).collect()));
    objs[9] = Obj::Dict(vec![(13, list_at as u16)]);
    // The root dict: {NS.keys: [uid "items"], NS.objects: [uid items]}.
    let rk = objs.len();
    objs.push(Obj::Uid(uid(8)));
    let rv = objs.len();
    objs.push(Obj::Uid(uid(9)));
    let rkeys = objs.len();
    objs.push(Obj::Array(vec![rk as u16]));
    let rvals = objs.len();
    objs.push(Obj::Array(vec![rv as u16]));
    objs[7] = Obj::Dict(vec![(12, rkeys as u16), (13, rvals as u16)]);
    // `$top.root` is a UID to the root dict; `$objects` lists every archive object from 6 on.
    let root_uid = objs.len();
    objs.push(Obj::Uid(uid(7)));
    objs[4] = Obj::Dict(vec![(5, root_uid as u16)]);
    objs[2] = Obj::Array((6..objs.len()).map(|i| i as u16).collect());
    bplist(&objs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sidebars_favourites_are_read_in_order_and_a_hidden_one_is_left_out() {
        let bytes = write_favourites(&[
            (&["Applications"], 0),
            (&["Users", "me", "Library", "CloudStorage", "OneDrive-contoso.com", "Customers"], 0),
            (&["Users", "me", "Secret"], 1),
            (&["Users", "me", "src"], 0),
        ]);
        let got: Vec<PathBuf> = parse_favourites(&bytes).into_iter().map(|b| b.path).collect();
        assert_eq!(
            got,
            [
                PathBuf::from("/Applications"),
                PathBuf::from("/Users/me/Library/CloudStorage/OneDrive-contoso.com/Customers"),
                PathBuf::from("/Users/me/src"),
            ]
        );
    }

    #[test]
    fn anything_else_is_no_favourites_and_never_an_error() {
        assert!(parse_favourites(b"").is_empty());
        assert!(parse_favourites(b"bplist00 not really").is_empty());
        let good = write_favourites(&[(&["Users", "me"], 0)]);
        for cut in [good.len() / 2, good.len() - 1, 9] {
            let _ = parse_favourites(&good[..cut]);
        }
        let mut flipped = good.clone();
        for i in (8..flipped.len()).step_by(7) {
            flipped[i] ^= 0xA5;
            let _ = parse_favourites(&flipped);
        }
    }

    #[test]
    fn recent_folders_come_with_finders_names() {
        use crate::files::bplist::write::{bplist, Obj};
        let bytes = bplist(&[
            Obj::Dict(vec![(1, 2)]),
            Obj::Ascii("FXRecentFolders".into()),
            Obj::Array(vec![3]),
            Obj::Dict(vec![(4, 5), (6, 7)]),
            Obj::Ascii("name".into()),
            Obj::Ascii("Dibs".into()),
            Obj::Ascii("file-bookmark".into()),
            Obj::Data(bookmark::write(&["Users", "me", "src", "dibs"], None, "/")),
        ]);
        let got = parse_recent_folders(&bytes);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path, PathBuf::from("/Users/me/src/dibs"));
        assert_eq!(got[0].name.as_deref(), Some("Dibs"));
    }
}
