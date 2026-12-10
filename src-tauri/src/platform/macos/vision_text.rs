//! Apple Vision's text recognition **with each line's place in the image** — the
//! `actions::structure::image::TextRecognizer` that "Copy table from image" rebuilds tables with.
//!
//! Over the same request as recall's `MacRecognizer` (`vision::read_lines`), which answers the
//! text alone for search; a table is nothing *but* where its lines sat, so this keeps each
//! line's `boundingBox`. Differences from recall's, both on purpose:
//!
//! - **Language correction is off.** It "fixes" what a table is full of — codes, IDs, part
//!   numbers, `0/1` — towards dictionary words.
//! - **Rectangles are converted to pixels, top-left origin.** Vision's `boundingBox` is
//!   normalised to 0…1 per axis with a bottom-left origin, and the rebuild compares horizontal
//!   gaps with the vertical line height, so both axes must share a unit
//!   (`structure::image::from_normalized`). The image's pixel size comes from its header
//!   (`structure::image::image_pixel_size`), read before Vision is asked.
//!
//! **Uncompiled on the Linux builder** — this directory is macOS-only. The Vision calls are
//! `vision.rs`'s, and its header names what they were checked against.

use crate::actions::structure::image::{from_normalized, image_pixel_size, RecognizedLine, TextRecognizer};
use crate::platform::{PlatformError, Result};
use super::vision::read_lines;

/// Vision's recogniser, for tables. `lib.rs` hands it to `ipc::commands::structure_deps`, which
/// is what registers `structure.fromImage`.
pub struct MacTextRecognizer;

impl TextRecognizer for MacTextRecognizer {
    fn recognize(&self, png: &[u8]) -> Result<Vec<RecognizedLine>> {
        // Before Vision: without the size there is no way to put its rectangles in pixels, and
        // bytes that are not an image are refused here rather than inside the framework.
        let (width, height) = image_pixel_size(png)
            .ok_or_else(|| PlatformError::Failed("that clip's picture is in a format Dibs cannot read".to_owned()))?;

        // Without language correction — see the module comment.
        let lines = read_lines(png, false).map_err(PlatformError::Failed)?;
        Ok(lines
            .into_iter()
            .map(|line| RecognizedLine {
                text: line.text,
                bounds: from_normalized(line.x, line.y, line.width, line.height, width, height),
                confidence: line.confidence,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::structure::image::reconstruct;

    /// A white PNG — enough to prove the plumbing without shipping a screenshot.
    fn blank_png(width: u32, height: u32) -> Vec<u8> {
        let picture = ::image::RgbaImage::from_pixel(width, height, ::image::Rgba([255, 255, 255, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut out, ::image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// On a Mac only: a blank picture has no lines, bytes that are not an image are refused
    /// with a message, and nothing crashes.
    #[test]
    fn a_blank_image_has_no_lines_and_garbage_is_refused() {
        let lines = MacTextRecognizer.recognize(&blank_png(64, 32)).unwrap();
        assert!(lines.is_empty());
        assert!(reconstruct(&lines).is_none());
        assert!(MacTextRecognizer.recognize(b"not an image").is_err());
    }
}
