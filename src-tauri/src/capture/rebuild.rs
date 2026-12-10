//! A TIFF that the PNG beside it rebuilds exactly is not stored; paste rebuilds it.
//!
//! macOS puts an uncompressed TIFF beside the PNG of a screenshot, and the app kept both — on
//! purpose: macOS often declares the TIFF first, and an app that reads only TIFF must still get
//! one. Measured on a backup of the user's history (the orchestrator, 2026-10-15): 95 TIFFs held
//! 1,636 MiB, about 17 MiB each, beside 84 PNGs holding 76 MiB. The second encoding of the same
//! picture was 95% of what the images cost, and with unlimited history and a 2 GiB budget about a
//! hundred more screenshots fill it. The user's decision that day: **store only the PNG and
//! rebuild the TIFF when pasting — only where the rebuild is provably identical; otherwise keep
//! both, exactly as before.**
//!
//! ## What "identical" is checked against
//!
//! Not the bytes. A TIFF of a picture can be laid out a hundred ways — strips of any height, any
//! lossless compression — and two TIFFs that differ only in that paste the same picture. Not the
//! samples alone either: a TIFF that drops the profile pastes in other colours, and one that drops
//! the resolution pastes at another size, with every sample identical. Raycast ships exactly that
//! (`20-competition/complaints.md` PF-37: its rebuilt TIFF loses the dpi).
//!
//! So the rebuild is made the way paste will make it — [`Clipboard::tiff_from_png`], AppKit's
//! `NSBitmapImageRep` → `TIFFRepresentation`, tagged with the PNG's own `iCCP` profile
//! ([`png_profile`]; `platform/macos/image.rs` says why the tag is needed) — and **what it decodes
//! to** is compared with what the copy's own TIFF decodes to ([`meaning`]). Both are read by the
//! `tiff` crate (0.11.3), the same decoder for both sides:
//!
//! | Read | From | Must |
//! |---|---|---|
//! | width, height | tags 256, 257 | be equal |
//! | colour model | 262, 277, 258, 339 | be 8-bit RGB or RGBA, unsigned — else kept (CMYK, 16-bit, grey, palette, float) |
//! | the profile | 34675, `ICCProfile`, its bytes | be equal, both present or both absent |
//! | the size it pastes at | 282, 283, 296 (`XResolution`, `YResolution`, `ResolutionUnit`, as reduced fractions) | be equal |
//! | alpha | 338, `ExtraSamples` | be equal — or differ only where no pixel's colour depends on it (below) |
//! | every other tag — orientation, descriptions, anything private | its value, by number | be equal |
//! | the Exif directory | 34665, followed | hold nothing but macOS's screenshot comment and the pixel size (below) |
//! | the pixels | the decoded samples, interleaved, by sha256 | be equal |
//! | pages | the IFD chain | be one — a multi-page TIFF, or one with a thumbnail, is kept |
//!
//! Only how the samples are laid out is ignored: strip and tile offsets, counts and sizes
//! (273, 278, 279, 322–325), the compression (259) where it is lossless (none, LZW, Deflate,
//! PackBits) and the predictor (317). A lossy compression, planar samples and bit-reversed bytes
//! are not read here, and nor are GPS, interoperability or sub-image directories (34853, 40965,
//! 330), so a TIFF with any of them is kept. Tags absent from one side are given their TIFF 6.0
//! defaults first (orientation 1, inches, unsigned samples …), because one encoder writing a
//! default out and another leaving it implied is a difference in the bytes and not in the
//! picture. **Anything that does not decode is kept.**
//!
//! **Alpha.** A PNG's alpha is straight and a screenshot's TIFF may be premultiplied, so a rebuilt
//! RGBA TIFF can be tagged unassociated (2) where the copy's was associated (1). A pixel means the
//! same colour under both readings exactly when it is opaque, or black: (r, g, b, a) premultiplied
//! is the colour (r/a, g/a, b/a), straight it is (r, g, b), and those agree only if a is 255 or
//! r = g = b = 0. So the two tags may differ only when the samples are equal and every pixel is one
//! of those; otherwise the TIFF is kept.
//!
//! **Exif.** `screencapture` writes its TIFF with `kCGImagePropertyExifDictionary` holding
//! `ExifUserComment` "Screenshot" and `ExifPixelX/YDimension`, so ImageIO gives it an Exif
//! directory of exactly three entries: 37510 (`ASCII\0\0\0Screenshot`), 40962 and 40963. AppKit's
//! `TIFFRepresentation` writes no Exif directory at all (`platform/macos/image.rs`). The pixel size
//! repeats tags 256 and 257, so it is accepted when it equals them; the comment is a word of text
//! no reader draws, so it is accepted when it is that word, and the clip says its rebuilt TIFF
//! pastes without it ([`RebuiltFlavor::drops_comment`]). Any other Exif entry — a colour space, a
//! gamma, a comment that says anything else — keeps the TIFF.
//!
//! Measured, AppKit on macOS 26.7.1, 2026-10-15: an opaque Display P3 144 dpi image's own TIFF and
//! the TIFF rebuilt from its PNG were byte-identical, 1440×900 and 2940×1912; with the profile tag,
//! so were a screenshot-shaped pair tagged with this display's 4,064-byte profile (the verifier).
//! The tests in `tests::appkit` hold AppKit to the claim this check needs — that its rebuild
//! decodes to the screenshot's own TIFF — on every macOS run of the suite, against pairs written
//! the way `screencapture` writes them.
//!
//! **Every reason is recorded**, not only the first: a TIFF refused for its Exif directory is still
//! compared, picture against picture, so a refusal says whether the colours would have matched too.
//!
//! ## The paste is checked too
//!
//! [`RebuiltFlavor::digest`] is the sha256 of every tag and sample the check compared in the
//! accepted rebuild, and [`RebuiltFlavor::rendering`] of the same less the tags that only describe
//! the file (its name, description, software, date, artist, host, copyright — an explicit list,
//! so a tag nobody considered, an XMP packet carrying an orientation say, still counts). Paste
//! rebuilds and asks both, and first that the rebuild carries no directory or Exif entry the check
//! would refuse — neither digest holds the Exif directory. A match of the first is the TIFF the
//! check accepted. A match of the second alone is a macOS update that changed only a description,
//! and the TIFF is pasted. Anything else is a TIFF nobody checked: the paste goes out without it —
//! every reader of the PNG still gets the exact picture — the user is told so on screen, and the
//! clip keeps saying it.
//!
//! ## What is recorded on the clip
//!
//! `meta.rebuiltFlavors`, a [`RebuiltFlavor`] list: the TIFF's type, the PNG it comes from, its slot
//! among the flavours the copy kept (paste writes the copy's order, the rebuilt TIFF in its own
//! slot), the length of the TIFF it stands for, the two digests, whether the comment is dropped and
//! whether the rebuild has stopped matching. The preview pane lists it among the clip's types, so
//! the list stays true. A copy whose TIFF was *not* rebuilt carries `meta.rebuildRefused` instead,
//! with every reason and [`CHECK_VERSION`], so Settings' reclaim does not check it again until the
//! check changes. An ordinary copy carries neither.

use crate::capture::limits::{self, CopyLimits, CopyPlan};
use crate::platform::Clipboard;
use crate::store::{clips, Store};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::io::Cursor;
use tiff::decoder::ifd::Value as TiffValue;
use tiff::decoder::{Decoder, DecodingResult};
use tiff::tags::IfdPointer;
use ts_rs::TS;

pub const UTI_PNG: &str = "public.png";
pub const UTI_TIFF: &str = "public.tiff";

/// `meta.rebuiltFlavors` — a [`RebuiltFlavor`] list.
pub const KEY_REBUILT: &str = "rebuiltFlavors";
/// `meta.rebuildRefused` — a [`RebuildRefused`].
pub const KEY_REFUSED: &str = "rebuildRefused";

/// Which check refused a clip. Raised whenever the check starts accepting something it refused
/// before, so the clips it refused become candidates for Settings' reclaim again.
///
/// 2: the rebuild carries the PNG's own profile, and macOS's Exif screenshot comment no longer
/// refuses — which together were most screenshots, refused under 1.
pub const CHECK_VERSION: u32 = 2;

/// A flavour a clip pastes and does not store, because it is rebuilt from another at paste time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct RebuiltFlavor {
    /// What is rebuilt: `public.tiff`.
    pub uti: String,
    /// What it is rebuilt from: `public.png`, which the clip stores.
    pub from: String,
    /// Its place among the flavours the copy kept, so paste puts it back where the copy had it.
    pub at: u32,
    /// The length of the TIFF the copy carried, which the clip no longer stores.
    #[ts(type = "number")]
    pub bytes: u64,
    /// sha256 of every tag and sample the check compared in the accepted rebuild
    /// (`capture::rebuild::meaning`). Not of an Exif directory, which the comparison reads apart:
    /// paste refuses a rebuild carrying any directory or Exif entry the check would not accept,
    /// whatever its digests say.
    pub digest: String,
    /// The same, less the tags that only describe the file — its name, description, software,
    /// date, artist, host and copyright — so a macOS update that changes one of those does not
    /// cost the paste its TIFF, while any tag nobody considered still counts as a change.
    #[serde(default)]
    pub rendering: String,
    /// The copy's TIFF carried macOS's Exif comment "Screenshot", which AppKit's rebuild does not.
    #[serde(default)]
    pub drops_comment: bool,
    /// A paste found today's rebuild matching neither digest, so the clip pastes its PNG alone.
    #[serde(default)]
    pub stale: bool,
}

/// Why a copy's TIFF was kept rather than rebuilt — on the clip as `meta.rebuildRefused`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RebuildRefused {
    pub uti: String,
    /// Every reason found, deciding one first.
    pub reasons: Vec<Mismatch>,
    /// [`CHECK_VERSION`] when it was refused.
    pub check: u32,
}

/// Why a TIFF is not the PNG's rebuild. Every one of them keeps both, exactly as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mismatch {
    /// AppKit would not make a TIFF of the PNG.
    Rebuild,
    /// One of the two would not decode, or is larger than the decoder will hold.
    Undecodable,
    /// More than one image: a multi-page TIFF, or one carrying a thumbnail.
    Pages,
    /// Not 8-bit unsigned RGB or RGBA — CMYK, 16-bit, grey, a palette, floating point.
    Colour,
    /// Laid out in a way this check does not read: planar samples, bit-reversed bytes or a lossy
    /// compression.
    Layout,
    /// A GPS, interoperability or sub-image directory, which this check does not compare.
    Directories,
    /// An Exif directory holding more than macOS's screenshot comment and the pixel size.
    Exif,
    Dimensions,
    /// Another colour profile, or one where the other has none: other colours.
    Profile,
    /// Another resolution: another size on paste.
    Resolution,
    /// Alpha premultiplied in one and straight in the other, over a pixel whose colour that changes.
    Alpha,
    /// Another tag differs — the orientation, a description, a private tag.
    Metadata,
    Pixels,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Mismatch::Rebuild => "AppKit would not make a TIFF of the PNG",
            Mismatch::Undecodable => "one of the two would not decode",
            Mismatch::Pages => "the TIFF holds more than one image",
            Mismatch::Colour => "the TIFF is not 8-bit RGB",
            Mismatch::Layout => "the TIFF is stored in a way this check does not read",
            Mismatch::Directories => "the TIFF carries a GPS, interoperability or sub-image directory",
            Mismatch::Exif => "the TIFF's Exif holds more than the screenshot comment and its size",
            Mismatch::Dimensions => "the rebuild is another size in pixels",
            Mismatch::Profile => "the rebuild carries another colour profile",
            Mismatch::Resolution => "the rebuild has another resolution",
            Mismatch::Alpha => "the rebuild's alpha changes a translucent pixel's colour",
            Mismatch::Metadata => "a tag of the TIFF differs in the rebuild",
            Mismatch::Pixels => "the rebuild's pixels differ",
        })
    }
}

/// Every reason, as one line for the log.
pub struct Reasons<'a>(pub &'a [Mismatch]);

impl fmt::Display for Reasons<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, reason) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{reason}")?;
        }
        Ok(())
    }
}

// ── What a TIFF means ────────────────────────────────────────────────────────

/// Tags that say how the samples are laid out in the file, and nothing about the picture.
const LAYOUT: &[u16] = &[
    259, // Compression — checked lossless before it is set aside
    273, // StripOffsets
    278, // RowsPerStrip
    279, // StripByteCounts
    317, // Predictor
    322, // TileWidth
    323, // TileLength
    324, // TileOffsets
    325, // TileByteCounts
];
/// None, LZW, Deflate (both numbers), PackBits.
const LOSSLESS: &[i128] = &[1, 5, 8, 32946, 32773];
/// SubIFDs, GPS, Interoperability: directories of their own, not compared here.
const DIRECTORIES: &[u16] = &[330, 34853, 40965];
const EXIF_DIRECTORY: u16 = 34665;
const EXIF_USER_COMMENT: u16 = 37510;
const EXIF_PIXEL_X: u16 = 40962;
const EXIF_PIXEL_Y: u16 = 40963;
/// `ExifUserComment` "Screenshot" as ImageIO writes it: the eight-byte character code, then the text.
const SCREENSHOT_COMMENT: &[u8] = b"ASCII\0\0\0Screenshot";
const EXTRA_SAMPLES: u16 = 338;
const ICC_PROFILE: u16 = 34675;
const ORIENTATION: u16 = 274;
const RESOLUTION: &[u16] = &[282, 283, 296];
/// Tags `same` compares by name, so the catch-all "another tag differs" is not raised for them too.
const COMPARED_BY_NAME: &[u16] = &[256, 257, 258, 277, 339, 282, 283, 296, ICC_PROFILE];
/// Tags that describe the file and are drawn by no reader: DocumentName, ImageDescription,
/// PageName, Software, DateTime, Artist, HostComputer, Copyright. The rendering digest leaves
/// these out and nothing else — an XMP packet (700) can carry `tiff:Orientation`, which ImageIO
/// draws, so a list of what *is* drawn would have missed it (the verifier, 2026-10-15).
const DESCRIPTIVE: &[u16] = &[269, 270, 285, 305, 306, 315, 316, 33432];

/// One value of a tag, in a form two encoders' spellings of it compare equal in: integers of any
/// width as integers, fractions reduced, so 144/1 and 1440/10 are one resolution.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Canon {
    Int(i128),
    Ratio(i128, i128),
    /// A float's bits: equal only when identical.
    Float(u64),
    Text(String),
}

/// What a TIFF means to the app that pastes it: everything but how its bytes are laid out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Meaning {
    width: u32,
    height: u32,
    samples_per_pixel: u16,
    /// `ExtraSamples` of an RGBA TIFF: 1 premultiplied, 2 straight. `None` for RGB.
    alpha: Option<i128>,
    /// Every tag that is not layout, `ExtraSamples` or the Exif pointer, by number, defaults filled in.
    tags: BTreeMap<u16, Vec<Canon>>,
    /// sha256 of the decoded samples.
    samples: [u8; 32],
    /// Whether every pixel is opaque or black, so its alpha means the same either way.
    alpha_neutral: bool,
    /// Whether its Exif directory held macOS's comment "Screenshot".
    comment: bool,
    /// What keeps it however the comparison goes — a directory this check does not read — found
    /// with the picture still decoded, so a refusal can say whether the picture matched too.
    problems: Vec<Mismatch>,
}

/// The domain [`Meaning::digest`] starts with, frozen as the bytes 0.5.0 hashed. Every rebuilt
/// clip stores that digest in `meta.rebuiltFlavors[].digest` and paste checks today's rebuild
/// against it, so a renamed domain would match no stored digest: every rebuilt TIFF would paste as
/// its PNG alone, and that TIFF was never stored, so it could not come back. It was written under
/// the app's earlier name, which 0.5.1 removed from the source; the bytes stay, spelled only as
/// bytes, and the name check of a built bundle has to allow exactly these, read from this constant.
const MEANING_DOMAIN: [u8; 22] = [
    0x6d, 0x61, 0x67, 0x70, 0x69, 0x65, 0x20, 0x74, 0x69, 0x66, 0x66, 0x20, 0x6d, 0x65,
    0x61, 0x6e, 0x69, 0x6e, 0x67, 0x20, 0x31, 0x00,
];

/// The domain [`Meaning::rendering`] starts with, frozen for the same reason as
/// [`MEANING_DOMAIN`]: it is stored as `meta.rebuiltFlavors[].rendering`, the digest paste falls
/// back to when only a descriptive tag changed, and a renamed one would lose that for every clip.
const RENDERING_DOMAIN: [u8; 24] = [
    0x6d, 0x61, 0x67, 0x70, 0x69, 0x65, 0x20, 0x74, 0x69, 0x66, 0x66, 0x20, 0x72, 0x65,
    0x6e, 0x64, 0x65, 0x72, 0x69, 0x6e, 0x67, 0x20, 0x32, 0x00,
];

impl Meaning {
    /// sha256 of everything compared: two TIFFs with one digest are one TIFF to this check.
    fn digest(&self) -> String {
        self.hash(&MEANING_DOMAIN, |_| true)
    }

    /// sha256 of everything but the tags that only describe the file ([`DESCRIPTIVE`]).
    fn rendering(&self) -> String {
        self.hash(&RENDERING_DOMAIN, |tag| !DESCRIPTIVE.contains(&tag))
    }

    fn hash(&self, domain: &[u8], include: impl Fn(u16) -> bool) -> String {
        let mut h = Sha256::new();
        h.update(domain);
        h.update(self.width.to_be_bytes());
        h.update(self.height.to_be_bytes());
        h.update(self.samples_per_pixel.to_be_bytes());
        h.update(self.alpha.unwrap_or(0).to_be_bytes());
        for (tag, values) in self.tags.iter().filter(|(tag, _)| include(**tag)) {
            h.update(tag.to_be_bytes());
            h.update((values.len() as u64).to_be_bytes());
            for value in values {
                match value {
                    Canon::Int(n) => {
                        h.update([0]);
                        h.update(n.to_be_bytes());
                    }
                    Canon::Ratio(n, d) => {
                        h.update([1]);
                        h.update(n.to_be_bytes());
                        h.update(d.to_be_bytes());
                    }
                    Canon::Float(bits) => {
                        h.update([2]);
                        h.update(bits.to_be_bytes());
                    }
                    Canon::Text(s) => {
                        h.update([3]);
                        h.update((s.len() as u64).to_be_bytes());
                        h.update(s.as_bytes());
                    }
                }
            }
        }
        h.update(self.samples);
        hex::encode(h.finalize())
    }
}

fn gcd(a: i128, b: i128) -> i128 {
    let (mut a, mut b) = (a.abs(), b.abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn ratio(n: i128, d: i128) -> Canon {
    match gcd(n, d) {
        0 => Canon::Ratio(n, d),
        g => Canon::Ratio(n / g, d / g),
    }
}

fn canon(value: TiffValue, out: &mut Vec<Canon>) -> Result<(), Mismatch> {
    match value {
        TiffValue::Byte(n) => out.push(Canon::Int(n.into())),
        TiffValue::Short(n) => out.push(Canon::Int(n.into())),
        TiffValue::SignedByte(n) => out.push(Canon::Int(n.into())),
        TiffValue::SignedShort(n) => out.push(Canon::Int(n.into())),
        TiffValue::Signed(n) => out.push(Canon::Int(n.into())),
        TiffValue::SignedBig(n) => out.push(Canon::Int(n.into())),
        TiffValue::Unsigned(n) => out.push(Canon::Int(n.into())),
        TiffValue::UnsignedBig(n) => out.push(Canon::Int(n.into())),
        TiffValue::Float(x) => out.push(Canon::Float(f64::from(x).to_bits())),
        TiffValue::Double(x) => out.push(Canon::Float(x.to_bits())),
        TiffValue::Rational(n, d) => out.push(ratio(n.into(), d.into())),
        TiffValue::SRational(n, d) => out.push(ratio(n.into(), d.into())),
        TiffValue::Ascii(s) => out.push(Canon::Text(s)),
        TiffValue::List(values) => {
            for value in values {
                canon(value, out)?;
            }
        }
        // A pointer typed as one, which this check does not follow, and BigTIFF's 64-bit
        // fractions, which no screenshot writes.
        _ => return Err(Mismatch::Directories),
    }
    Ok(())
}

fn single(tags: &BTreeMap<u16, Vec<Canon>>, tag: u16) -> Option<i128> {
    match tags.get(&tag).map(Vec::as_slice) {
        Some([Canon::Int(n)]) => Some(*n),
        _ => None,
    }
}

/// A per-sample tag as one value per sample: TIFF lets a writer give one value for all of them,
/// and two spellings of "8, 8, 8" must compare equal.
fn per_sample(tags: &mut BTreeMap<u16, Vec<Canon>>, tag: u16, spp: usize, default: i128) {
    let values = tags.entry(tag).or_insert_with(|| vec![Canon::Int(default)]);
    if values.len() == 1 && spp > 1 {
        let one = values[0].clone();
        *values = vec![one; spp];
    }
}

/// The Exif directory `pointer` names, accepted only when it is what `screencapture` writes: the
/// comment "Screenshot" and the pixel size, which must equal tags 256 and 257. `Ok(true)` when the
/// comment is there.
fn screenshot_exif<R: std::io::Read + std::io::Seek>(
    decoder: &mut Decoder<R>,
    pointer: &[Canon],
    width: u32,
    height: u32,
) -> Result<bool, Mismatch> {
    let [Canon::Int(offset)] = pointer else {
        return Err(Mismatch::Exif);
    };
    let offset = u64::try_from(*offset).map_err(|_| Mismatch::Exif)?;
    let directory = decoder.read_directory(IfdPointer(offset)).map_err(|_| Mismatch::Undecodable)?;
    let comment: Vec<Canon> = SCREENSHOT_COMMENT.iter().map(|b| Canon::Int((*b).into())).collect();
    let mut found = false;
    for entry in decoder.read_directory_tags(&directory).tag_iter() {
        let (tag, value) = entry.map_err(|_| Mismatch::Undecodable)?;
        let mut values = Vec::new();
        canon(value, &mut values).map_err(|_| Mismatch::Exif)?;
        match tag.to_u16() {
            EXIF_USER_COMMENT if values == comment => found = true,
            EXIF_PIXEL_X if values == [Canon::Int(width.into())] => {}
            EXIF_PIXEL_Y if values == [Canon::Int(height.into())] => {}
            _ => return Err(Mismatch::Exif),
        }
    }
    Ok(found)
}

/// What this TIFF decodes to, or every reason this check cannot say.
pub(crate) fn meaning(tiff: &[u8]) -> Result<Meaning, Vec<Mismatch>> {
    let undecodable = |_| vec![Mismatch::Undecodable];
    let mut decoder = Decoder::new(Cursor::new(tiff)).map_err(undecodable)?;
    let (width, height) = decoder.dimensions().map_err(undecodable)?;

    let mut tags: BTreeMap<u16, Vec<Canon>> = BTreeMap::new();
    for entry in decoder.tag_iter() {
        let (tag, value) = entry.map_err(undecodable)?;
        let mut values = Vec::new();
        canon(value, &mut values).map_err(|reason| vec![reason])?;
        tags.insert(tag.to_u16(), values);
    }

    // What this check will not accept but can still look past, to say whether the picture matched.
    let mut problems = Vec::new();
    if DIRECTORIES.iter().any(|tag| tags.contains_key(tag)) {
        problems.push(Mismatch::Directories);
    }
    let comment = match tags.remove(&EXIF_DIRECTORY) {
        None => false,
        Some(pointer) => screenshot_exif(&mut decoder, &pointer, width, height).unwrap_or_else(|reason| {
            problems.push(reason);
            false
        }),
    };

    // What it cannot look past: more pages than one, a layout it does not read, a colour model
    // that is not 8-bit RGB. Every one of these is collected before any is returned.
    let mut fatal = Vec::new();
    if decoder.more_images() {
        fatal.push(Mismatch::Pages);
    }
    if !LOSSLESS.contains(&single(&tags, 259).unwrap_or(1))
        || single(&tags, 284).unwrap_or(1) != 1
        || single(&tags, 266).unwrap_or(1) != 1
    {
        fatal.push(Mismatch::Layout);
    }
    let spp = single(&tags, 277).unwrap_or(1);
    let colour_ok = single(&tags, 262) == Some(2) && (spp == 3 || spp == 4);
    let spp = spp.clamp(1, 4) as usize;
    per_sample(&mut tags, 258, spp, 1);
    per_sample(&mut tags, 339, spp, 1);
    let eight_bit = tags[&258].iter().all(|bits| *bits == Canon::Int(8))
        && tags[&339].iter().all(|format| *format == Canon::Int(1));
    let alpha = match (spp, tags.remove(&EXTRA_SAMPLES).as_deref()) {
        (3, None) => Ok(None),
        (4, Some([Canon::Int(n @ (1 | 2))])) => Ok(Some(*n)),
        // An extra sample that is not alpha, or an RGB TIFF claiming one.
        _ => Err(Mismatch::Colour),
    };
    if !colour_ok || !eight_bit || alpha.is_err() {
        fatal.push(Mismatch::Colour);
    }
    if !fatal.is_empty() {
        fatal.extend(problems);
        return Err(fatal);
    }
    let alpha = alpha.unwrap_or(None);

    // The defaults TIFF 6.0 implies, so a writer that spells one out matches one that does not.
    for (tag, default) in [(254u16, 0i128), (266, 1), (ORIENTATION, 1), (284, 1), (296, 2)] {
        tags.entry(tag).or_insert_with(|| vec![Canon::Int(default)]);
    }
    for tag in [280u16, 281] {
        if tags.contains_key(&tag) {
            per_sample(&mut tags, tag, spp, 0);
        }
    }
    for tag in LAYOUT {
        tags.remove(tag);
    }

    let fail = |reason: Mismatch| {
        let mut all = vec![reason];
        all.extend(problems.iter().copied());
        all
    };
    let samples = match decoder.read_image() {
        Ok(DecodingResult::U8(samples)) => samples,
        Ok(_) => return Err(fail(Mismatch::Colour)),
        Err(_) => return Err(fail(Mismatch::Undecodable)),
    };
    if samples.len() as u64 != u64::from(width) * u64::from(height) * spp as u64 {
        return Err(fail(Mismatch::Undecodable));
    }
    let alpha_neutral = spp == 3
        || samples
            .chunks_exact(4)
            .all(|px| px[3] == 255 || (px[0] | px[1] | px[2]) == 0);

    Ok(Meaning {
        width,
        height,
        samples_per_pixel: spp as u16,
        alpha,
        tags,
        samples: sample_digest(&samples),
        alpha_neutral,
        comment,
        problems,
    })
}

/// sha256 of a picture's samples — 17 MB for a Retina screenshot, hashed twice per capture and once
/// per paste, so through `aws-lc-rs` and the CPU's SHA instructions (`Cargo.toml` says why not
/// `sha2`): 51 ms through `sha2` in a debug build, which was most of the paste's cost.
fn sample_digest(samples: &[u8]) -> [u8; 32] {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, samples);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

/// Every way the rebuild does not paste as the copy's own TIFF does — the table in the module docs,
/// in the order that names the most useful reason first.
fn same(original: &Meaning, rebuilt: &Meaning) -> Vec<Mismatch> {
    let mut found = Vec::new();
    if (original.width, original.height) != (rebuilt.width, rebuilt.height) {
        found.push(Mismatch::Dimensions);
    }
    if original.samples_per_pixel != rebuilt.samples_per_pixel {
        found.push(Mismatch::Colour);
    }
    if original.tags.get(&ICC_PROFILE) != rebuilt.tags.get(&ICC_PROFILE) {
        found.push(Mismatch::Profile);
    }
    if RESOLUTION.iter().any(|tag| original.tags.get(tag) != rebuilt.tags.get(tag)) {
        found.push(Mismatch::Resolution);
    }
    if original.alpha != rebuilt.alpha
        && !(original.samples == rebuilt.samples && original.alpha_neutral)
    {
        found.push(Mismatch::Alpha);
    }
    let rest = |m: &Meaning| -> Vec<(u16, Vec<Canon>)> {
        m.tags
            .iter()
            .filter(|(tag, _)| !COMPARED_BY_NAME.contains(tag))
            .map(|(tag, values)| (*tag, values.clone()))
            .collect()
    };
    if rest(original) != rest(rebuilt) {
        found.push(Mismatch::Metadata);
    }
    if original.samples != rebuilt.samples {
        found.push(Mismatch::Pixels);
    }
    found
}

/// The profile a PNG carries in its `iCCP` chunk, decompressed, if it has one — what the rebuild
/// is tagged with ([`Clipboard::tiff_from_png`]). Read by `image`'s PNG decoder (the `png` crate),
/// which stops at the first image data, so it costs the header chunks and the profile's inflate.
pub fn png_profile(png: &[u8]) -> Option<Vec<u8>> {
    use image::ImageDecoder;
    let mut decoder = image::codecs::png::PngDecoder::new(Cursor::new(png)).ok()?;
    decoder.icc_profile().ok().flatten()
}

/// What the check accepted, for the clip to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub digest: String,
    pub rendering: String,
    /// The copy's TIFF carried macOS's Exif comment, which the rebuild does not.
    pub drops_comment: bool,
}

/// Whether `clipboard` rebuilds this TIFF from this PNG exactly; what paste checks against if it
/// does, and every reason found if it does not.
///
/// The copy's own TIFF is read first, so one this check could never accept — several pages, CMYK,
/// 16-bit — costs no rebuild. One kept only for a directory it carries is still compared.
pub fn check(png: &[u8], tiff: &[u8], clipboard: &dyn Clipboard) -> Result<Accepted, Vec<Mismatch>> {
    let original = meaning(tiff)?;
    let mut refused = original.problems.clone();
    let profile = png_profile(png);
    match clipboard.tiff_from_png(png, profile.as_deref()) {
        Err(_) => refused.push(Mismatch::Rebuild),
        Ok(rebuilt) => match meaning(&rebuilt) {
            Err(reasons) => refused.extend(reasons),
            Ok(rebuilt) => {
                refused.extend(same(&original, &rebuilt));
                refused.extend(rebuilt.problems.iter().copied());
                if refused.is_empty() {
                    return Ok(Accepted {
                        digest: rebuilt.digest(),
                        rendering: rebuilt.rendering(),
                        drops_comment: original.comment && !rebuilt.comment,
                    });
                }
            }
        },
    }
    let mut unique = Vec::new();
    for reason in refused {
        if !unique.contains(&reason) {
            unique.push(reason);
        }
    }
    Err(unique)
}

/// What paste found when it rebuilt a TIFF.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PasteTiff {
    /// The TIFF the check accepted.
    Exact(Vec<u8>),
    /// Another TIFF of the same picture: something no reader draws has changed.
    SamePicture(Vec<u8>),
    /// Neither: this TIFF was never checked, and is not pasted.
    Changed,
}

/// The TIFF to paste in a rebuilt flavour's slot: rebuilt the way the check made it, and only if it
/// still decodes to what the check accepted (module docs, "The paste is checked too").
fn rebuild_for_paste(png: &[u8], flavor: &RebuiltFlavor, clipboard: &dyn Clipboard) -> PasteTiff {
    let profile = png_profile(png);
    let Ok(tiff) = clipboard.tiff_from_png(png, profile.as_deref()) else {
        return PasteTiff::Changed;
    };
    // A directory or an Exif entry the check would have refused is a change, whatever the
    // digests say: neither digest holds the Exif directory, which the comparison reads apart.
    let Ok(now) = meaning(&tiff) else {
        return PasteTiff::Changed;
    };
    if !now.problems.is_empty() {
        return PasteTiff::Changed;
    }
    if now.digest() == flavor.digest {
        PasteTiff::Exact(tiff)
    } else if !flavor.rendering.is_empty() && now.rendering() == flavor.rendering {
        PasteTiff::SamePicture(tiff)
    } else {
        PasteTiff::Changed
    }
}

// ── Capture's half (`capture::pipeline` step 5b) ────────────────────────────

/// What step 5b decided about one copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The copy did not bring both a PNG and a TIFF, read whole: nothing to decide.
    NoPair,
    /// Its TIFF is the PNG's rebuild, so the clip stores the PNG alone.
    Rebuilt { png: usize, tiff: usize, accepted: Accepted },
    /// Its TIFF is not, so both are stored, as before, and the clip says why.
    Kept(Vec<Mismatch>),
}

/// Step 5b: is this copy's TIFF the rebuild of its PNG? `read` is step 4's: each cleared type,
/// its length, and its bytes unless it was over the per-type ceiling.
///
/// **A TIFF over the ceiling stays dropped, unread** (`NoPair`). The ceiling bounds what a copy may
/// put on Dibs's heap (`capture::limits`), and checking the TIFF would mean reading all of it —
/// so it is shed exactly as it was, and the clip pastes the PNG, as it did.
pub(crate) fn judge(read: &[(String, u64, Option<Vec<u8>>)], clipboard: &dyn Clipboard) -> Verdict {
    let whole = |uti: &str| {
        read.iter()
            .enumerate()
            .find_map(|(i, (u, _, bytes))| (u == uti).then_some(bytes.as_deref().map(|b| (i, b))))
            .flatten()
    };
    let (Some((png, png_bytes)), Some((tiff, tiff_bytes))) = (whole(UTI_PNG), whole(UTI_TIFF)) else {
        return Verdict::NoPair;
    };
    // Silent here: this copy may yet be one the user asked never to record (step 7), and that
    // must not reach the log at all. `settle` says it, for a copy that is stored.
    match check(png_bytes, tiff_bytes, clipboard) {
        Ok(accepted) => Verdict::Rebuilt { png, tiff, accepted },
        Err(reasons) => Verdict::Kept(reasons),
    }
}

/// The plan again, with the TIFF costing nothing — what a rebuilt TIFF costs the history.
///
/// So a screenshot that fits only without its TIFF is kept with it, as a rebuild, rather than
/// shedding it to the room (`limits::plan`). Unless that plan sheds the PNG the TIFF would be
/// rebuilt from: then there is nothing to rebuild from, and the copy is planned as before.
pub(crate) fn replan(
    verdict: &mut Verdict,
    read: &[(String, u64, Option<Vec<u8>>)],
    copy_limits: &CopyLimits,
    plan: CopyPlan,
) -> CopyPlan {
    let Verdict::Rebuilt { png, tiff, .. } = *verdict else {
        return plan;
    };
    // Planned without the TIFF at all, rather than as a TIFF of length 0: a flavour of no bytes
    // still costs its row (`store::cost::flavor`), and a rebuilt TIFF has none — what it costs is
    // its entry in the metadata, which the plan's overhead bounds and step 8 charges exactly.
    let measured: Vec<(&str, u64)> = read
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != tiff)
        .map(|(_, (uti, len, _))| (uti.as_str(), *len))
        .collect();
    let back = |j: usize| if j >= tiff { j + 1 } else { j };
    match limits::plan(&measured, copy_limits) {
        CopyPlan::Keep { keep, dropped } => {
            let mut keep: Vec<usize> = keep.into_iter().map(back).collect();
            if !keep.contains(&png) {
                *verdict = Verdict::NoPair;
                return plan;
            }
            keep.push(tiff);
            keep.sort_unstable();
            CopyPlan::Keep { keep, dropped }
        }
        CopyPlan::Refuse(_) => {
            *verdict = Verdict::NoPair;
            plan
        }
    }
}

/// The entry `meta.rebuiltFlavors` holds for a TIFF the check accepted at `at`.
pub(crate) fn rebuilt_entry(at: usize, bytes: u64, accepted: &Accepted) -> RebuiltFlavor {
    RebuiltFlavor {
        uti: UTI_TIFF.into(),
        from: UTI_PNG.into(),
        at: at as u32,
        bytes,
        digest: accepted.digest.clone(),
        rendering: accepted.rendering.clone(),
        drops_comment: accepted.drops_comment,
        stale: false,
    }
}

/// The entry `meta.rebuildRefused` holds for a TIFF the check kept.
pub(crate) fn refused_entry(reasons: &[Mismatch]) -> RebuildRefused {
    RebuildRefused { uti: UTI_TIFF.into(), reasons: reasons.to_vec(), check: CHECK_VERSION }
}

/// Step 8's half: say on the clip what was decided, and take a rebuilt TIFF out of what is stored.
///
/// After `extract_meta`, which has seen the TIFF: a clip's description, dimensions and thumbnail
/// are what the copy's first image says, and a screenshot whose TIFF came first is a "TIFF image"
/// still — it pastes one.
pub(crate) fn settle(
    verdict: &Verdict,
    meta: &mut Value,
    mut flavors: Vec<(String, Vec<u8>)>,
) -> Vec<(String, Vec<u8>)> {
    let tiff_at = flavors.iter().position(|(uti, _)| uti == UTI_TIFF);
    let has_png = flavors.iter().any(|(uti, _)| uti == UTI_PNG);
    let (entry, value) = match (verdict, tiff_at) {
        (Verdict::Rebuilt { accepted, .. }, Some(at)) if has_png => {
            let (_, tiff) = flavors.remove(at);
            (KEY_REBUILT, serde_json::to_value([rebuilt_entry(at, tiff.len() as u64, accepted)]))
        }
        (Verdict::Kept(reasons), Some(_)) => {
            // The reasons and nothing about the picture: the one line that says, in the user's
            // own log, why a screenshot still costs what it did.
            tracing::info!("a copy's TIFF is kept beside its PNG: {}", Reasons(reasons));
            (KEY_REFUSED, serde_json::to_value(refused_entry(reasons)))
        }
        _ => return flavors,
    };
    if let (Some(map), Ok(value)) = (meta.as_object_mut(), value) {
        map.insert(entry.into(), value);
    }
    flavors
}

// ── Paste's half ─────────────────────────────────────────────────────────────

/// The image flavour the preview pane paints: the copy's first that `is_image` accepts, except that
/// a TIFF gives way to any other image of the same copy.
///
/// macOS declares a screenshot's TIFF ahead of its PNG, and they are one picture — the TIFF
/// uncompressed, about 17 MB where the PNG is one — and the pane is sent the image as base64.
/// `extract_meta` drew the row's thumbnail from the first, so row and pane show one picture through
/// two encodings; a copy that kept both because the check refused them differs, at most, in a
/// translucent edge's rounding or in metadata no pane draws.
pub fn image_to_show(
    flavors: &[crate::contracts::ClipFlavor],
    is_image: impl Fn(&str) -> bool,
) -> Option<&crate::contracts::ClipFlavor> {
    let mut images = flavors.iter().filter(|f| is_image(&f.uti));
    let first = images.clone().next();
    images.find(|f| f.uti != UTI_TIFF).or(first)
}

/// The rebuilt flavours a clip's meta lists; empty for an ordinary clip, and for one whose entry
/// does not parse — which then pastes what it stores, rather than not at all.
pub fn rebuilt_flavors(meta: &Value) -> Vec<RebuiltFlavor> {
    meta.get(KEY_REBUILT)
        .cloned()
        .and_then(|list| serde_json::from_value(list).ok())
        .unwrap_or_default()
}

/// What `paste_clip` puts on the pasteboard, and what the user must be told about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pasted {
    pub flavors: Vec<(String, Vec<u8>)>,
    /// A rebuilt flavour that could not be pasted, in words for the screen (§1.1).
    pub warning: Option<String>,
    /// The clip's meta changed (a rebuilt flavour went stale, or stopped being stale), so a
    /// surface showing it must be sent `clip:updated` to say so.
    pub updated: bool,
}

/// What `paste_clip` puts on the pasteboard: the clip's stored flavours in the order it was copied
/// with, and each rebuilt flavour back in its own slot. `plain` asks only for the plain text, so
/// it rebuilds nothing.
///
/// A rebuild that matches neither digest is left out, and said: in [`Pasted::warning`], for the
/// toast, and on the clip (`stale`), for the preview pane — so the user who pastes into an app
/// that reads only TIFF and gets nothing has been told why, and is told again where they look.
///
/// The messages of an `Err` are the ones `paste_clip` returned before it called this.
pub fn paste_flavors(
    store: &Store,
    clipboard: &dyn Clipboard,
    id: &str,
    plain: bool,
) -> Result<Pasted, String> {
    // Live clips only (`clips::paste_sources`): an id a surface still held after the row went into
    // the delete window must not type a deleted clip into a document.
    let sources = clips::paste_sources(store, id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("clip {id} is gone"))?;

    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    for (uti, inline, path) in sources {
        let bytes = match (inline, path) {
            (Some(b), _) => b,
            (None, Some(p)) => std::fs::read(&p).map_err(|e| format!("blob {p} unreadable: {e}"))?,
            (None, None) => continue,
        };
        out.push((uti, bytes));
    }
    let mut pasted = Pasted { flavors: out, warning: None, updated: false };
    if plain {
        return Ok(pasted);
    }

    let meta = clips::get(store, id).map_err(|e| e.to_string())?.map(|clip| clip.meta);
    let mut rebuilt = meta.as_ref().map(rebuilt_flavors).unwrap_or_default();
    rebuilt.sort_by_key(|flavor| flavor.at);
    for flavor in rebuilt {
        let Some(source) = pasted.flavors.iter().find(|(uti, _)| *uti == flavor.from).map(|(_, b)| b)
        else {
            tracing::warn!("clip {id}: {} is rebuilt from {}, which it does not store", flavor.uti, flavor.from);
            continue;
        };
        let tiff = match rebuild_for_paste(source, &flavor, clipboard) {
            PasteTiff::Exact(tiff) => tiff,
            PasteTiff::SamePicture(tiff) => {
                tracing::info!(
                    "clip {id}: the {} rebuilt from its {} differs from the one checked in a tag \
                     no reader draws, and is pasted",
                    flavor.uti,
                    flavor.from
                );
                tiff
            }
            PasteTiff::Changed => {
                tracing::warn!(
                    "clip {id}: the {} rebuilt from its {} no longer decodes to the one it replaced, \
                     so the paste carries the {} without it",
                    flavor.uti,
                    flavor.from,
                    flavor.from
                );
                if !flavor.stale {
                    match crate::store::reclaim::set_stale(store, id, &flavor.uti, true) {
                        Ok(changed) => pasted.updated |= changed,
                        Err(e) => tracing::warn!("clip {id}: could not record that its TIFF went stale: {e}"),
                    }
                }
                pasted.warning = Some(STALE_WARNING.into());
                continue;
            }
        };
        if flavor.stale {
            match crate::store::reclaim::set_stale(store, id, &flavor.uti, false) {
                Ok(changed) => pasted.updated |= changed,
                Err(e) => tracing::warn!("clip {id}: could not record that its TIFF matches again: {e}"),
            }
        }
        let at = (flavor.at as usize).min(pasted.flavors.len());
        pasted.flavors.insert(at, (flavor.uti, tiff));
    }
    Ok(pasted)
}

/// What the toast says when a screenshot's TIFF could not be pasted.
pub const STALE_WARNING: &str = "Pasted the screenshot as a PNG only: macOS no longer rebuilds its \
     TIFF exactly as it was copied, so Dibs left the TIFF out rather than paste one in other \
     colours or at another size. An app that reads only TIFF gets no image from this paste.";

#[cfg(test)]
pub(crate) mod fixtures {
    //! Screenshot-shaped pairs written by the `tiff` and `image` crates, so the decision is tested
    //! on every platform. What AppKit itself writes is tested against AppKit, on macOS, in
    //! `tests::appkit`.
    use std::io::Cursor;
    use tiff::encoder::{colortype, Rational, TiffEncoder};
    use tiff::tags::{ResolutionUnit, Tag};

    /// Not real profiles: the check compares a profile's bytes and never parses them.
    pub const PROFILE_A: &[u8] = b"a colour profile standing for Display P3, 48 bytes";
    pub const PROFILE_B: &[u8] = b"a colour profile standing for sRGB, also 44 bytes";

    #[derive(Debug, Clone)]
    pub struct Spec {
        pub width: u32,
        pub height: u32,
        /// `ExtraSamples` for an RGBA TIFF — 1 premultiplied, 2 straight — or `None` for RGB.
        pub alpha: Option<u16>,
        pub profile: Option<Vec<u8>>,
        /// The resolution as the fraction written, per inch; `None` leaves the crate's default.
        pub dpi: Option<(u32, u32)>,
        pub rows_per_strip: Option<u32>,
        pub orientation: Option<u16>,
        /// An `ImageDescription`, a tag no reader draws.
        pub description: Option<&'static str>,
        /// An XMP packet (tag 700) — which ImageIO does read, for `tiff:Orientation` among others.
        pub xmp: Option<&'static [u8]>,
        /// An Exif directory of these entries, `(tag, bytes)`, written before the image.
        pub exif: Vec<(u16, ExifValue)>,
    }

    /// One Exif entry's value, as the `tiff` crate writes it.
    #[derive(Debug, Clone)]
    pub enum ExifValue {
        Bytes(Vec<u8>),
        Long(u32),
        Short(u16),
    }

    /// What `screencapture` puts in the Exif directory of a `width × height` screenshot.
    pub fn screencapture_exif(width: u32, height: u32) -> Vec<(u16, ExifValue)> {
        vec![
            (37510, ExifValue::Bytes(b"ASCII\0\0\0Screenshot".to_vec())),
            (40962, ExifValue::Long(width)),
            (40963, ExifValue::Long(height)),
        ]
    }

    impl Spec {
        /// A small screenshot of the shape macOS writes: opaque RGB, a profile, 144 dpi. Wide
        /// enough that its TIFF is a file of its own, as a real one is, rather than a row.
        pub fn screenshot() -> Self {
            Spec {
                width: 200,
                height: 120,
                alpha: None,
                profile: Some(PROFILE_A.to_vec()),
                dpi: Some((144, 1)),
                rows_per_strip: None,
                orientation: None,
                description: None,
                xmp: None,
                exif: Vec::new(),
            }
        }

        pub fn spp(&self) -> usize {
            if self.alpha.is_some() {
                4
            } else {
                3
            }
        }
    }

    /// A gradient, opaque.
    pub fn samples(spec: &Spec) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..spec.height {
            for x in 0..spec.width {
                out.extend([(x * 7 + y) as u8, (y * 11) as u8, (x ^ y) as u8, 255][..spec.spp()].iter());
            }
        }
        out
    }

    pub fn tiff(spec: &Spec) -> Vec<u8> {
        tiff_of(spec, &samples(spec))
    }

    macro_rules! describe {
        ($image:expr, $spec:expr) => {{
            if let Some((n, d)) = $spec.dpi {
                $image.resolution(ResolutionUnit::Inch, Rational { n, d });
            }
            if let Some(profile) = &$spec.profile {
                $image.encoder().write_tag(Tag::IccProfile, &profile[..]).unwrap();
            }
            if let Some(rows) = $spec.rows_per_strip {
                $image.rows_per_strip(rows).unwrap();
            }
            if let Some(orientation) = $spec.orientation {
                $image.encoder().write_tag(Tag::Orientation, orientation).unwrap();
            }
            if let Some(description) = $spec.description {
                $image.encoder().write_tag(Tag::ImageDescription, description).unwrap();
            }
            if let Some(xmp) = $spec.xmp {
                $image.encoder().write_tag(Tag::Unknown(700), xmp).unwrap();
            }
        }};
    }

    /// Write `spec`'s Exif directory, if it has one, and return where it starts.
    fn exif_directory<W: std::io::Write + std::io::Seek>(
        encoder: &mut TiffEncoder<W>,
        spec: &Spec,
    ) -> Option<u32> {
        if spec.exif.is_empty() {
            return None;
        }
        let mut directory = encoder.extra_directory().unwrap();
        for (tag, value) in &spec.exif {
            let tag = Tag::from_u16_exhaustive(*tag);
            match value {
                ExifValue::Bytes(bytes) => directory.write_tag(tag, &bytes[..]).unwrap(),
                ExifValue::Long(n) => directory.write_tag(tag, *n).unwrap(),
                ExifValue::Short(n) => directory.write_tag(tag, *n).unwrap(),
            }
        }
        Some(directory.finish_with_offsets().unwrap().offset)
    }

    pub fn tiff_of(spec: &Spec, samples: &[u8]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut encoder = TiffEncoder::new(&mut out).unwrap();
            let exif = exif_directory(&mut encoder, spec);
            match spec.alpha {
                None => {
                    let mut image =
                        encoder.new_image::<colortype::RGB8>(spec.width, spec.height).unwrap();
                    describe!(image, spec);
                    if let Some(at) = exif {
                        image.encoder().write_tag(Tag::ExifDirectory, at).unwrap();
                    }
                    image.write_data(samples).unwrap();
                }
                Some(alpha) => {
                    let mut image =
                        encoder.new_image::<colortype::RGBA8>(spec.width, spec.height).unwrap();
                    describe!(image, spec);
                    if let Some(at) = exif {
                        image.encoder().write_tag(Tag::ExifDirectory, at).unwrap();
                    }
                    image.encoder().write_tag(Tag::ExtraSamples, alpha).unwrap();
                    image.write_data(samples).unwrap();
                }
            }
        }
        out.into_inner()
    }

    /// Two pages — what a multi-page TIFF or one carrying a thumbnail looks like to a reader.
    pub fn two_pages(spec: &Spec) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut encoder = TiffEncoder::new(&mut out).unwrap();
            for _ in 0..2 {
                let mut image =
                    encoder.new_image::<colortype::RGB8>(spec.width, spec.height).unwrap();
                describe!(image, spec);
                image.write_data(&samples(spec)).unwrap();
            }
        }
        out.into_inner()
    }

    pub fn cmyk(spec: &Spec) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut encoder = TiffEncoder::new(&mut out).unwrap();
            let mut image = encoder.new_image::<colortype::CMYK8>(spec.width, spec.height).unwrap();
            describe!(image, spec);
            image.write_data(&vec![9u8; (spec.width * spec.height * 4) as usize]).unwrap();
        }
        out.into_inner()
    }

    pub fn sixteen_bit(spec: &Spec) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut encoder = TiffEncoder::new(&mut out).unwrap();
            let mut image = encoder.new_image::<colortype::RGB16>(spec.width, spec.height).unwrap();
            describe!(image, spec);
            image.write_data(&vec![900u16; (spec.width * spec.height * 3) as usize]).unwrap();
        }
        out.into_inner()
    }

    /// A real PNG of the same samples. The fake clipboard does not read it — it answers with the
    /// TIFF a test declared — but `extract_meta` does, so it is a picture.
    pub fn png(spec: &Spec) -> Vec<u8> {
        png_with(spec, None)
    }

    /// The same, carrying `profile` in an `iCCP` chunk.
    pub fn png_with(spec: &Spec, profile: Option<&[u8]>) -> Vec<u8> {
        use image::ImageEncoder;
        let mut out = Vec::new();
        let colour = if spec.alpha.is_some() {
            image::ExtendedColorType::Rgba8
        } else {
            image::ExtendedColorType::Rgb8
        };
        let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
        if let Some(profile) = profile {
            encoder.set_icc_profile(profile.to_vec()).unwrap();
        }
        encoder.write_image(&samples(spec), spec.width, spec.height, colour).unwrap();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use crate::capture::{capture_once, CaptureOutcome};
    use crate::platform::fake::{FakeClipboard, FakeFocusedApp};
    use crate::settings::Settings;
    use serde_json::json;

    fn rebuilding(png: &[u8], tiff: &[u8]) -> FakeClipboard {
        let clipboard = FakeClipboard::new();
        clipboard.rebuilds_tiff(png, tiff);
        clipboard
    }

    /// The check, on a copy whose TIFF is `original` and whose PNG AppKit rebuilds to `rebuild`.
    fn verdict(original: &[u8], rebuild: &[u8]) -> Result<Accepted, Vec<Mismatch>> {
        let png = png(&Spec::screenshot());
        check(&png, original, &rebuilding(&png, rebuild))
    }

    fn poke(spec: &Spec, at: usize) -> Vec<u8> {
        let mut samples = samples(spec);
        samples[at] = samples[at].wrapping_add(1);
        tiff_of(spec, &samples)
    }

    // ── what "identical" is ──────────────────────────────────────────────

    #[test]
    fn a_tiff_laid_out_in_other_strips_is_the_same_picture() {
        // The bytes of two TIFFs of one picture differ with their strips; what they paste does
        // not. A check on the bytes would keep every screenshot whose rebuild AppKit lays out
        // differently, and save nothing.
        let spec = Spec::screenshot();
        let original = tiff(&Spec { rows_per_strip: Some(3), ..spec.clone() });
        let rebuild = tiff(&spec);
        assert_ne!(original, rebuild, "the fixtures must differ in their bytes, or this proves nothing");

        assert!(verdict(&original, &rebuild).is_ok());
    }

    #[test]
    fn a_rebuild_one_sample_off_is_kept() {
        let spec = Spec::screenshot();
        assert_eq!(verdict(&poke(&spec, 1234), &tiff(&spec)), Err(vec![Mismatch::Pixels]));
    }

    #[test]
    fn a_rebuild_in_another_profile_or_none_is_kept() {
        // Every sample identical and the picture in other colours: the case a sample comparison
        // alone would pass.
        let spec = Spec::screenshot();
        let other = Spec { profile: Some(PROFILE_B.to_vec()), ..spec.clone() };
        let none = Spec { profile: None, ..spec.clone() };
        assert_eq!(verdict(&tiff(&spec), &tiff(&other)), Err(vec![Mismatch::Profile]));
        assert_eq!(verdict(&tiff(&spec), &tiff(&none)), Err(vec![Mismatch::Profile]));
    }

    #[test]
    fn a_rebuild_at_another_resolution_is_kept_and_the_same_resolution_spelled_otherwise_is_not() {
        // 144 dpi pastes a Retina screenshot at its size on screen; 72 pastes it twice as large —
        // what Raycast's rebuilt TIFF does (PF-37). 1440/10 is 144.
        let spec = Spec::screenshot();
        let at_72 = Spec { dpi: Some((72, 1)), ..spec.clone() };
        let unset = Spec { dpi: None, ..spec.clone() };
        let tenths = Spec { dpi: Some((1440, 10)), ..spec.clone() };
        assert_eq!(verdict(&tiff(&spec), &tiff(&at_72)), Err(vec![Mismatch::Resolution]));
        assert_eq!(verdict(&tiff(&spec), &tiff(&unset)), Err(vec![Mismatch::Resolution]));
        assert!(verdict(&tiff(&spec), &tiff(&tenths)).is_ok());
    }

    #[test]
    fn a_rebuild_with_another_orientation_is_kept_and_one_that_leaves_the_default_unwritten_is_not() {
        // Orientation 6 is a picture rotated on paste. Orientation 1 written out is the default
        // one encoder writes and another implies.
        let spec = Spec::screenshot();
        let rotated = Spec { orientation: Some(6), ..spec.clone() };
        let explicit = Spec { orientation: Some(1), ..spec.clone() };
        assert_eq!(verdict(&tiff(&spec), &tiff(&rotated)), Err(vec![Mismatch::Metadata]));
        assert!(verdict(&tiff(&explicit), &tiff(&spec)).is_ok());
    }

    #[test]
    fn a_multi_page_cmyk_or_16_bit_tiff_is_kept_without_asking_appkit() {
        let spec = Spec::screenshot();
        let png = png(&spec);
        for (tiff, why) in [
            (two_pages(&spec), Mismatch::Pages),
            (cmyk(&spec), Mismatch::Colour),
            (sixteen_bit(&spec), Mismatch::Colour),
        ] {
            let clipboard = rebuilding(&png, &tiff);
            assert_eq!(check(&png, &tiff, &clipboard), Err(vec![why]));
            assert_eq!(clipboard.rebuild_count(), 0, "{why:?}: AppKit was asked anyway");
        }
    }

    #[test]
    fn anything_that_does_not_decode_or_rebuild_is_kept() {
        let spec = Spec::screenshot();
        let png = png(&spec);
        assert_eq!(verdict(b"not a tiff", &tiff(&spec)), Err(vec![Mismatch::Undecodable]));
        assert_eq!(verdict(&tiff(&spec), b"MM\0*not a tiff either"), Err(vec![Mismatch::Undecodable]));
        // A PNG AppKit will not read: nothing declared, so the fake refuses, as AppKit would.
        assert_eq!(check(&png, &tiff(&spec), &FakeClipboard::new()), Err(vec![Mismatch::Rebuild]));
    }

    #[test]
    fn premultiplied_and_straight_alpha_are_one_picture_only_where_no_colour_depends_on_it() {
        // A PNG's alpha is straight, so AppKit's rebuild of an RGBA screenshot is tagged 2 where
        // macOS's own TIFF may be tagged 1. The same samples then mean the same picture only where
        // every pixel is opaque or black: a window's shadow is translucent black, and passes; a
        // translucent coloured pixel reads as another colour, and is kept.
        let straight = Spec { alpha: Some(2), ..Spec::screenshot() };
        let premultiplied = Spec { alpha: Some(1), ..Spec::screenshot() };
        assert!(verdict(&tiff(&premultiplied), &tiff(&straight)).is_ok(), "opaque");

        let mut shadow = samples(&straight);
        shadow[..4].copy_from_slice(&[0, 0, 0, 64]);
        assert!(
            verdict(&tiff_of(&premultiplied, &shadow), &tiff_of(&straight, &shadow)).is_ok(),
            "translucent black"
        );

        let mut tinted = samples(&straight);
        tinted[..4].copy_from_slice(&[100, 50, 25, 128]);
        assert_eq!(
            verdict(&tiff_of(&premultiplied, &tinted), &tiff_of(&straight, &tinted)),
            Err(vec![Mismatch::Alpha])
        );
        // The same tag on both sides needs no such care.
        assert!(verdict(&tiff_of(&straight, &tinted), &tiff_of(&straight, &tinted)).is_ok());
    }

    /// One fixed meaning, built field by field so the pins below hold the domains and nothing a
    /// fixture writer could change: a 4×2 RGB picture, one layout-free tag and one descriptive one.
    fn fixed_meaning() -> Meaning {
        Meaning {
            width: 4,
            height: 2,
            samples_per_pixel: 3,
            alpha: None,
            tags: BTreeMap::from([(259, vec![Canon::Int(1)]), (305, vec![Canon::Text("macOS".into())])]),
            samples: [7; 32],
            alpha_neutral: true,
            comment: false,
            problems: Vec::new(),
        }
    }

    /// Every rebuilt clip stored this digest in `meta.rebuiltFlavors[].digest`, and paste checks
    /// today's rebuild against it. A renamed domain would match no stored digest, so every rebuilt
    /// TIFF would paste as its PNG alone — and that TIFF was never stored, so it cannot come back.
    #[test]
    fn a_rebuilt_tiffs_digest_is_the_one_its_clip_stored() {
        assert_eq!(fixed_meaning().digest(), "3f46e1d6a767c43b7059bcfd52443edb7ce21c54397b287f825872057f8d4034");
    }

    /// The same for `meta.rebuiltFlavors[].rendering`, the second digest paste falls back to when
    /// only a descriptive tag changed: a renamed domain would lose that fallback for every clip.
    #[test]
    fn a_rebuilt_tiffs_rendering_is_the_one_its_clip_stored() {
        assert_eq!(fixed_meaning().rendering(), "a85df60557faa6aedb1ba68b55496a87cdf226ac2c25d4fd500b62724eed7625");
    }

    #[test]
    fn the_digest_names_the_picture_and_not_the_file() {
        // What paste re-checks a rebuild against: one digest for one picture however it is laid
        // out, and another the moment one sample moves.
        let spec = Spec::screenshot();
        let digest = |tiff: &[u8]| meaning(tiff).unwrap().digest();
        let strips = tiff(&Spec { rows_per_strip: Some(5), ..spec.clone() });
        assert_eq!(digest(&tiff(&spec)), digest(&strips));
        assert_ne!(digest(&tiff(&spec)), digest(&poke(&spec, 7)));
        assert_eq!(verdict(&strips, &tiff(&spec)).unwrap().digest, digest(&tiff(&spec)));
    }

    #[test]
    fn a_screenshots_exif_comment_and_pixel_size_do_not_keep_its_tiff() {
        // What `screencapture` writes: an Exif directory of exactly the comment "Screenshot" and
        // the size in pixels, which AppKit's rebuild leaves out. Kept for it, every screenshot was
        // kept (the verifier's finding 2). The clip says the comment does not survive.
        let spec = Spec { exif: screencapture_exif(200, 120), ..Spec::screenshot() };
        let accepted = verdict(&tiff(&spec), &tiff(&Spec::screenshot())).unwrap();
        assert!(accepted.drops_comment);
        assert!(!verdict(&tiff(&Spec::screenshot()), &tiff(&Spec::screenshot())).unwrap().drops_comment);
    }

    #[test]
    fn any_other_exif_entry_keeps_the_tiff() {
        // A colour space, a size that is not the image's, a comment that says something else:
        // Exif this check does not read is not waved through with the comment.
        let plain = tiff(&Spec::screenshot());
        let with = |extra: Vec<(u16, ExifValue)>| tiff(&Spec { exif: extra, ..Spec::screenshot() });
        let mut colour_space = screencapture_exif(200, 120);
        colour_space.push((40961, ExifValue::Short(1)));
        let mut wrong_size = screencapture_exif(200, 120);
        wrong_size[1] = (40962, ExifValue::Long(201));
        let mut other_words = screencapture_exif(200, 120);
        other_words[0] = (37510, ExifValue::Bytes(b"ASCII\0\0\0Do not paste".to_vec()));
        for exif in [colour_space, wrong_size, other_words] {
            assert_eq!(verdict(&with(exif), &plain), Err(vec![Mismatch::Exif]));
        }
    }

    #[test]
    fn a_refusal_names_every_reason_and_not_only_the_first() {
        // Kept for its Exif, the TIFF is still compared — so the record says the profile would not
        // have matched either, which an early return hid (the verifier's finding 2 masked 1).
        let mut exif = screencapture_exif(200, 120);
        exif.push((40961, ExifValue::Short(1)));
        let original = tiff(&Spec { exif, ..Spec::screenshot() });
        let rebuild = tiff(&Spec { profile: Some(PROFILE_B.to_vec()), ..Spec::screenshot() });
        assert_eq!(verdict(&original, &rebuild), Err(vec![Mismatch::Exif, Mismatch::Profile]));
    }

    #[test]
    fn the_rebuild_is_tagged_with_the_pngs_own_profile() {
        // AppKit reads a macOS 26 PNG's `cICP` before its `iCCP`, so the rebuild is handed the
        // `iCCP` bytes to tag itself with (`platform/macos/image.rs`). A PNG with none hands none.
        let spec = Spec::screenshot();
        let with_profile = png_with(&spec, Some(PROFILE_A));
        let clipboard = rebuilding(&with_profile, &tiff(&spec));
        clipboard.rebuilds_tiff(&png(&spec), &tiff(&spec));

        check(&with_profile, &tiff(&spec), &clipboard).unwrap();
        check(&png(&spec), &tiff(&spec), &clipboard).unwrap();

        assert_eq!(clipboard.rebuild_profiles(), [Some(PROFILE_A.to_vec()), None]);
    }

    // ── capture and paste ────────────────────────────────────────────────

    struct Copier {
        clipboard: FakeClipboard,
        app: FakeFocusedApp,
        store: Store,
        settings: Settings,
        dir: tempfile::TempDir,
    }

    impl Copier {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            Self {
                clipboard: FakeClipboard::new(),
                app: FakeFocusedApp::with_app("com.apple.screencaptureui", "Screenshot"),
                store: Store::open_in_memory().unwrap(),
                settings: Settings::load(dir.path()),
                dir,
            }
        }

        fn capture(&self) -> Option<CaptureOutcome> {
            capture_once(&self.clipboard, &self.app, &self.store, &self.settings, self.dir.path())
                .unwrap()
        }

        /// A screenshot on the pasteboard, TIFF declared first as macOS does, that AppKit
        /// rebuilds to `rebuild`.
        fn screenshot(&self, png: &[u8], tiff: &[u8], rebuild: &[u8]) {
            self.clipboard.rebuilds_tiff(png, rebuild);
            self.clipboard.set_contents(&[(UTI_TIFF, tiff.to_vec()), (UTI_PNG, png.to_vec())]);
        }

        fn inserted(&self) -> crate::contracts::Clip {
            match self.capture() {
                Some(CaptureOutcome::Inserted { clip, .. }) => clip,
                other => panic!("the copy was not stored: {other:?}"),
            }
        }

        fn paste(&self, id: &str) -> Vec<(String, Vec<u8>)> {
            paste_flavors(&self.store, &self.clipboard, id, false).unwrap().flavors
        }

        fn files(&self, id: &str) -> Vec<String> {
            let dir = clips::blob_dir_for(self.dir.path(), id);
            std::fs::read_dir(dir)
                .map(|entries| {
                    entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()
                })
                .unwrap_or_default()
        }
    }

    fn utis(flavors: &[(String, Vec<u8>)]) -> Vec<&str> {
        flavors.iter().map(|(uti, _)| uti.as_str()).collect()
    }

    #[test]
    fn a_screenshot_whose_png_rebuilds_its_tiff_is_stored_as_the_png_alone() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        assert!(tiff.len() as u64 >= crate::contracts::INLINE_BLOB_MAX_BYTES, "a TIFF a file, as a real one is");
        c.screenshot(&png, &tiff, &tiff);

        let clip = c.inserted();

        let stored: Vec<&str> = clip.flavors.iter().map(|f| f.uti.as_str()).collect();
        assert_eq!(stored, [UTI_PNG]);
        assert!(c.files(&clip.id).iter().all(|name| !name.contains("tiff")), "{:?}", c.files(&clip.id));
        let rebuilt = rebuilt_flavors(&clip.meta);
        assert_eq!(rebuilt.len(), 1);
        assert_eq!((rebuilt[0].uti.as_str(), rebuilt[0].from.as_str()), (UTI_TIFF, UTI_PNG));
        assert_eq!((rebuilt[0].at, rebuilt[0].bytes), (0, tiff.len() as u64));
        assert_eq!(rebuilt[0].digest, meaning(&tiff).unwrap().digest());
        // Described as the copy it was — a TIFF first — and the note survives SQLite.
        assert_eq!(clip.preview_text, "TIFF image 200×120");
        let read_back = clips::get(&c.store, &clip.id).unwrap().unwrap();
        assert_eq!(rebuilt_flavors(&read_back.meta), rebuilt);
        assert!(clip.meta.get(KEY_REFUSED).is_none());
    }

    #[test]
    fn the_byte_budget_charges_a_rebuilt_screenshot_its_png_and_never_the_tiff() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // The budget is a sum of stored costs (`store::cost`), and a rebuilt screenshot's must be
        // computed from what it stores after `settle` — its PNG, and its metadata with the entry
        // that says how to rebuild the TIFF — never from the TIFF it dropped. Stored both ways
        // from the same copy, the difference is exactly the TIFF's flavour charge, less the
        // difference in metadata, to the byte.
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        let both = Copier::new();
        both.clipboard.set_contents(&[(UTI_TIFF, tiff.clone()), (UTI_PNG, png.clone())]);
        let kept = both.inserted();
        let one = Copier::new();
        one.screenshot(&png, &tiff, &tiff);
        let rebuilt = one.inserted();

        let stored = |c: &Copier, id: &str| -> u64 {
            c.store
                .conn()
                .query_row("SELECT cost FROM clips WHERE id = ?1", [id], |r| r.get::<_, i64>(0))
                .unwrap() as u64
        };
        let meta = |clip: &crate::contracts::Clip| clip.meta.to_string().len() as u64;
        // What `insert` stored is what the pipeline predicted from the flavours it kept.
        assert_eq!(
            stored(&one, &rebuilt.id),
            clips::predicted_cost(&rebuilt.preview_text, &rebuilt.meta, &[(UTI_PNG.to_string(), png.clone())])
        );
        assert_eq!(
            stored(&both, &kept.id) + meta(&rebuilt),
            stored(&one, &rebuilt.id) + crate::store::cost::flavor(tiff.len() as u64, true) + meta(&kept),
            "the rebuilt screenshot was charged for its TIFF, or for less than its PNG"
        );
        assert_eq!(clips::total_bytes(&one.store).unwrap(), stored(&one, &rebuilt.id));
    }

    #[test]
    fn a_rebuilt_screenshot_pastes_its_tiff_in_the_slot_the_copy_had_it() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // macOS declared the TIFF first, so the paste does: an app that takes the first image
        // type it reads gets what it got from the copy.
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        let rebuild = tiff_of(&Spec { rows_per_strip: Some(4), ..spec.clone() }, &samples(&spec));
        c.screenshot(&png, &tiff, &rebuild);
        let id = c.inserted().id;

        let pasted = c.paste(&id);

        assert_eq!(utis(&pasted), [UTI_TIFF, UTI_PNG]);
        assert_eq!(pasted[0].1, rebuild, "the TIFF pasted is AppKit's rebuild");
        assert_eq!(pasted[1].1, png);

        // And copied PNG first, it pastes PNG first.
        let c = Copier::new();
        c.clipboard.rebuilds_tiff(&png, &tiff);
        c.clipboard.set_contents(&[(UTI_PNG, png.clone()), (UTI_TIFF, tiff.clone())]);
        let clip = c.inserted();
        assert_eq!(rebuilt_flavors(&clip.meta)[0].at, 1);
        assert_eq!(utis(&c.paste(&clip.id)), [UTI_PNG, UTI_TIFF]);
    }

    #[test]
    fn every_clip_pastes_its_flavours_in_the_order_it_was_copied_with() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // Not only screenshots: the paste read its rows by the primary key's index, by UTI, so a
        // styled copy pasted HTML before plain text whatever order the source app declared.
        let c = Copier::new();
        c.clipboard.set_contents(&[
            ("public.utf8-plain-text", b"styled".to_vec()),
            ("public.rtf", b"{\\rtf1 styled}".to_vec()),
            ("public.html", b"<b>styled</b>".to_vec()),
        ]);
        let id = c.inserted().id;

        assert_eq!(
            utis(&c.paste(&id)),
            ["public.utf8-plain-text", "public.rtf", "public.html"]
        );
    }

    #[test]
    fn a_recopy_of_a_rebuilt_screenshot_is_deduped_and_not_checked_again() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // The dedupe identity is the PNG's hash whether or not the TIFF is stored, and step 5b
        // runs after the dedupe — so the second copy bumps the first and costs no rebuild.
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.screenshot(&png, &tiff, &tiff);
        let id = c.inserted().id;
        assert_eq!(c.clipboard.rebuild_count(), 1);

        c.screenshot(&png, &tiff, &tiff);
        match c.capture() {
            Some(CaptureOutcome::Deduped { clip }) => assert_eq!((clip.id, clip.copy_count), (id, 2)),
            other => panic!("the same screenshot again was not deduped: {other:?}"),
        }
        assert_eq!(c.clipboard.rebuild_count(), 1, "a deduped copy was checked again");
        assert_eq!(clips::count(&c.store).unwrap(), 1);
    }

    #[test]
    fn a_screenshot_whose_tiff_differs_keeps_both_and_says_why() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.screenshot(&png, &tiff, &poke(&spec, 99));

        let (clip, log) = crate::diagnostics::test_logs::capture(tracing::Level::INFO, || c.inserted());

        assert!(log.contains("a copy's TIFF is kept beside its PNG: the rebuild's pixels differ"), "{log}");

        let mut stored: Vec<&str> = clip.flavors.iter().map(|f| f.uti.as_str()).collect();
        stored.sort_unstable();
        assert_eq!(stored, [UTI_PNG, UTI_TIFF]);
        assert_eq!(clip.meta[KEY_REFUSED], json!({ "uti": UTI_TIFF, "reasons": ["pixels"], "check": CHECK_VERSION }));
        assert!(rebuilt_flavors(&clip.meta).is_empty());
        assert_eq!(utis(&c.paste(&clip.id)), [UTI_TIFF, UTI_PNG], "and pastes the TIFF it stored");
        assert_eq!(c.paste(&clip.id)[0].1, tiff);
    }

    #[test]
    fn a_screenshot_the_user_asked_never_to_record_leaves_nothing_in_the_log() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // Step 5b runs before the ignore patterns, so what it found must not reach the log for a
        // copy step 7 then drops — the rule `pipeline`'s probes C and C2 hold for size refusals.
        // The control is the test above, where the same verdict on a stored copy is logged.
        let c = Copier::new();
        c.settings.set("clipboard.ignoredRegexps", json!(["^internal-only"])).unwrap();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.clipboard.rebuilds_tiff(&png, &poke(&spec, 5));
        c.clipboard.set_contents(&[
            ("public.utf8-plain-text", b"internal-only diagram".to_vec()),
            (UTI_TIFF, tiff),
            (UTI_PNG, png),
        ]);

        let (outcome, log) = crate::diagnostics::test_logs::capture(tracing::Level::INFO, || c.capture());

        assert!(outcome.is_none(), "an ignored copy produced {outcome:?}");
        assert_eq!(log, "", "an ignored copy reached the log at info or above");
    }

    #[test]
    fn a_copy_without_both_images_carries_neither_note() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // The ordinary case is untouched: no key in `meta`, no rebuild asked for.
        let c = Copier::new();
        c.clipboard.set_contents(&[(UTI_PNG, png(&Spec::screenshot()))]);
        let image = c.inserted();
        c.clipboard.set_text("a caption");
        let text = c.inserted();

        for clip in [image, text] {
            assert!(clip.meta.get(KEY_REBUILT).is_none() && clip.meta.get(KEY_REFUSED).is_none());
        }
        assert_eq!(c.clipboard.rebuild_count(), 0);
    }

    #[test]
    fn a_tiff_over_the_type_ceiling_beside_a_png_is_still_dropped_and_never_read() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // Decided: the ceiling bounds what a copy may put on Dibs's heap, and checking the TIFF
        // means reading all of it. So it is shed, unread, exactly as before, and the clip pastes
        // its PNG as it did — rather than read past the user's limit to be rebuilt.
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.settings.set(limits::KEY_MAX_FLAVOR_BYTES, json!(tiff.len() - 1)).unwrap();
        c.screenshot(&png, &tiff, &tiff);

        let clip = c.inserted();

        assert_eq!(clip.flavors.iter().map(|f| f.uti.as_str()).collect::<Vec<_>>(), [UTI_PNG]);
        assert_eq!(clip.meta["droppedFlavors"][0]["uti"], UTI_TIFF);
        assert!(rebuilt_flavors(&clip.meta).is_empty());
        assert_eq!(c.clipboard.bytes_handed_out(), png.len() as u64, "the TIFF was read");
        assert_eq!(c.clipboard.rebuild_count(), 0);
        assert_eq!(utis(&c.paste(&clip.id)), [UTI_PNG]);
    }

    #[test]
    fn a_screenshot_that_fits_only_without_its_tiff_keeps_it_as_a_rebuild() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // The room the budget leaves holds the PNG and not the TIFF. Before, the plan shed the
        // TIFF to fit — the control, with a TIFF AppKit does not rebuild. Now the TIFF costs
        // nothing but its entry in the metadata, so the copy keeps it, rebuilt, and pastes it.
        // The budget is the room's own arithmetic (`limits`): the pins, the copy's overhead and
        // its PNG's charge, and 10 bytes — far less than the TIFF's.
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        let budget = |c: &Copier| {
            clips::pinned_bytes(&c.store).unwrap()
                + limits::copy_overhead("", true, 0)
                + limits::flavor_charge(png.len() as u64)
                + 10
        };

        let control = Copier::new();
        control.settings.set(limits::KEY_MAX_TOTAL_BYTES, json!(budget(&control))).unwrap();
        control.clipboard.set_contents(&[(UTI_TIFF, tiff.clone()), (UTI_PNG, png.clone())]);
        let shed = control.inserted();
        assert_eq!(shed.meta["droppedFlavors"][0]["limit"], "totalBytes");

        let c = Copier::new();
        c.settings.set(limits::KEY_MAX_TOTAL_BYTES, json!(budget(&c))).unwrap();
        c.screenshot(&png, &tiff, &tiff);
        let clip = c.inserted();

        assert!(clip.meta.get("droppedFlavors").is_none(), "{}", clip.meta);
        assert_eq!(rebuilt_flavors(&clip.meta).len(), 1);
        assert_eq!(utis(&c.paste(&clip.id)), [UTI_TIFF, UTI_PNG]);
    }

    #[test]
    fn a_plain_paste_rebuilds_nothing() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.screenshot(&png, &tiff, &tiff);
        let id = c.inserted().id;
        let before = c.clipboard.rebuild_count();

        paste_flavors(&c.store, &c.clipboard, &id, true).unwrap();

        assert_eq!(c.clipboard.rebuild_count(), before);
    }

    #[test]
    fn a_rebuild_that_no_longer_decodes_to_the_one_checked_is_left_out_of_the_paste() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // AppKit after an update, writing another picture for the same PNG: the paste carries the
        // PNG — the exact picture, for every app that reads it — and not a TIFF nobody checked.
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.screenshot(&png, &tiff, &tiff);
        let id = c.inserted().id;

        let other = super::fixtures::tiff(&Spec { dpi: Some((72, 1)), ..spec.clone() });
        c.clipboard.rebuilds_tiff(&png, &other);
        let pasted = c.paste(&id);

        assert_eq!(utis(&pasted), [UTI_PNG]);
        assert_eq!(pasted[0].1, png);
    }

    #[test]
    fn a_rebuild_that_differs_only_in_a_tag_no_reader_draws_is_still_pasted() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // A macOS update that adds a description to AppKit's TIFF changes the full digest and not
        // the picture: the rendering digest matches, and the paste keeps its TIFF.
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.screenshot(&png, &tiff, &tiff);
        let id = c.inserted().id;

        let described = super::fixtures::tiff(&Spec { description: Some("written by a newer AppKit"), ..spec.clone() });
        c.clipboard.rebuilds_tiff(&png, &described);
        let pasted = paste_flavors(&c.store, &c.clipboard, &id, false).unwrap();

        assert_eq!(utis(&pasted.flavors), [UTI_TIFF, UTI_PNG]);
        assert_eq!(pasted.flavors[0].1, described);
        assert_eq!(pasted.warning, None);
    }

    #[test]
    fn a_rebuild_that_draws_another_picture_is_left_out_and_the_user_is_told_where_they_look() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // §1.1: an app that reads only TIFF gets nothing from this paste, so the toast says so,
        // and the clip goes on saying so in the preview pane — and stops once AppKit matches again.
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.screenshot(&png, &tiff, &tiff);
        let id = c.inserted().id;
        let stale = |c: &Copier| rebuilt_flavors(&clips::get(&c.store, &id).unwrap().unwrap().meta)[0].stale;

        c.clipboard.rebuilds_tiff(&png, &super::fixtures::tiff(&Spec { dpi: Some((72, 1)), ..spec.clone() }));
        let pasted = paste_flavors(&c.store, &c.clipboard, &id, false).unwrap();
        assert_eq!(utis(&pasted.flavors), [UTI_PNG]);
        assert_eq!(pasted.warning.as_deref(), Some(STALE_WARNING));
        assert!(stale(&c), "the clip does not say so");

        c.clipboard.rebuilds_tiff(&png, &tiff);
        let pasted = paste_flavors(&c.store, &c.clipboard, &id, false).unwrap();
        assert_eq!(utis(&pasted.flavors), [UTI_TIFF, UTI_PNG]);
        assert_eq!(pasted.warning, None);
        assert!(!stale(&c), "the clip still says its TIFF is stale");
    }

    #[test]
    fn a_rebuild_with_an_xmp_orientation_is_another_picture_and_is_not_pasted() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // The verifier's hole: an XMP packet carrying `tiff:Orientation="6"` and no tag 274 is
        // drawn rotated by ImageIO. A rendering digest of a list of drawn tags hashed it the same;
        // one of everything but the descriptive tags does not.
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.screenshot(&png, &tiff, &tiff);
        let id = c.inserted().id;

        let xmp: &[u8] = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:tiff="http://ns.adobe.com/tiff/1.0/" tiff:Orientation="6"/></rdf:RDF></x:xmpmeta>"#;
        c.clipboard.rebuilds_tiff(&png, &super::fixtures::tiff(&Spec { xmp: Some(xmp), ..spec.clone() }));
        let pasted = paste_flavors(&c.store, &c.clipboard, &id, false).unwrap();

        assert_eq!(utis(&pasted.flavors), [UTI_PNG]);
        assert_eq!(pasted.warning.as_deref(), Some(STALE_WARNING));
    }

    #[test]
    fn a_rebuild_carrying_exif_the_check_would_refuse_is_not_pasted() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // Neither digest holds the Exif directory, so a later AppKit writing ColorSpace or an
        // unknown Exif entry hashed as the TIFF the check accepted. Paste asks what the check asks.
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.screenshot(&png, &tiff, &tiff);
        let id = c.inserted().id;

        let mut exif = screencapture_exif(200, 120);
        exif.push((40961, ExifValue::Short(1)));
        c.clipboard.rebuilds_tiff(&png, &super::fixtures::tiff(&Spec { exif, ..spec.clone() }));
        let pasted = paste_flavors(&c.store, &c.clipboard, &id, false).unwrap();

        assert_eq!(utis(&pasted.flavors), [UTI_PNG]);
        assert!(pasted.updated, "the clip's stale note changed and no surface would be told");
    }

    #[test]
    fn a_clip_lists_its_flavours_in_the_order_it_was_copied_with() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // `load_flavors` read them by UTI, so `Clip.flavors` — the preview's types row, and the
        // order `get_clip_image` said was "the pasteboard's own preference order" — was alphabetical.
        let c = Copier::new();
        c.clipboard.set_contents(&[
            ("public.utf8-plain-text", b"styled".to_vec()),
            ("public.rtf", b"{\\rtf1 styled}".to_vec()),
            ("public.html", b"<b>styled</b>".to_vec()),
        ]);
        let id = c.inserted().id;

        let listed: Vec<String> =
            clips::get(&c.store, &id).unwrap().unwrap().flavors.into_iter().map(|f| f.uti).collect();
        assert_eq!(listed, ["public.utf8-plain-text", "public.rtf", "public.html"]);
    }

    #[test]
    fn the_preview_paints_a_screenshots_png_rather_than_its_uncompressed_tiff() {
        // In the copy's order a screenshot's TIFF comes first, 17 MB where its PNG is one, and the
        // pane is sent the image as base64. The same picture, through the smaller door.
        let flavor = |uti: &str| crate::contracts::ClipFlavor { uti: uti.into(), byte_size: 1, inline: false };
        let both = [flavor(UTI_TIFF), flavor(UTI_PNG), flavor("public.utf8-plain-text")];
        let image = |uti: &str| uti != "public.utf8-plain-text";
        assert_eq!(image_to_show(&both, image).map(|f| f.uti.as_str()), Some(UTI_PNG));
        assert_eq!(image_to_show(&both[..1], image).map(|f| f.uti.as_str()), Some(UTI_TIFF));
        let jpeg = [flavor("public.jpeg"), flavor(UTI_PNG)];
        assert_eq!(image_to_show(&jpeg, image).map(|f| f.uti.as_str()), Some("public.jpeg"));
        assert_eq!(image_to_show(&both[2..], image), None);
    }

    #[test]
    fn a_concealed_screenshot_is_neither_read_nor_rebuilt() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // Step 5b is after the gate: a copy the gate refuses never reaches it.
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.clipboard.rebuilds_tiff(&png, &tiff);
        c.clipboard.set_contents(&[
            (crate::platform::CONCEALED_UTIS[0], Vec::new()),
            (UTI_TIFF, tiff),
            (UTI_PNG, png),
        ]);

        assert!(c.capture().is_none());
        assert_eq!(c.clipboard.read_call_count(), 0);
        assert_eq!(c.clipboard.rebuild_count(), 0);
    }

    #[test]
    fn a_deleted_screenshot_brought_back_by_copying_it_again_pastes_as_it_did() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let c = Copier::new();
        let spec = Spec::screenshot();
        let (png, tiff) = (png(&spec), tiff(&spec));
        c.screenshot(&png, &tiff, &tiff);
        let id = c.inserted().id;
        clips::delete(&c.store, &id).unwrap();

        c.screenshot(&png, &tiff, &tiff);
        let back = c.inserted();

        assert_eq!(back.id, id);
        assert_eq!(utis(&c.paste(&id)), [UTI_TIFF, UTI_PNG]);
    }

    // ── against AppKit itself ────────────────────────────────────────────

    #[cfg(target_os = "macos")]
    mod appkit {
        use super::*;
        use crate::platform::macos::image::{imageio_screenshot, screenshot, Screenshot, Space};
        use crate::platform::macos::MacClipboard;
        use crate::platform::{FlavorRead, Result as PlatformResult};

        /// The fake pasteboard with AppKit's own encoder: nothing here touches the real
        /// pasteboard — the user's copy of Dibs is watching it — and the rebuild is the real
        /// one.
        struct AppKit(FakeClipboard);

        impl Clipboard for AppKit {
            fn change_count(&self) -> u64 {
                self.0.change_count()
            }
            fn types(&self) -> Vec<String> {
                self.0.types()
            }
            fn read_at_most(&self, uti: &str, max_bytes: u64) -> FlavorRead {
                self.0.read_at_most(uti, max_bytes)
            }
            fn replace_contents(&self, flavors: &[(String, Vec<u8>)]) -> PlatformResult<()> {
                self.0.replace_contents(flavors)
            }
            fn tiff_from_png(&self, png: &[u8], profile: Option<&[u8]>) -> PlatformResult<Vec<u8>> {
                MacClipboard::new().tiff_from_png(png, profile)
            }
        }

        const W: usize = 320;
        const H: usize = 200;

        /// A gradient, opaque; premultiplied when it has alpha, as `screenshot` takes it.
        fn pixels(spp: usize) -> Vec<u8> {
            let mut out = Vec::with_capacity(W * H * spp);
            for y in 0..H {
                for x in 0..W {
                    out.extend([(x * 3 + y) as u8, (y * 5) as u8, ((x / 4) ^ y) as u8, 255][..spp].iter());
                }
            }
            out
        }

        fn shot(spp: usize, display_p3: bool, dpi: f64) -> Screenshot {
            let space = if display_p3 { Space::DisplayP3 } else { Space::Srgb };
            screenshot(W, H, spp, &pixels(spp), space, dpi)
        }

        fn appkit_check(png: &[u8], tiff: &[u8]) -> Result<Accepted, Vec<Mismatch>> {
            check(png, tiff, &MacClipboard::new())
        }

        /// AppKit's rebuild of `png`, tagged with its own profile as the check tags it.
        fn appkit_rebuild(png: &[u8]) -> Vec<u8> {
            MacClipboard::new().tiff_from_png(png, png_profile(png).as_deref()).unwrap()
        }

        #[test]
        fn appkit_rebuilds_an_opaque_screenshots_tiff_exactly() {
            // The case that is most of the 1.6 GB: an opaque Retina screenshot, its profile and
            // its 144 dpi. macOS makes the pair from one bitmap; so does `screenshot`.
            let s = shot(3, true, 144.0);
            assert!(s.tiff.len() > 10 * s.png.len(), "not screenshot-shaped: {} vs {}", s.tiff.len(), s.png.len());

            assert!(appkit_check(&s.png, &s.tiff).is_ok(), "{:?}", appkit_check(&s.png, &s.tiff));
        }

        #[test]
        fn appkits_rebuild_carries_the_profile_and_the_resolution_over() {
            // What the rebuild is for: a TIFF that pastes in the PNG's colours, at its size.
            let rebuilt = |s: &Screenshot| meaning(&appkit_rebuild(&s.png)).unwrap();
            let (p3, srgb) = (shot(3, true, 144.0), shot(3, false, 72.0));
            let (p3_rebuilt, srgb_rebuilt) = (rebuilt(&p3), rebuilt(&srgb));
            let p3_own = meaning(&p3.tiff).unwrap();

            assert!(p3_own.tags.get(&ICC_PROFILE).is_some_and(|icc| icc.len() > 100), "no profile to carry");
            assert_eq!(p3_rebuilt.tags.get(&ICC_PROFILE), p3_own.tags.get(&ICC_PROFILE));
            assert_ne!(srgb_rebuilt.tags.get(&ICC_PROFILE), p3_rebuilt.tags.get(&ICC_PROFILE));
            assert_eq!(p3_rebuilt.tags[&282], [Canon::Ratio(144, 1)]);
            assert_eq!(p3_rebuilt.tags[&296], [Canon::Int(2)], "inches");
            // 72 dpi is the resolution a TIFF reader assumes, and AppKit leaves it unwritten — in
            // its own TIFF and in the rebuild alike, so the two still agree.
            assert_eq!(srgb_rebuilt.tags.get(&282), None);
            assert_eq!(meaning(&srgb.tiff).unwrap().tags.get(&282), None);
            assert!(appkit_check(&srgb.png, &srgb.tiff).is_ok());
        }

        #[test]
        fn appkit_keeps_a_tiff_in_another_profile_at_another_size_or_one_sample_off() {
            let p3 = shot(3, true, 144.0);
            assert_eq!(appkit_check(&p3.png, &shot(3, false, 144.0).tiff), Err(vec![Mismatch::Profile]));
            assert_eq!(appkit_check(&p3.png, &shot(3, true, 72.0).tiff), Err(vec![Mismatch::Resolution]));
            let mut off = pixels(3);
            off[W * 3 * 50 + 30] ^= 1;
            assert_eq!(
                appkit_check(&p3.png, &screenshot(W, H, 3, &off, Space::DisplayP3, 144.0).tiff),
                Err(vec![Mismatch::Pixels])
            );
        }

        #[test]
        fn appkit_rebuilds_rgba_that_is_opaque_or_shadowed_black_and_keeps_translucent_colour() {
            // AppKit's TIFF of a premultiplied bitmap is tagged associated (1) and its rebuild from
            // the straight PNG unassociated (2) — measured, and asserted so the tolerance below is
            // known to be what makes these pass.
            let opaque = shot(4, true, 144.0);
            let rebuilt = meaning(&appkit_rebuild(&opaque.png)).unwrap();
            assert_eq!((meaning(&opaque.tiff).unwrap().alpha, rebuilt.alpha), (Some(1), Some(2)));
            assert!(appkit_check(&opaque.png, &opaque.tiff).is_ok(), "opaque");

            let mut shadow = pixels(4);
            for y in 0..H {
                shadow[y * W * 4..y * W * 4 + 4].copy_from_slice(&[0, 0, 0, 64]);
            }
            let shadow = screenshot(W, H, 4, &shadow, Space::DisplayP3, 144.0);
            assert!(appkit_check(&shadow.png, &shadow.tiff).is_ok(), "translucent black");

            let mut tinted = pixels(4);
            for y in 0..H {
                tinted[y * W * 4..y * W * 4 + 4].copy_from_slice(&[50, 25, 12, 128]);
            }
            let tinted = screenshot(W, H, 4, &tinted, Space::DisplayP3, 144.0);
            // Premultiplied samples against straight ones: the alpha reading and the samples both
            // differ, and both are recorded.
            assert_eq!(appkit_check(&tinted.png, &tinted.tiff), Err(vec![Mismatch::Alpha, Mismatch::Pixels]));
        }

        /// A PNG of `spec`'s samples carrying `profile` and `dpi`, written without AppKit: the
        /// `image` crate for the pixels and the `iCCP` chunk, and a `pHYs` chunk spliced in after
        /// the header, in pixels per metre as PNG stores it.
        fn independent_png(spec: &Spec, profile: &[u8], dpi: f64) -> Vec<u8> {
            use image::ImageEncoder;
            let mut png = Vec::new();
            let mut encoder = image::codecs::png::PngEncoder::new(&mut png);
            encoder.set_icc_profile(profile.to_vec()).unwrap();
            encoder
                .write_image(&samples(spec), spec.width, spec.height, image::ExtendedColorType::Rgb8)
                .unwrap();
            let per_metre = (dpi / 0.0254).round() as u32;
            let mut body = b"pHYs".to_vec();
            body.extend(per_metre.to_be_bytes());
            body.extend(per_metre.to_be_bytes());
            body.push(1);
            let mut chunk = 9u32.to_be_bytes().to_vec();
            chunk.extend(&body);
            chunk.extend(crc32(&body).to_be_bytes());
            let after_header = 8 + 4 + 4 + 13 + 4;
            png.splice(after_header..after_header, chunk);
            png
        }

        fn crc32(bytes: &[u8]) -> u32 {
            let mut crc = !0u32;
            for byte in bytes {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            !crc
        }

        #[test]
        fn appkits_rebuild_matches_a_screenshot_tiff_appkit_did_not_write() {
            // The defaults are what make this pass: AppKit spells out the fill order, the
            // orientation, the planar configuration and the sample format, and the `tiff` crate
            // leaves them implied and writes a predictor instead. A check that compared tags as
            // written would refuse every TIFF from an encoder that is not AppKit's.
            let profile = std::fs::read("/System/Library/ColorSync/Profiles/Display P3.icc")
                .expect("macOS ships the Display P3 profile");
            let spec = Spec { profile: Some(profile.clone()), ..Spec::screenshot() };
            let png = independent_png(&spec, &profile, 144.0);

            assert!(appkit_check(&png, &tiff(&spec)).is_ok(), "{:?}", appkit_check(&png, &tiff(&spec)));
        }

        /// Display P3 with its description changed and its profile ID cleared — the system
        /// profile's colours under another name, as a display's own profile is.
        fn renamed_display_p3() -> Vec<u8> {
            let mut icc = std::fs::read("/System/Library/ColorSync/Profiles/Display P3.icc")
                .expect("macOS ships the Display P3 profile");
            let name: Vec<u8> = "Display P3".encode_utf16().flat_map(u16::to_be_bytes).collect();
            let other: Vec<u8> = "Display Q3".encode_utf16().flat_map(u16::to_be_bytes).collect();
            let at = icc.windows(name.len()).position(|w| w == name).expect("no description to rename");
            icc[at..at + name.len()].copy_from_slice(&other);
            icc[84..100].fill(0);
            icc
        }

        /// A display-style profile of about 4 KB: Display P3's tags, and a private one of 3.5 KB
        /// standing for the calibration data a display's profile carries. Built by hand — header,
        /// tag table, tag data — so it is nobody's display, and then written once by ColorSync,
        /// as a display's own profile is: a profile ColorSync did not write is re-serialised by
        /// ImageIO's PNG writer — a new date, its tags reordered — and not by its TIFF writer, so
        /// the two halves of the pair would carry different bytes. Measured, 2026-10-15: written
        /// once, a profile is kept byte for byte from then on, and so is this display's.
        fn display_style_profile() -> Vec<u8> {
            let raw = hand_built_profile();
            let once = imageio_screenshot(8, 8, 3, &[90u8; 8 * 8 * 3], Space::Icc(&raw), 72.0, false);
            png_profile(&once.png).expect("ImageIO wrote no profile")
        }

        fn hand_built_profile() -> Vec<u8> {
            let p3 = std::fs::read("/System/Library/ColorSync/Profiles/Display P3.icc").unwrap();
            let be32 = |b: &[u8], at: usize| u32::from_be_bytes(b[at..at + 4].try_into().unwrap());
            let count = be32(&p3, 128) as usize;
            let mut table = Vec::new();
            for i in 0..count {
                let at = 132 + i * 12;
                // Every tag's data moves down by the one new table entry.
                table.extend_from_slice(&p3[at..at + 4]);
                table.extend((be32(&p3, at + 4) + 12).to_be_bytes());
                table.extend_from_slice(&p3[at + 8..at + 12]);
            }
            let data_start = 132 + count * 12;
            let mut body = p3[data_start..].to_vec();
            while (data_start + 12 + body.len()) % 4 != 0 {
                body.push(0);
            }
            let private_at = (data_start + 12 + body.len()) as u32;
            let private: Vec<u8> = b"data\0\0\0\0"
                .iter()
                .copied()
                .chain((0..3_500u32).map(|i| (i * 7 % 251) as u8))
                .collect();
            table.extend_from_slice(b"mgpe");
            table.extend(private_at.to_be_bytes());
            table.extend((private.len() as u32).to_be_bytes());
            let mut icc = p3[..128].to_vec();
            icc.extend(((count + 1) as u32).to_be_bytes());
            icc.extend(table);
            icc.extend(body);
            icc.extend(private);
            let size = icc.len() as u32;
            icc[0..4].copy_from_slice(&size.to_be_bytes());
            icc[84..100].fill(0);
            icc
        }

        #[test]
        fn appkit_rebuilds_a_screenshot_in_a_displays_own_profile_once_tagged_with_it() {
            // The verifier's finding 1. A screenshot is tagged with the display's profile; ImageIO
            // writes `cICP` beside `iCCP`, and AppKit's reader prefers `cICP` — so untagged, the
            // rebuild comes back in the system's Display P3 and is refused. Both fixtures are
            // refused that way, and accepted with the PNG's own profile.
            for icc in [renamed_display_p3(), display_style_profile()] {
                let s = imageio_screenshot(W, H, 3, &pixels(3), Space::Icc(&icc), 144.0, false);
                let own: Vec<Canon> = icc.iter().map(|b| Canon::Int((*b).into())).collect();
                assert_eq!(meaning(&s.tiff).unwrap().tags.get(&ICC_PROFILE), Some(&own), "the TIFF changed the profile");
                assert_eq!(png_profile(&s.png).as_deref(), Some(&icc[..]), "the PNG changed the profile");

                let untagged = MacClipboard::new().tiff_from_png(&s.png, None).unwrap();
                let found = same(&meaning(&s.tiff).unwrap(), &meaning(&untagged).unwrap());
                assert!(found.contains(&Mismatch::Profile), "{} bytes: untagged gave {found:?}", icc.len());

                assert!(appkit_check(&s.png, &s.tiff).is_ok(), "{} bytes: {:?}", icc.len(), appkit_check(&s.png, &s.tiff));
                assert_eq!(appkit_rebuild(&s.png), s.tiff, "{} bytes: not byte-identical", icc.len());
            }
        }

        #[test]
        fn appkit_rebuilds_a_screenshot_written_with_screencaptures_exif() {
            // The verifier's finding 2: the properties `screencapture` imports give ImageIO's TIFF
            // an Exif directory AppKit's rebuild does not have. Accepted, and the clip is told the
            // comment goes — for the system profile and for a display's.
            for space in [Space::DisplayP3, Space::Icc(&display_style_profile())] {
                let s = imageio_screenshot(W, H, 3, &pixels(3), space, 144.0, true);
                assert!(meaning(&s.tiff).unwrap().comment, "the fixture has no screenshot comment");
                let accepted = appkit_check(&s.png, &s.tiff).unwrap_or_else(|why| panic!("{why:?}"));
                assert!(accepted.drops_comment);
            }
        }

        #[test]
        fn a_screenshot_captured_and_pasted_through_appkit_pastes_the_tiff_it_was_copied_with() {
            // End to end, the claim the user decided on: stored as the PNG alone, pasted with a
            // TIFF that decodes to the copy's own — samples, profile and size — in its slot.
            let s = imageio_screenshot(W, H, 3, &pixels(3), Space::Icc(&display_style_profile()), 144.0, true);
            let dir = tempfile::tempdir().unwrap();
            let clipboard = AppKit(FakeClipboard::new());
            let store = Store::open_in_memory().unwrap();
            let settings = Settings::load(dir.path());
            let app = FakeFocusedApp::with_app("com.apple.screencaptureui", "Screenshot");
            clipboard.0.set_contents(&[(UTI_TIFF, s.tiff.clone()), (UTI_PNG, s.png.clone())]);

            let clip = match capture_once(&clipboard, &app, &store, &settings, dir.path()).unwrap() {
                Some(CaptureOutcome::Inserted { clip, .. }) => clip,
                other => panic!("not stored: {other:?}"),
            };
            assert_eq!(clip.flavors.iter().map(|f| f.uti.as_str()).collect::<Vec<_>>(), [UTI_PNG]);

            let pasted = paste_flavors(&store, &clipboard, &clip.id, false).unwrap().flavors;
            assert_eq!(utis(&pasted), [UTI_TIFF, UTI_PNG]);
            // Everything but the Exif comment, which AppKit does not write and the clip says so.
            let (pasted_tiff, own) = (meaning(&pasted[0].1).unwrap(), meaning(&s.tiff).unwrap());
            assert_eq!((pasted_tiff.digest(), pasted_tiff.rendering()), (own.digest(), own.rendering()));
            assert!(rebuilt_flavors(&clip.meta)[0].drops_comment);
            assert_eq!(pasted[1].1, s.png);
        }
    
        /// The numbers the stream reports, on the size of a full-screen screenshot from a 14"
        /// MacBook Pro (2940×1912, 16.9 MB of TIFF). A measurement, not a check: `cargo test` runs
        /// it only when asked, `-- --ignored --nocapture measure_`. It reads no pasteboard.
        ///
        /// "Before" is not run — the code it would need is gone — but derived: a capture that
        /// stores both, as before, less the decode of the TIFF that the check now adds to it.
        #[test]
        #[ignore = "a measurement: run on purpose with --ignored --nocapture"]
        fn measure_capture_and_paste_of_a_retina_screenshot() {
            use std::time::Instant;
            let (w, h) = (2940usize, 1912usize);
            let mut px = Vec::with_capacity(w * h * 3);
            for y in 0..h {
                for x in 0..w {
                    // A window-ish picture: flat panels with a little texture, not noise, so the
                    // PNG compresses about as a screenshot's does.
                    let panel = ((x / 300) * 40 + (y / 200) * 15) as u8;
                    // and "text": a band of short irregular strokes every 24 rows.
                    let ink = if (y % 24) < 12 && ((x * 31 + y * 17) % 97) < 40 { 90 } else { 0 };
                    px.extend([panel.wrapping_sub(ink), panel.wrapping_add((x % 7) as u8), 200u8.wrapping_sub(panel)]);
                }
            }
            let s = imageio_screenshot(w, h, 3, &px, Space::DisplayP3, 144.0, true);
            let median = |mut v: Vec<f64>| {
                v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                v[v.len() / 2]
            };
            let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;

            let mut capture_both = Vec::new();
            let mut capture_png = Vec::new();
            let mut paste_both = Vec::new();
            let mut paste_rebuilt = Vec::new();
            let mut decode = Vec::new();
            let mut checks = Vec::new();
            let mut hash = Vec::new();
            let mut appkit = Vec::new();
            for _ in 0..5 {
                for rebuild in [false, true] {
                    let dir = tempfile::tempdir().unwrap();
                    let clipboard = AppKit(FakeClipboard::new());
                    let refusing = FakeClipboard::new();
                    let store = Store::open_in_memory().unwrap();
                    let settings = Settings::load(dir.path());
                    let app = FakeFocusedApp::with_app("com.apple.screencaptureui", "Screenshot");
                    let board: &dyn Clipboard = if rebuild { &clipboard } else { &refusing };
                    let fake = if rebuild { &clipboard.0 } else { &refusing };
                    fake.set_contents(&[(UTI_TIFF, s.tiff.clone()), (UTI_PNG, s.png.clone())]);
                    let t = Instant::now();
                    let id = capture_once(board, &app, &store, &settings, dir.path())
                        .unwrap()
                        .unwrap()
                        .clip()
                        .unwrap()
                        .id
                        .clone();
                    if rebuild { capture_png.push(ms(t)) } else { capture_both.push(ms(t)) }
                    let t = Instant::now();
                    let pasted = paste_flavors(&store, board, &id, false).unwrap().flavors;
                    assert_eq!(utis(&pasted), [UTI_TIFF, UTI_PNG]);
                    if rebuild { paste_rebuilt.push(ms(t)) } else { paste_both.push(ms(t)) }
                }
                let t = Instant::now();
                meaning(&s.tiff).unwrap();
                decode.push(ms(t));
                let t = Instant::now();
                std::hint::black_box(sample_digest(&s.tiff));
                hash.push(ms(t));
                let t = Instant::now();
                std::hint::black_box(appkit_rebuild(&s.png));
                appkit.push(ms(t));
                let t = Instant::now();
                appkit_check(&s.png, &s.tiff).unwrap();
                checks.push(ms(t));
            }
            let (both, png_only, decode) = (median(capture_both), median(capture_png), median(decode));
            println!(
                "screenshot 2940x1912: TIFF {} bytes, PNG {} bytes\n\
                 capture, both stored (today's code when AppKit will not rebuild): {both:.1} ms\n\
                 capture, before this change (derived: the above less one TIFF decode, {decode:.1} ms): {:.1} ms\n\
                 capture, PNG stored and TIFF rebuilt: {png_only:.1} ms (the check alone: {:.1} ms)\n\
                 paste, both stored: {:.1} ms; paste, TIFF rebuilt: {:.1} ms\n\
                 of which: AppKit's rebuild {:.1} ms, sha256 of the TIFF's length {:.1} ms",
                s.tiff.len(),
                s.png.len(),
                both - decode,
                median(checks),
                median(paste_both),
                median(paste_rebuilt),
                median(appkit),
                median(hash),
            );
        }
    }
}
