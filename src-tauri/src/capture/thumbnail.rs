//! Image thumbnails for the list — spec §7.1 step 8 ("thumbnails inline") and
//! §15.5.2.
//!
//! Without this an image clip renders as a blank mark: the frontend's
//! `thumbnailSrc()` reads `meta.thumbnail` and requires a `data:image/` URL, and
//! nothing wrote that key.
//!
//! **Size is the whole design constraint, not a nicety.** `meta` is serialised
//! into `clips.meta_json`, which lives in SQLite and is selected for *every* row of
//! *every* `list_clips` query. `clips::total_bytes` counts it now, as database
//! pages (it was invisible to the old flavour-only sum), but no budget can rescue a
//! thumbnail that is too big: it ships with its row on every query, and evicting
//! clips to make room for oversized thumbnails would trade history for decoration.
//! A generous thumbnail would recreate Maccy's second-loudest complaint (spec §15.1:
//! a 10 GB database) through a new door. Hence three bounds, all enforced here
//! rather than trusted to a caller:
//!
//! | Bound | Value | What it protects |
//! |---|---|---|
//! | [`MAX_EDGE_PX`] | 48 px | the stored row, and the JSON every query ships |
//! | [`MAX_DATA_URL_BYTES`] | 16 KiB | the same, as a backstop that cannot drift |
//! | [`MAX_SOURCE_PIXELS`] | a 6K frame | transient memory and time on the poller |
//!
//! `MAX_EDGE_PX` and `MAX_DATA_URL_BYTES` are tied together by
//! [`worst_case_data_url_len`] and a `const` assertion, so raising the edge past
//! what the byte budget allows is a **compile error** rather than a silent
//! stream of dropped thumbnails.
//!
//! ## Why there is a decoder on the capture path
//!
//! `classify::image_dimensions` deliberately reads a header rather than
//! decoding, to keep a decoder's CVE surface off a path that runs on every copy.
//! A thumbnail cannot be made that way — pixels have to be decoded — so this
//! module carries the risk explicitly and narrows it:
//!
//! - **The formats macOS actually uses.** PNG, JPEG, **TIFF**, GIF and BMP, via
//!   the `image` crate. TIFF is the one that made this necessary rather than
//!   nice: macOS frequently declares `public.tiff` *ahead* of PNG on the
//!   pasteboard, so a PNG-only decoder silently missed most screenshots — which
//!   was the reported symptom. HEIC and WebP are still `None`: neither has a
//!   decoder in the tree, and HEIC's would be a whole new codec (and a whole new
//!   CVE feed) for a format that macOS puts on the pasteboard alongside a TIFF
//!   anyway.
//! - **An allowlist, not "whatever the crate can do".** `Cargo.toml` enables
//!   five decoders and [`is_supported`] names the same five, so enabling a
//!   feature for an unrelated reason cannot put a new decoder on this path by
//!   accident.
//! - **Bounded before it starts, twice.** The header parse gates on
//!   [`MAX_SOURCE_PIXELS`] *before* a decoder is even constructed, so a declared
//!   20000×20000 image costs one comparison instead of a 1.6 GB allocation. The
//!   decoder's own `dimensions()` — also header-only — is then checked against
//!   the same budget, so a container whose outer header disagrees with the image
//!   it holds cannot slip a bomb through. `image`'s own `Limits` is set as a
//!   third backstop for a decoder that would allocate beyond what its pixel
//!   count implies.
//! - **A panic costs the thumbnail, not the clip.** The decode runs inside
//!   `catch_unwind`, which the release profile's `panic = "unwind"` (see
//!   `Cargo.toml`) keeps effective. Without it, one hostile image would lose the
//!   whole clip — the user pressed ⌘C and would get nothing.
//! - **After the gate, always.** Every entry point here is reached from
//!   `classify::extract_meta`, which the pipeline calls at step 8 — after the
//!   privacy gate cleared the flavor at step 2 and after the content filter at
//!   step 7. This module never touches a pasteboard; it is handed bytes the gate
//!   already permitted.
//!
//! ## Why the PNG is still hand-rolled
//!
//! `image`'s `png` feature brings an encoder along with the decoder, and this
//! module deliberately does not use it. The reason is the table above:
//! [`worst_case_data_url_len`] is a `const fn`, and the `const` assertion tying
//! [`MAX_EDGE_PX`] to [`MAX_DATA_URL_BYTES`] is only possible because the output
//! size of a *stored* deflate stream is a closed-form function of the pixel
//! count. A real compressor's output is data-dependent, so the same relationship
//! would become a runtime hope — a thumbnail that quietly failed the length check
//! for one screenshot in a thousand, which is the exact failure mode this project
//! keeps designing against.
//!
//! The price is paid honestly: no compression at all means a thumbnail costs its
//! pixel count, which is why [`MAX_EDGE_PX`] is small. `encode_png` is verified
//! against a real decoder in the tests rather than by inspection.

/// The longest edge of a generated thumbnail, in pixels.
///
/// 48 px is sized for the job it does: the list's mark is 30×21 CSS px with
/// `object-fit: cover` (`clipboard.css`), so 48 px covers it on a Retina display
/// with room to spare, and every pixel beyond that is paid for in *every* row of
/// *every* query. Growing this to serve the preview pane is the wrong lever —
/// with a stored-deflate PNG the cost is quadratic in the edge, and a sharp
/// preview should come from the clip's real flavor bytes on demand (spec §15.5.7
/// already says the detail pane reads the real flavor), not from a fatter base64
/// blob duplicated into every list row.
pub const MAX_EDGE_PX: u32 = 48;

/// Hard ceiling on the `data:` URL this module will return. A thumbnail that
/// would exceed it is dropped rather than stored.
///
/// 16 KiB is roughly 1.3× the worst case [`MAX_EDGE_PX`] can produce, so it is a
/// backstop rather than the operative limit — the point is that no future change
/// to the encoder or the edge can quietly put 200 KB in a row. At the worst case
/// a full 999-clip history of nothing but images costs ~12 MB of `meta_json`,
/// which is 0.6% of the shipped 2 GiB byte budget.
pub const MAX_DATA_URL_BYTES: usize = 16 * 1024;

/// The largest source image this module will decode, in pixels.
///
/// **A 6K frame — 6016×3384, the native resolution of Apple's Studio Display and
/// Pro Display XDR.** It was a 4K frame, and that was set from the wrong premise:
/// "covers every built-in Mac display" is not the bound that matters, because the
/// most common large image a Mac user copies is a *full-screen grab*, and on this
/// machine that is 6016×3384 — 2.45× over a 4K cap. The log said so plainly, four
/// times in one session:
///
/// ```text
/// no thumbnail for a 6016×3384 image: over the pixel budget
/// ```
///
/// The user's report was "image did not paste": every screenshot they took produced
/// a row with no picture on it, which is indistinguishable from a clip that did not
/// capture. The clip was fine; only the thumbnail was missing. A budget that
/// excludes the ordinary case is not a safety limit, it is a bug with a log line.
///
/// The cost being bounded is transient but real: the decoder materialises the whole
/// frame, so at this cap an 8-bit image is ~81 MB of peak allocation and a 16-bit
/// one ~244 MB (the wide buffer plus the RGBA8 it narrows to). Both are a fraction
/// of a second of work on the poller's task — which
/// [`poller::start`](crate::capture::poller::start) explicitly asks callers to keep
/// short — and both are freed before the next poll. Above the cap there is still no
/// thumbnail, and that remains the correct trade: an 8K grab still stores, still
/// pastes and still searches.
pub const MAX_SOURCE_PIXELS: u64 = 6016 * 3384;

/// The only prefix the frontend accepts (`format.ts`'s `thumbnailSrc` requires
/// `data:image/`), and the only one this module produces.
const DATA_URL_PREFIX: &str = "data:image/png;base64,";

/// The maximum `data:` URL length [`MAX_EDGE_PX`] can produce, from first
/// principles rather than measurement.
///
/// A `const fn` so the relationship between the two budgets is checked at
/// compile time. The test suite also encodes a real worst-case image and asserts
/// its length against this, so the formula cannot drift from the encoder.
///
/// `pub(crate)` because `actions::appicon` ties *its* cap to *its* edge with the
/// same assertion. The figure is exact for this module's stored-deflate encoder
/// and an upper bound for any encoder that actually compresses, which is what
/// makes it reusable: AppKit's PNG at a given pixel count cannot exceed the
/// uncompressed length of the same pixels.
pub(crate) const fn worst_case_data_url_len(edge: u32) -> usize {
    let edge = edge as usize;
    // One filter byte plus RGBA per row.
    let raw = edge * (1 + edge * 4);
    // zlib: 2-byte header, 4-byte Adler-32, and a 5-byte block header per
    // 65,535-byte stored block (at least one, even for empty input).
    let zlib = 2 + 4 + 5 * (raw / 0xFFFF + 1) + raw;
    // signature + IHDR (12 + 13) + IDAT (12 + payload) + IEND (12).
    let png = 8 + 25 + 12 + zlib + 12;
    // base64 is 4 characters per 3 bytes, rounded up.
    DATA_URL_PREFIX.len() + png.div_ceil(3) * 4
}

// The two budgets must agree. If they ever do not, the symptom without this
// would be every thumbnail silently failing the length check at the end of
// `data_url` — a feature that quietly stops working, which is the failure mode
// this project keeps designing against.
const _: () = assert!(worst_case_data_url_len(MAX_EDGE_PX) <= MAX_DATA_URL_BYTES);

/// A `data:image/png;base64,…` thumbnail of `bytes`, or `None`.
///
/// `None` is an ordinary answer, not a failure: the format is not one of the
/// five this build decodes, the image is larger than [`MAX_SOURCE_PIXELS`], the
/// bytes are truncated or malformed, or the decoder panicked. In every case the
/// clip is stored and pasteable and simply has no thumbnail — a missing mark is
/// a cosmetic loss, and anything louder would mean a hostile image could cost
/// the user a copy.
///
/// **Only ever called with bytes the privacy gate already cleared** — see this
/// module's header.
pub fn data_url(bytes: &[u8]) -> Option<String> {
    // The header parse first, so an implausibly large image is refused for the
    // price of a comparison, before a decoder object exists. `image_dimensions`
    // covers exactly the five formats `is_supported` admits, so this doubles as
    // the format check — HEIC and anything unrecognised stop here having cost a
    // handful of magic-byte comparisons.
    let (width, height) = crate::capture::classify::image_dimensions("", bytes)?;
    if !within_source_budget(width, height) {
        tracing::debug!("no thumbnail for a {width}×{height} image: over the pixel budget");
        return None;
    }

    let (rgba, w, h) = decode_and_downscale(bytes, MAX_EDGE_PX)?;
    let url = to_data_url(&encode_png(&rgba, w, h));

    // Unreachable while the `const` assertion above holds — kept because a
    // bound that is only true by construction stops being true the moment
    // someone changes the construction.
    if url.len() > MAX_DATA_URL_BYTES {
        tracing::warn!(
            "dropping a {}-byte thumbnail: over the {MAX_DATA_URL_BYTES}-byte budget",
            url.len()
        );
        return None;
    }
    Some(url)
}

/// Whether an image of these dimensions is small enough to decode.
///
/// Its own function so the trade-off is assertable: "which real screenshots get
/// a thumbnail" is the interesting property, and it is not observable through
/// [`data_url`] without building a 4K fixture in a test.
fn within_source_budget(width: u32, height: u32) -> bool {
    u64::from(width) * u64::from(height) <= MAX_SOURCE_PIXELS
}

/// The formats this module decodes — the same five `Cargo.toml` enables.
///
/// Stated as an allowlist rather than inferred from the enabled features, for two
/// reasons. `ImageReader::with_guessed_format` recognises magic bytes for formats
/// whose feature is *off*, so without this a WebP clip would reach
/// `into_decoder` and come back as an `Unsupported` error rather than a decision;
/// and if a future change enables another decoder for an unrelated purpose,
/// putting it on the capture path should be a deliberate edit here.
fn is_supported(format: image::ImageFormat) -> bool {
    use image::ImageFormat::{Bmp, Gif, Jpeg, Png, Tiff};
    matches!(format, Png | Jpeg | Tiff | Gif | Bmp)
}

/// `image`'s own allocation ceiling, as a third line of defence behind the two
/// pixel-budget gates.
///
/// Only `max_alloc` is set. `max_image_width`/`max_image_height` are left off on
/// purpose: they are per-edge and this module's budget is an *area*, so any value
/// tight enough to matter would also refuse a legitimate 8000×2 banner that is
/// well inside [`MAX_SOURCE_PIXELS`]. The area is already checked twice below;
/// what this catches is a decoder that allocates far more than its own pixel
/// count implies.
///
/// Eight bytes per pixel, not four, so a 16-bit source can decode to its wide
/// buffer before `into_rgba8` narrows it. The crate's default is 512 MiB.
fn decoder_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_SOURCE_PIXELS * 8);
    limits
}

/// Decode `bytes` and box-average them down to fit `max_edge`.
///
/// Both halves live in one function so the decoded image — up to
/// [`MAX_SOURCE_PIXELS`] × 4 bytes of it — is borrowed rather than copied out,
/// and so the `catch_unwind` covers the decoder without the caller having to
/// remember it.
fn decode_and_downscale(bytes: &[u8], max_edge: u32) -> Option<(Vec<u8>, u32, u32)> {
    // For `dimensions()`, which is the whole reason the decoder is built
    // separately from the decode.
    use image::ImageDecoder;

    // `&[u8]` is `RefUnwindSafe`, so no `AssertUnwindSafe` is needed and this
    // stays an honest claim rather than an override.
    let caught = std::panic::catch_unwind(|| {
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes));
        reader.limits(decoder_limits());
        // The magic bytes decide, not the pasteboard's UTI: macOS declares
        // `public.tiff` for things that are not TIFF and `public.image` for
        // things that are anything, so the flavor name is only ever a hint.
        let reader = reader.with_guessed_format().ok()?;
        if !is_supported(reader.format()?) {
            return None;
        }

        // Header-only, and the second of the two area gates. The first read this
        // file's own outer header in `classify::image_dimensions`; this one asks
        // the decoder, so a container whose header disagrees with the image it
        // actually holds — a TIFF whose first directory understates its page,
        // say — cannot get a 20000×20000 frame allocated.
        let decoder = reader.into_decoder().ok()?;
        let (declared_w, declared_h) = decoder.dimensions();
        if !within_source_budget(declared_w, declared_h) {
            tracing::debug!(
                "no thumbnail for a {declared_w}×{declared_h} frame: over the pixel budget"
            );
            return None;
        }

        // The one place pixels are materialised. An animated GIF and a
        // multi-page TIFF both yield their first frame, which is the one a
        // thumbnail wants; a paletted, greyscale, CMYK or 16-bit source is
        // normalised to RGBA8 here rather than handled by `downscale`.
        let rgba = image::DynamicImage::from_decoder(decoder).ok()?.into_rgba8();
        let (source_w, source_h) = rgba.dimensions();
        // Re-checked, and `fit` recomputed from these rather than from the
        // declared pair, because a decoder is free to hand back a frame that is
        // not the size its header advertised.
        if !within_source_budget(source_w, source_h) {
            return None;
        }
        let (w, h) = fit(source_w, source_h, max_edge)?;
        let raw = rgba.as_raw();
        // A decoder that returned fewer bytes than its own dimensions promise
        // would make every index below a potential panic. Checked once here
        // instead.
        if raw.len() < (source_w as usize) * (source_h as usize) * 4 {
            return None;
        }
        Some((downscale(raw, source_w, source_h, w, h), w, h))
    });

    match caught {
        Ok(result) => result,
        Err(_) => {
            // The clip itself is unaffected: `extract_meta` simply gets no
            // thumbnail key.
            tracing::warn!("image decoding panicked; this clip gets no thumbnail");
            None
        }
    }
}

/// Target dimensions: the source, scaled so its longest edge is `max_edge`.
///
/// `None` for a degenerate image. Aspect ratio is preserved, and neither edge is
/// ever rounded down to zero — a 4000×3 banner becomes 48×1 rather than 48×0,
/// which no decoder would accept.
fn fit(width: u32, height: u32, max_edge: u32) -> Option<(u32, u32)> {
    if width == 0 || height == 0 || max_edge == 0 {
        return None;
    }
    let longest = width.max(height);
    if longest <= max_edge {
        // Already small enough. Upscaling would cost bytes and add nothing:
        // the renderer can stretch a 12×12 icon just as well as we can.
        return Some((width, height));
    }
    let scale = |edge: u32| {
        (u64::from(edge) * u64::from(max_edge) / u64::from(longest)).max(1) as u32
    };
    Some((scale(width), scale(height)))
}

/// Box-average `src` down to `dst_w` × `dst_h`.
///
/// Averaging rather than nearest-neighbour sampling because a thumbnail is
/// mostly *recognised*, not read: dropping 99% of the pixels of a screenshot of
/// text produces aliased noise, while averaging produces the grey block a user
/// recognises as a page of text. The boxes tile the source exactly — each source
/// pixel contributes to one destination pixel — so no pixel is counted twice and
/// none is skipped.
///
/// Alpha is averaged alongside the colour channels rather than composited onto a
/// background: a macOS window grab is transparent around its shadow, and
/// flattening that onto white would put a white halo on it in dark mode.
fn downscale(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(dst_w as usize * dst_h as usize * 4);
    // Non-overlapping, gap-free boxes: floor at both ends, and never empty.
    let start = |i: u32, dst: u32, src: u32| (u64::from(i) * u64::from(src) / u64::from(dst)) as u32;

    for y in 0..dst_h {
        let y0 = start(y, dst_h, src_h);
        let y1 = start(y + 1, dst_h, src_h).max(y0 + 1).min(src_h);
        for x in 0..dst_w {
            let x0 = start(x, dst_w, src_w);
            let x1 = start(x + 1, dst_w, src_w).max(x0 + 1).min(src_w);

            // A 4K source at 48 px is a 6,400-pixel box, so 4 × 6,400 × 255
            // still has three orders of magnitude of headroom in a u32.
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for sy in y0..y1 {
                let row = (sy as usize) * (src_w as usize) * 4;
                for sx in x0..x1 {
                    let at = row + (sx as usize) * 4;
                    for (channel, total) in sum.iter_mut().enumerate() {
                        *total += u32::from(src[at + channel]);
                    }
                    count += 1;
                }
            }
            for total in sum {
                out.push((total / count.max(1)) as u8);
            }
        }
    }
    out
}

/// Encode 8-bit RGBA pixels as a PNG.
///
/// Colour type 6 (RGBA) with no interlacing and the `None` row filter, in a
/// single uncompressed zlib stream — the simplest thing a conforming decoder
/// must accept. See the module header for why nothing here compresses.
fn encode_png(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut raw = Vec::with_capacity(height as usize * (1 + width as usize * 4));
    for y in 0..height as usize {
        raw.push(0); // filter type: None
        let row = y * width as usize * 4;
        raw.extend_from_slice(&rgba[row..row + width as usize * 4]);
    }

    let mut out = Vec::with_capacity(raw.len() + 128);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // bit depth, RGBA, deflate, no filter, no interlace
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib_stored(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Append one PNG chunk: big-endian length, four-byte type, payload, CRC-32 over
/// the type and payload.
fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
}

/// A zlib stream of `raw` in *stored* (uncompressed) deflate blocks.
///
/// `0x78 0x01` is the conventional header for deflate with a 32 KiB window and
/// the fastest compression level; `(0x78 << 8) | 0x01` is divisible by 31, which
/// is the check every decoder applies.
fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    const MAX_BLOCK: usize = 0xFFFF;
    let mut out = Vec::with_capacity(raw.len() + 16);
    out.extend_from_slice(&[0x78, 0x01]);

    let mut offset = 0;
    loop {
        let len = (raw.len() - offset).min(MAX_BLOCK);
        let last = offset + len >= raw.len();
        // BFINAL in bit 0, BTYPE 00 (stored) in bits 1-2, then LEN and its
        // one's complement, little-endian.
        out.push(u8::from(last));
        out.extend_from_slice(&(len as u16).to_le_bytes());
        out.extend_from_slice(&(!(len as u16)).to_le_bytes());
        out.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
        if last {
            break;
        }
    }

    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

/// CRC-32 over several slices as though they were concatenated, so a chunk's
/// type and payload can be checksummed without joining them into a third
/// buffer.
///
/// Bitwise rather than table-driven: the whole input is a few kilobytes, so the
/// table would cost more to justify than the loop costs to run.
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

/// Adler-32, the checksum a zlib stream ends with.
fn adler32(bytes: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in bytes {
        a = (a + u32::from(byte)) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

/// Wrap PNG bytes as the `data:` URL the frontend consumes.
fn to_data_url(png: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut out = String::with_capacity(DATA_URL_PREFIX.len() + png.len().div_ceil(3) * 4);
    out.push_str(DATA_URL_PREFIX);
    for group in png.chunks(3) {
        let byte = |i: usize| u32::from(group.get(i).copied().unwrap_or(0));
        let bits = (byte(0) << 16) | (byte(1) << 8) | byte(2);
        let sextet = |shift: u32| ALPHABET[((bits >> shift) & 63) as usize] as char;
        out.push(sextet(18));
        out.push(sextet(12));
        // Padding, not zero sextets: a decoder is entitled to reject either the
        // wrong length or trailing bits that were never in the input.
        out.push(if group.len() > 1 { sextet(6) } else { '=' });
        out.push(if group.len() > 2 { sextet(0) } else { '=' });
    }
    out
}

/// A real, decodable PNG of `width` × `height`, for tests in this module and in
/// [`classify`](crate::capture::classify) and
/// [`pipeline`](crate::capture::pipeline).
///
/// The fixtures those modules already have are *headers* — enough to read
/// dimensions from, and rejected by any decoder — so a thumbnail test needs
/// something a decoder will actually accept. Built with this module's own
/// encoder, which is only sound because the round-trip test verifies that
/// encoder against a real decoder rather than against itself.
///
/// The pattern is a two-axis gradient with a varying alpha, so a downscale that
/// dropped pixels, transposed axes or lost the alpha channel produces different
/// numbers rather than a plausible-looking image.
#[cfg(test)]
pub(crate) fn png_fixture(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            rgba.extend_from_slice(&[
                (x % 256) as u8,
                (y % 256) as u8,
                ((x + y) % 256) as u8,
                255 - ((x % 2) * 40) as u8,
            ]);
        }
    }
    encode_png(&rgba, width, height)
}

/// Every format this module decodes, paired with the pasteboard UTI a macOS app
/// would declare it under.
///
/// Shared with [`pipeline`](crate::capture::pipeline)'s privacy tests, which have
/// to prove that *no* format's bytes are decoded for a clip the gate refused — a
/// list that only named PNG went stale the moment TIFF was added, and this is the
/// one place that cannot.
///
/// BMP sits under `public.image` rather than `com.microsoft.bmp` because that is
/// the UTI it actually arrives under: `com.microsoft.bmp` is in neither
/// [`classify::IMAGE_UTIS`](crate::capture::classify::IMAGE_UTIS) nor the shipped
/// `clipboard.enabledPasteboardTypes`.
#[cfg(test)]
pub(crate) const DECODABLE_FORMATS: &[(&str, image::ImageFormat)] = &[
    ("public.png", image::ImageFormat::Png),
    ("public.jpeg", image::ImageFormat::Jpeg),
    ("public.tiff", image::ImageFormat::Tiff),
    ("com.compuserve.gif", image::ImageFormat::Gif),
    ("public.image", image::ImageFormat::Bmp),
];

/// A real file of `format`, holding the same two-axis gradient
/// [`png_fixture`] writes.
///
/// Encoded by the `image` crate rather than assembled by hand: a JPEG needs a DCT
/// and a Huffman coder, and a byte string no encoder produced would not prove
/// that a file *macOS could hand us* becomes a thumbnail. The cost is that the
/// format layer of these tests round-trips through one crate; the geometry, the
/// budget and the output PNG are all still judged by an independent decoder.
///
/// Alpha is fully opaque here because JPEG and 24-bit BMP cannot carry it, and a
/// fixture that differed per format would make the assertions differ too.
#[cfg(test)]
pub(crate) fn fixture(format: image::ImageFormat, width: u32, height: u32) -> Vec<u8> {
    let source = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(source)
        .write_to(&mut out, format)
        .expect("an encoder for a format this build enables");
    out.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decode with a real decoder, so every assertion about this module's output
    /// is made by something that did not produce it.
    ///
    /// Deliberately `tauri::image::Image` rather than the `image` crate this
    /// module now decodes *with*: two independent implementations accepting the
    /// hand-rolled [`encode_png`] output is a stronger claim than one, and the
    /// CRC-32s, zlib framing and Adler-32 in there are exactly the kind of thing
    /// one lenient decoder would forgive.
    fn decode(png: &[u8]) -> (Vec<u8>, u32, u32) {
        let image = tauri::image::Image::from_bytes(png).expect("a conforming PNG");
        (image.rgba().to_vec(), image.width(), image.height())
    }

    fn solid(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
        pixel.repeat(width as usize * height as usize)
    }

    /// A two-frame GIF: frame one solid red, frame two solid blue.
    ///
    /// Solid rather than a gradient so "which frame did we get" is a single
    /// channel comparison, and so GIF's 256-colour palette cannot be the thing
    /// that makes the assertion fail.
    fn animated_gif(width: u32, height: u32) -> Vec<u8> {
        let frame = |fill: image::Rgba<u8>| {
            image::Frame::from_parts(
                image::RgbaImage::from_pixel(width, height, fill),
                0,
                0,
                image::Delay::from_numer_denom_ms(100, 1),
            )
        };
        let mut out = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
            encoder
                .encode_frame(frame(image::Rgba([255, 0, 0, 255])))
                .expect("frame one");
            encoder
                .encode_frame(frame(image::Rgba([0, 0, 255, 255])))
                .expect("frame two");
        }
        out
    }

    /// A JPEG that declares four colour components, as a CMYK or YCCK file does.
    ///
    /// Built by surgery on a real three-component JPEG, because the only JPEG
    /// encoder in the tree writes RGB and Luma. The scan data is therefore
    /// inconsistent with the header it now carries — which is the point. The
    /// property under test is not "CMYK renders" but "a decoder handed a colour
    /// model and a component count it cannot reconcile returns an error", and an
    /// inconsistent file exercises that harder than a well-formed one.
    fn four_component_jpeg(width: u32, height: u32) -> Vec<u8> {
        let jpeg = fixture(image::ImageFormat::Jpeg, width, height);

        let mut out = jpeg[..2].to_vec();
        // APP14 "Adobe", transform 0 — the marker that says "these components are
        // CMYK, not YCbCr".
        out.extend_from_slice(&[0xFF, 0xEE, 0x00, 0x0E]);
        out.extend_from_slice(b"Adobe\x00\x64\x00\x00\x00\x00\x00");

        let mut i = 2;
        while i + 4 <= jpeg.len() {
            let marker = jpeg[i + 1];
            let len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
            let end = (i + 2 + len).min(jpeg.len());
            match marker {
                // SOF0: length, precision, height, width, component count, then
                // three bytes per component. Add a fourth.
                0xC0 => {
                    out.extend_from_slice(&[0xFF, 0xC0]);
                    out.extend_from_slice(&((len + 3) as u16).to_be_bytes());
                    out.extend_from_slice(&jpeg[i + 4..i + 9]); // precision, h, w
                    out.push(4); // component count
                    out.extend_from_slice(&jpeg[i + 10..end]);
                    out.extend_from_slice(&[4, 0x11, 0]); // id, sampling, quant table
                }
                // SOS: length, component count, then two bytes per component.
                0xDA => {
                    out.extend_from_slice(&[0xFF, 0xDA]);
                    out.extend_from_slice(&((len + 2) as u16).to_be_bytes());
                    out.push(4);
                    out.extend_from_slice(&jpeg[i + 5..end - 3]);
                    out.extend_from_slice(&[4, 0x00]);
                    out.extend_from_slice(&jpeg[end - 3..]); // the entropy-coded scan
                    return out;
                }
                _ => out.extend_from_slice(&jpeg[i..end]),
            }
            i = end;
        }
        out
    }

    /// A TIFF header and one directory, with no pixel data behind it.
    ///
    /// The pixel-budget gate answers from the header alone, so the fixture that
    /// proves it has to be a file whose pixels do not exist: if anything
    /// downstream tried to decode this, the test would allocate 1.6 GB instead of
    /// passing.
    fn tiff_header_only(width: u32, height: u32) -> Vec<u8> {
        let mut out = b"II\x2A\x00".to_vec();
        out.extend_from_slice(&8u32.to_le_bytes()); // the directory starts here
        out.extend_from_slice(&2u16.to_le_bytes()); // two entries
        for (tag, value) in [(0x0100u16, width), (0x0101, height)] {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&4u16.to_le_bytes()); // type LONG
            out.extend_from_slice(&1u32.to_le_bytes()); // one value
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&0u32.to_le_bytes()); // no second directory
        out
    }

    /// A BMP file header and BITMAPINFOHEADER, with no pixel data behind it.
    fn bmp_header_only(width: u32, height: u32) -> Vec<u8> {
        let mut out = b"BM".to_vec();
        out.extend_from_slice(&54u32.to_le_bytes()); // file size, as if empty
        out.extend_from_slice(&0u32.to_le_bytes()); // two reserved u16s
        out.extend_from_slice(&54u32.to_le_bytes()); // pixel data offset
        out.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&24u16.to_le_bytes()); // bits per pixel
        out.resize(54, 0); // compression through to the palette counts
        out
    }

    // ── the encoder, checked by a decoder rather than by inspection ───────

    #[test]
    fn an_encoded_png_is_read_back_pixel_for_pixel_by_a_real_decoder() {
        // The CRC-32s, the zlib framing and the Adler-32 are all hand-written
        // here, and every one of them is a silent failure: a decoder rejects
        // the image and the user sees a blank mark with nothing in the log. The
        // only proof that they are right is a decoder accepting the result.
        let rgba: Vec<u8> = (0..4 * 4)
            .flat_map(|i| [i as u8, 255 - i as u8, (i * 7) as u8, (i * 16) as u8])
            .collect();

        let (back, w, h) = decode(&encode_png(&rgba, 4, 4));

        assert_eq!((w, h), (4, 4));
        assert_eq!(back, rgba, "the round trip changed the pixels");
    }

    #[test]
    fn transparency_survives_the_round_trip() {
        // A macOS window grab is transparent around its drop shadow. Losing
        // alpha would put a black or white box behind every window screenshot.
        let rgba = vec![10, 20, 30, 0, 40, 50, 60, 128, 70, 80, 90, 255, 1, 2, 3, 4];

        let (back, _, _) = decode(&encode_png(&rgba, 2, 2));

        assert_eq!(back, rgba);
    }

    #[test]
    fn a_png_wide_enough_to_need_several_stored_blocks_still_decodes() {
        // A stored deflate block holds 65,535 bytes. Anything larger needs a
        // second block, and only the last may set BFINAL — get that wrong and
        // the failure appears only for large images.
        let width = 300;
        let height = 200;
        assert!(height * (1 + width * 4) > 0xFFFF, "not actually multi-block");

        let (back, w, h) = decode(&encode_png(
            &solid(width as u32, height as u32, [9, 8, 7, 6]),
            width as u32,
            height as u32,
        ));

        assert_eq!((w, h), (width as u32, height as u32));
        assert_eq!(back.len(), (width * height * 4) as usize);
        assert_eq!(&back[..4], &[9, 8, 7, 6]);
    }

    // ── every format macOS puts on a pasteboard ──────────────────────────

    #[test]
    fn every_enabled_format_becomes_a_thumbnail() {
        // The reported bug in one test: "for images, i don't see a thumbnail of
        // them". The cause was a PNG-only decoder against a pasteboard that
        // declares `public.tiff` first, so TIFF here is the fix and the rest are
        // the formats that came with it.
        for (_uti, format) in DECODABLE_FORMATS {
            let source = fixture(*format, 400, 200);

            let url = data_url(&source)
                .unwrap_or_else(|| panic!("{format:?} must produce a thumbnail"));
            let (rgba, w, h) = decode(&from_base64(&url[DATA_URL_PREFIX.len()..]));

            assert_eq!((w, h), (MAX_EDGE_PX, MAX_EDGE_PX / 2), "{format:?} geometry");
            assert!(url.len() <= MAX_DATA_URL_BYTES, "{format:?} over the byte budget");
            // Not a blank or transposed image: the fixture's red channel climbs
            // with x and its green with y, and a lossy format only blurs that.
            let at = |x: usize, y: usize| {
                let i = (y * w as usize + x) * 4;
                (rgba[i], rgba[i + 1])
            };
            assert!(at(w as usize - 1, 0).0 > at(0, 0).0, "{format:?}: red must climb with x");
            assert!(at(0, h as usize - 1).1 > at(0, 0).1, "{format:?}: green must climb with y");
        }
    }

    #[test]
    fn the_thumbnail_is_the_same_size_whatever_the_source_format_was() {
        // The byte budget is what makes this module safe to run on every row of
        // every query, and it is a property of the *output* encoder. A JPEG
        // source must not cost more `meta_json` than a PNG one — if it did, the
        // `const` assertion tying MAX_EDGE_PX to MAX_DATA_URL_BYTES would be
        // guarding one format and missing four.
        // A square source, so every format lands on a 48×48 output — the largest
        // MAX_EDGE_PX admits. A stored deflate stream's length depends only on
        // the pixel count, so this is an equality rather than a bound, and
        // `worst_case_data_url_len` is exactly tight rather than conservative.
        let predicted = worst_case_data_url_len(MAX_EDGE_PX);
        assert_eq!(predicted, 12_466, "the worst-case formula changed");

        for (_uti, format) in DECODABLE_FORMATS {
            let url = data_url(&fixture(*format, MAX_EDGE_PX * 4, MAX_EDGE_PX * 4))
                .unwrap_or_else(|| panic!("{format:?} must produce a thumbnail"));

            assert_eq!(
                url.len(),
                predicted,
                "a {format:?} source produced a different number of bytes from a PNG one"
            );
        }
    }

    #[test]
    fn an_animated_gif_yields_its_first_frame() {
        // A GIF can hold hundreds of frames. Decoding all of them would put an
        // unbounded amount of work on the poller's task for a 48-pixel image, and
        // the first frame is the one a user recognises anyway.
        let (rgba, w, h) = decode_thumbnail(&animated_gif(32, 32));

        assert_eq!((w, h), (32, 32), "a 32px GIF is not upscaled");
        // Frame one is red, frame two is blue. Averaging the two would land in
        // the middle and fail both assertions.
        assert!(rgba[0] > 200, "the red frame was not the one decoded: {:?}", &rgba[..4]);
        assert!(rgba[2] < 60, "the blue frame bled into the thumbnail");
        assert_eq!(rgba.len(), (w * h * 4) as usize);
    }

    #[test]
    fn a_16_bit_source_is_narrowed_rather_than_refused() {
        // macOS produces 16-bit PNGs from HDR screen grabs. `into_rgba8` narrows
        // them; the reason it is worth a test is `decoder_limits`, which budgets
        // eight bytes per pixel precisely so a wide buffer is not refused.
        let source = image::DynamicImage::ImageRgba16(image::ImageBuffer::from_fn(
            80,
            40,
            |x, y| image::Rgba([x as u16 * 800, y as u16 * 1600, 0, u16::MAX]),
        ));
        let mut png = std::io::Cursor::new(Vec::new());
        source.write_to(&mut png, image::ImageFormat::Png).unwrap();

        let (rgba, w, h) = decode_thumbnail(&png.into_inner());

        assert_eq!((w, h), (MAX_EDGE_PX, MAX_EDGE_PX / 2));
        assert!(rgba[3] > 250, "a fully opaque source lost its alpha");
    }

    #[test]
    fn a_jpeg_declaring_a_colour_model_this_build_cannot_convert_fails_soft() {
        // Adobe apps and scanners put CMYK and YCCK JPEGs on the pasteboard. What
        // must hold is not that they render — the tree has no CMYK conversion —
        // but that a decoder handed four components with three components' worth
        // of tables answers with an error. A panic here would cost the clip, and
        // an unbounded loop would stall the poller.
        let cmyk = four_component_jpeg(64, 64);
        // The fixture is byte surgery, so it is worth proving it produced the
        // thing under test rather than a JPEG that merely failed to parse.
        assert_eq!(&cmyk[..2], &[0xFF, 0xD8], "still a JPEG");
        assert!(
            cmyk.windows(5).any(|w| w == b"Adobe"),
            "the APP14 marker that declares CMYK is missing"
        );
        let sof = cmyk
            .windows(2)
            .position(|w| w == [0xFF, 0xC0])
            .expect("an SOF0");
        assert_eq!(cmyk[sof + 9], 4, "the frame header must declare 4 components");
        let sos = cmyk
            .windows(2)
            .position(|w| w == [0xFF, 0xDA])
            .expect("an SOS");
        assert_eq!(cmyk[sos + 4], 4, "the scan header must declare 4 components");

        match data_url(&cmyk) {
            None => {}
            Some(url) => {
                // If a future zune-jpeg does convert it, the result must still be
                // a real, bounded PNG rather than whatever was in the buffer.
                assert!(url.len() <= MAX_DATA_URL_BYTES);
                decode(&from_base64(&url[DATA_URL_PREFIX.len()..]));
            }
        }
    }

    #[test]
    fn every_truncation_of_every_format_is_either_refused_or_a_valid_thumbnail() {
        // The generalisation of the PNG truncation sweep below to the four
        // formats added with the `image` crate. A clipboard is fed by every app
        // on the machine, so a half-written file is an ordinary Tuesday: what
        // must hold for all of these prefixes is that nothing panics, nothing
        // hangs and nothing escapes the byte budget.
        for (_uti, format) in DECODABLE_FORMATS {
            let file = fixture(*format, 24, 16);
            let (mut sampled, mut produced) = (0, 0);
            // Every prefix for a short file; a stride for the longer ones, so a
            // BMP's 1.5 KB does not turn into 1,500 decodes per format.
            let stride = (file.len() / 400).max(1);
            for len in (0..file.len()).step_by(stride) {
                sampled += 1;
                if let Some(url) = data_url(&file[..len]) {
                    produced += 1;
                    assert!(url.starts_with(DATA_URL_PREFIX), "{format:?} at {len} bytes");
                    assert!(
                        url.len() <= MAX_DATA_URL_BYTES,
                        "{format:?} truncated to {len} bytes produced {} bytes",
                        url.len()
                    );
                    // And it is a real image rather than a buffer of whatever was
                    // in memory: the decoder is the judge.
                    let (_, w, h) = decode(&from_base64(&url[DATA_URL_PREFIX.len()..]));
                    assert_eq!((w, h), (24, 16), "{format:?} at {len} bytes");
                }
            }
            // A control: the whole file is in the sweep, so if the format stopped
            // decoding entirely the loop would pass while the feature was dead.
            assert!(
                data_url(&file).is_some(),
                "{format:?} does not decode at all, so the sweep proved nothing"
            );
            // And the other way round: a decoder that answered for most prefixes
            // would be inventing pixels, not decoding them. Half is generous —
            // BMP is the loosest, because its pixel data is uncompressed and a
            // truncated run is indistinguishable from a short one.
            assert!(
                produced * 2 <= sampled,
                "{format:?}: {produced} of {sampled} truncations decoded — \
                 the decoder is guessing"
            );
        }
    }

    #[test]
    fn a_header_declaring_an_enormous_image_is_refused_in_every_format() {
        // The property that keeps a decoder bomb cheap. Each fixture below is a
        // *header* claiming 20000×20000 — 400 megapixels, 1.6 GB as RGBA — with
        // no pixel data behind it. A pipeline that decoded first and checked the
        // budget afterwards would have to allocate that to fail this test.
        let mut png = png_fixture(1, 1);
        png[16..20].copy_from_slice(&20_000u32.to_be_bytes());
        png[20..24].copy_from_slice(&20_000u32.to_be_bytes());

        let mut gif = fixture(image::ImageFormat::Gif, 4, 4);
        gif[6..8].copy_from_slice(&40_000u16.to_le_bytes());
        gif[8..10].copy_from_slice(&40_000u16.to_le_bytes());

        let mut jpeg = fixture(image::ImageFormat::Jpeg, 4, 4);
        let sof = jpeg
            .windows(2)
            .position(|w| w == [0xFF, 0xC0])
            .expect("a baseline JPEG has an SOF0");
        jpeg[sof + 5..sof + 7].copy_from_slice(&20_000u16.to_be_bytes());
        jpeg[sof + 7..sof + 9].copy_from_slice(&20_000u16.to_be_bytes());

        for (name, bomb) in [
            ("PNG", png),
            ("GIF", gif),
            ("JPEG", jpeg),
            ("TIFF", tiff_header_only(20_000, 20_000)),
            ("BMP", bmp_header_only(20_000, 20_000)),
        ] {
            // The gate is `image_dimensions`, so the size must be *readable* —
            // a fixture that merely failed to parse would pass this test for the
            // wrong reason and leave the budget untested.
            assert_eq!(
                crate::capture::classify::image_dimensions("", &bomb).map(|(w, _)| w >= 20_000),
                Some(true),
                "{name}: the fixture's declared size is not even readable"
            );
            assert!(data_url(&bomb).is_none(), "{name} was not refused");
        }
    }

    #[test]
    fn the_decoder_is_given_an_allocation_ceiling_of_its_own() {
        // Third line of defence, behind the header gate and the decoder's own
        // `dimensions()`. Asserted on the value rather than through `data_url`
        // because provoking it would mean building a fixture larger than the
        // pixel budget, which is 33 MB of test allocation for a property the two
        // area gates already cover.
        let limits = decoder_limits();

        assert_eq!(limits.max_alloc, Some(MAX_SOURCE_PIXELS * 8));
        assert!(
            limits.max_alloc < image::Limits::default().max_alloc,
            "the crate's 512 MiB default was not tightened"
        );
        // Left unset on purpose: a per-edge cap cannot express an area budget,
        // and any value tight enough to matter would refuse a legitimate
        // 8000×2 banner well inside MAX_SOURCE_PIXELS.
        assert_eq!(limits.max_image_width, None);
        assert_eq!(limits.max_image_height, None);
        assert!(within_source_budget(8000, 2), "the banner this protects");
    }

    // ── the size budget ──────────────────────────────────────────────────

    #[test]
    fn the_worst_case_thumbnail_fits_the_stated_byte_budget() {
        // The reason this module exists at all is that `meta_json` is in every
        // row of every query and is not counted by `clipboard.maxTotalBytes`.
        // A square source is the worst case: any other aspect ratio produces
        // fewer than MAX_EDGE_PX² pixels.
        let source = png_fixture(MAX_EDGE_PX * 10, MAX_EDGE_PX * 10);

        let url = data_url(&source).expect("a decodable PNG must get a thumbnail");

        let predicted = worst_case_data_url_len(MAX_EDGE_PX);
        assert!(
            url.len() <= predicted,
            "a {}-byte thumbnail exceeds the {predicted}-byte worst case the \
             const assertion is based on",
            url.len()
        );
        assert!(
            url.len() <= MAX_DATA_URL_BYTES,
            "{} bytes is over the {MAX_DATA_URL_BYTES}-byte budget",
            url.len()
        );
        // Named so a regression reads as a number rather than a boolean: 999
        // image clips at this size cost ~12 MB of meta_json.
        assert!(
            url.len() < 13_000,
            "the worst-case thumbnail grew to {} bytes",
            url.len()
        );
    }

    #[test]
    fn a_thumbnail_is_scaled_to_the_max_edge_and_keeps_its_aspect_ratio() {
        let (_, w, h) = decode_thumbnail(&png_fixture(400, 200));

        assert_eq!(w, MAX_EDGE_PX);
        assert_eq!(h, MAX_EDGE_PX / 2);
    }

    #[test]
    fn an_image_already_smaller_than_the_max_edge_is_not_upscaled() {
        // Upscaling costs bytes in every row and adds no information — the
        // renderer can stretch a 12×12 icon just as well.
        let (_, w, h) = decode_thumbnail(&png_fixture(12, 9));

        assert_eq!((w, h), (12, 9));
    }

    #[test]
    fn an_extremely_wide_image_keeps_at_least_one_pixel_of_height() {
        // 2000 × 3 scales to 48 × 0.07. A zero-height image is one no decoder
        // accepts, so the whole thumbnail would vanish for a legitimate clip.
        let (_, w, h) = decode_thumbnail(&png_fixture(2000, 3));

        assert_eq!(w, MAX_EDGE_PX);
        assert_eq!(h, 1);
    }

    #[test]
    fn an_image_over_the_source_pixel_budget_gets_no_thumbnail_and_is_not_decoded() {
        // Only the 24-byte header is real here. A pipeline that decoded first
        // and checked the budget afterwards would have to allocate 1.6 GB to
        // fail this test, which is the point: the gate is before the decode.
        let mut header_only = png_fixture(1, 1);
        header_only[16..20].copy_from_slice(&20_000u32.to_be_bytes());
        header_only[20..24].copy_from_slice(&20_000u32.to_be_bytes());

        assert!(data_url(&header_only).is_none());
    }

    #[test]
    fn the_source_budget_admits_the_screenshots_people_actually_take() {
        // The complement of the test above, and the place the trade-off is
        // written down: a cap tight enough to bound memory must still cover the
        // clip this feature exists for, which is a screenshot. Asserted on the
        // predicate rather than through `data_url` because proving it that way
        // would mean building a 33 MB fixture inside a unit test.
        // The case that made the cap wrong, and the reason this test now leads with
        // it: the user reported "image did not paste", and the log said
        // `no thumbnail for a 6016×3384 image: over the pixel budget` — four times.
        // Every screenshot they took drew a row with no picture on it. A 4K cap
        // "covers every built-in Mac display" and still misses the single most
        // common large clip there is.
        assert!(
            within_source_budget(6016, 3384),
            "a full-screen grab of a Studio Display / Pro Display XDR"
        );
        assert!(within_source_budget(5120, 2880), "a 5K iMac full-screen grab");
        assert!(within_source_budget(3840, 2160), "a 4K frame");
        assert!(
            within_source_budget(3024, 1964),
            "a 2× grab of a 1512×982 built-in display"
        );
        assert!(within_source_budget(2560, 1440), "a 2× grab of a 1280×720 window");

        // Deliberately over: an 8K frame stores, pastes and searches, and simply has
        // no mark. 33 MP would be a 133 MB peak allocation on the poller's task for
        // a 48-pixel image.
        assert!(!within_source_budget(7680, 4320));
        assert!(!within_source_budget(20_000, 20_000));
    }

    // ── malformed input fails soft ───────────────────────────────────────

    #[test]
    fn every_truncation_of_a_png_is_either_refused_or_a_valid_thumbnail() {
        // Any application can put anything on the pasteboard, so these bytes
        // are attacker-influenced, and a crash here would cost the *clip* —
        // the user pressed ⌘C and would get nothing.
        //
        // The property is deliberately not "a truncated image is refused":
        // a real decoder accepts an image whose pixel data is complete but
        // whose trailing IEND chunk is missing, and a thumbnail of a picture we
        // could fully decode is a correct answer. What must hold for all 1,688
        // truncations is that nothing panics and nothing escapes the budget.
        let png = png_fixture(20, 20);

        let mut produced = 0;
        for len in 0..png.len() {
            if let Some(url) = data_url(&png[..len]) {
                produced += 1;
                assert!(url.starts_with(DATA_URL_PREFIX), "malformed URL at {len} bytes");
                assert!(
                    url.len() <= MAX_DATA_URL_BYTES,
                    "a PNG truncated to {len} bytes produced {} bytes",
                    url.len()
                );
                // And it is a real image, not a buffer of whatever was in
                // memory: the decoder is the judge.
                let (_, w, h) = decode(&from_base64(&url[DATA_URL_PREFIX.len()..]));
                assert_eq!((w, h), (20, 20), "wrong dimensions at {len} bytes");
            }
        }
        // A control: if the header check started refusing everything, the loop
        // above would pass while the feature was dead.
        assert!(produced > 0, "not one truncation decoded, so nothing was exercised");
        assert!(
            produced < png.len() / 2,
            "{produced} of {} truncations decoded — the decoder is guessing",
            png.len()
        );
    }

    #[test]
    fn junk_and_headers_without_an_image_behind_them_yield_no_thumbnail() {
        // The headers the *dimension* parse accepts are not files: they carry a
        // plausible size and no pixels. Every one must be refused by the decoder
        // rather than turned into a thumbnail of uninitialised memory.
        let jpeg = [0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0, 64, 0, 64, 3, 1, 0x22, 0];
        let gif = b"GIF89a\x40\x00\x40\x00\x70\x00\x00".to_vec();

        assert!(data_url(&jpeg).is_none());
        assert!(data_url(&gif).is_none());
        assert!(data_url(&tiff_header_only(64, 64)).is_none());
        assert!(data_url(&bmp_header_only(64, 64)).is_none());
        assert!(data_url(b"not an image at all").is_none());
        assert!(data_url(&[]).is_none());
    }

    #[test]
    fn a_format_this_build_does_not_enable_is_refused_before_a_decoder_exists() {
        // WebP and HEIC are the two a browser or a modern iPhone puts on a
        // pasteboard, and neither has a decoder in the tree. `is_supported` is
        // what makes that a decision rather than an `Unsupported` error deep
        // inside the crate — and `image_dimensions` refuses them one step
        // earlier still, which is why these cost four magic bytes.
        let webp = b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec();
        let heic = b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00heicmif1".to_vec();

        assert!(data_url(&webp).is_none());
        assert!(data_url(&heic).is_none());
        assert!(!is_supported(image::ImageFormat::WebP));
        assert!(!is_supported(image::ImageFormat::Avif));
        for (_uti, format) in DECODABLE_FORMATS {
            assert!(is_supported(*format), "{format:?} must be decodable");
        }
    }

    #[test]
    fn a_png_whose_pixel_data_is_corrupt_yields_no_thumbnail() {
        let mut png = png_fixture(16, 16);
        let len = png.len();
        // Flip the middle of the IDAT payload. The Adler-32 no longer matches,
        // so a conforming decoder refuses it.
        png[len / 2] ^= 0xFF;

        assert!(data_url(&png).is_none());
    }

    // ── the downscale ────────────────────────────────────────────────────

    #[test]
    fn downscaling_averages_the_box_rather_than_sampling_one_pixel() {
        // Nearest-neighbour would return 10 here. A screenshot of text
        // downsampled by sampling is aliased noise; averaged, it is the grey
        // block a user recognises.
        let src = [
            10, 10, 10, 255, 20, 20, 20, 255, //
            30, 30, 30, 255, 40, 40, 40, 255,
        ];

        assert_eq!(downscale(&src, 2, 2, 1, 1), vec![25, 25, 25, 255]);
    }

    #[test]
    fn downscaling_tiles_the_source_so_no_pixel_is_counted_twice_or_skipped() {
        // 4 × 1 to 2 × 1: the left output must average only the left pair.
        let src = [0, 0, 0, 255, 100, 100, 100, 255, 200, 200, 200, 255, 255, 255, 255, 255];

        let out = downscale(&src, 4, 1, 2, 1);

        assert_eq!(out[0], 50, "left half averaged the wrong pixels");
        assert_eq!(out[4], 227, "right half averaged the wrong pixels");
    }

    #[test]
    fn downscaling_preserves_orientation() {
        // A transposed loop produces a plausible image that is wrong, which no
        // size or length assertion would catch.
        let (rgba, w, h) = decode_thumbnail(&png_fixture(96, 48));

        assert_eq!((w, h), (MAX_EDGE_PX, MAX_EDGE_PX / 2));
        // The fixture's red channel climbs with x and its green with y.
        let at = |x: usize, y: usize| {
            let i = (y * w as usize + x) * 4;
            (rgba[i], rgba[i + 1])
        };
        assert!(at(w as usize - 1, 0).0 > at(0, 0).0, "red must climb with x");
        assert!(at(0, h as usize - 1).1 > at(0, 0).1, "green must climb with y");
    }

    #[test]
    fn fitting_refuses_a_degenerate_image_instead_of_dividing_by_zero() {
        assert_eq!(fit(0, 10, 48), None);
        assert_eq!(fit(10, 0, 48), None);
        assert_eq!(fit(10, 10, 0), None);
        assert_eq!(fit(10, 10, 48), Some((10, 10)));
    }

    // ── the base64 and the checksums ─────────────────────────────────────

    #[test]
    fn base64_padding_matches_the_known_encodings() {
        // The three residue classes, from RFC 4648's own examples. A wrong pad
        // makes the browser silently render nothing.
        assert_eq!(to_data_url(b"Man"), format!("{DATA_URL_PREFIX}TWFu"));
        assert_eq!(to_data_url(b"Ma"), format!("{DATA_URL_PREFIX}TWE="));
        assert_eq!(to_data_url(b"M"), format!("{DATA_URL_PREFIX}TQ=="));
        assert_eq!(to_data_url(b""), DATA_URL_PREFIX);
    }

    #[test]
    fn the_checksums_match_their_published_values_for_a_known_input() {
        // Independent vectors, so an error in the encoder cannot be
        // self-consistent with an error in the test fixture.
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
        assert_eq!(crc32(&[b"1234", b"56789"]), 0xCBF4_3926, "splitting changed it");
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        assert_eq!(adler32(b""), 1);
    }

    #[test]
    fn the_produced_url_is_the_prefix_the_frontend_requires() {
        // `format.ts`'s `thumbnailSrc` rejects anything that does not begin
        // `data:image/`, so this string is a contract with the renderer.
        let url = data_url(&png_fixture(60, 60)).unwrap();

        assert!(url.starts_with("data:image/"));
        assert!(url.starts_with(DATA_URL_PREFIX));
        // Padding, if any, only ever ends the string.
        assert!(!url.trim_end_matches('=').contains('='));
    }

    /// A thumbnail, decoded back to pixels. Every geometric assertion goes
    /// through a real decoder rather than trusting the encoder's own idea of
    /// what it wrote.
    fn decode_thumbnail(source: &[u8]) -> (Vec<u8>, u32, u32) {
        let url = data_url(source).expect("a decodable PNG must get a thumbnail");
        let base64 = &url[DATA_URL_PREFIX.len()..];
        decode(&from_base64(base64))
    }

    /// Decode base64. Only exists so the tests can read back what
    /// [`to_data_url`] wrote; deliberately strict, because a lenient decoder
    /// here would hide exactly the padding bugs the tests above look for.
    fn from_base64(s: &str) -> Vec<u8> {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        assert_eq!(s.len() % 4, 0, "base64 length must be a multiple of 4");

        let mut out = Vec::with_capacity(s.len() / 4 * 3);
        for group in s.as_bytes().chunks(4) {
            let mut bits = 0u32;
            let mut bytes = 3;
            for (i, &c) in group.iter().enumerate() {
                if c == b'=' {
                    // `min`, not assignment: "TQ==" pads twice and must still
                    // decode to one byte.
                    bytes = bytes.min(i - 1);
                    continue;
                }
                let value = ALPHABET
                    .iter()
                    .position(|a| *a == c)
                    .expect("a base64 character");
                bits |= (value as u32) << (18 - 6 * i);
            }
            for shift in [16, 8, 0].into_iter().take(bytes) {
                out.push((bits >> shift) as u8);
            }
        }
        out
    }
}
