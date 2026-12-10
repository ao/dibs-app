//! Apple Vision's text recognition — `VNRecognizeTextRequest` — and the two readers built on it:
//! [`MacRecognizer`], behind `recall::ocr::Recognizer` (an image clip's text, for search), and
//! `vision_text::MacTextRecognizer`, behind `actions::structure::image::TextRecognizer` (each
//! line with its place, for a table in a screenshot).
//!
//! Both go through [`read_lines`], one request with one set of options, so the two cannot drift
//! in how Vision is asked. What differs is chosen per call:
//!
//! - **Language correction**: on for search, where a misread word is worse than a "corrected"
//!   one; off for tables, where it "fixes" codes, IDs and part numbers towards dictionary words —
//!   and off for the text a user takes out of a picture (`MacRecognizer::recognize_exact`, behind
//!   "Copy text from image" and its note), for the same reason.
//! - **What is kept**: search joins the text; tables keep each line's `boundingBox`.
//!
//! The accurate level and automatic language detection (macOS 13, Dibs's minimum) for both:
//! each is a pass over an image the user already copied, so accuracy is worth the time. Runs off
//! the main thread — the recall worker's, or the blocking pool for a table verb — and each call
//! drains its own autorelease pool, because neither thread has a run loop to drain one.
//!
//! **Uncompiled on the Linux builder** — this directory is macOS-only. Checked line by line
//! against `objc2-vision` 0.3.2's generated `VNRequestHandler.rs` (`initWithData_options`,
//! `performRequests_error`), `VNRecognizeTextRequest.rs` (`new`, `setRecognitionLevel`,
//! `setUsesLanguageCorrection`, `setAutomaticallyDetectsLanguage`, `results`) and
//! `VNObservation.rs` (`topCandidates`, `VNRecognizedText::string` and `::confidence` — the
//! latter behind `VNTypes` — and `VNDetectedObjectObservation::boundingBox`, an `unsafe fn`
//! behind the `objc2-core-foundation` feature that returns a `CGRect`).

use crate::recall::ocr::Recognizer;
use objc2::rc::autoreleasepool;
use objc2::AllocAnyThread;
use objc2_foundation::{NSArray, NSData, NSDictionary};
use objc2_vision::{VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel};

/// One line Vision read: its best candidate's text and confidence, and where it sat — Vision's
/// own `boundingBox`, normalised to 0…1 per axis with its origin at the image's bottom-left.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VisionLine {
    pub text: String,
    pub confidence: f32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Every non-blank line Vision reads in `image` (PNG, JPEG, TIFF, HEIC or GIF bytes), in the
/// order Vision gives them. `Err` is a sentence: Vision refused the request.
pub(crate) fn read_lines(image: &[u8], language_correction: bool) -> Result<Vec<VisionLine>, String> {
    autoreleasepool(|_| {
        let data = NSData::with_bytes(image);
        let options = NSDictionary::new();
        let handler = VNImageRequestHandler::initWithData_options(VNImageRequestHandler::alloc(), &data, &options);

        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        request.setUsesLanguageCorrection(language_correction);
        request.setAutomaticallyDetectsLanguage(true);

        let as_request: &VNRequest = &request;
        let requests = NSArray::from_slice(&[as_request]);
        handler
            .performRequests_error(&requests)
            .map_err(|e| format!("Vision could not read the image: {}", e.localizedDescription()))?;

        let Some(results) = request.results() else {
            return Ok(Vec::new());
        };
        let mut lines = Vec::new();
        for observation in results.iter() {
            let Some(best) = observation.topCandidates(1).firstObject() else {
                continue;
            };
            let text = best.string().to_string();
            if text.trim().is_empty() {
                continue;
            }
            // SAFETY: `boundingBox` is a plain property read on an observation Vision has just
            // produced and still owns through `results`; it is `unsafe` in the bindings only
            // because the generator cannot prove the object is fully initialised.
            let rect = unsafe { observation.boundingBox() };
            lines.push(VisionLine {
                text,
                confidence: best.confidence(),
                x: rect.origin.x,
                y: rect.origin.y,
                width: rect.size.width,
                height: rect.size.height,
            });
        }
        Ok(lines)
    })
}

/// Vision's reader: the text alone, one line per recognised line — with language correction for
/// search, without it for the text a user takes out of a picture.
pub struct MacRecognizer;

/// The lines' text, one a line, or `None` for none.
fn joined(lines: Vec<VisionLine>) -> Option<String> {
    (!lines.is_empty()).then(|| lines.into_iter().map(|line| line.text).collect::<Vec<_>>().join("\n"))
}

impl Recognizer for MacRecognizer {
    fn recognize(&self, image: &[u8]) -> Result<Option<String>, String> {
        Ok(joined(read_lines(image, true)?))
    }

    fn recognize_exact(&self, image: &[u8]) -> Result<Option<String>, String> {
        Ok(joined(read_lines(image, false)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_png(width: u32, height: u32) -> Vec<u8> {
        let picture = image::RgbaImage::from_pixel(width, height, image::Rgba([255, 255, 255, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// On a Mac only: a picture with no text in it reads as none, and bytes that are not an
    /// image do not crash the worker.
    #[test]
    fn a_blank_image_has_no_text_and_garbage_does_not_crash() {
        assert_eq!(MacRecognizer.recognize(&blank_png(64, 32)).unwrap(), None);
        let _ = MacRecognizer.recognize(b"not an image");
    }

    /// Five-by-seven capitals, one row of dots a string, for [`rendered_png`]: no font is needed,
    /// so the picture is the same on every Mac.
    fn glyph(letter: char) -> [&'static str; 7] {
        match letter {
            'H' => ["#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#"],
            'E' => ["#####", "#....", "#....", "####.", "#....", "#....", "#####"],
            'L' => ["#....", "#....", "#....", "#....", "#....", "#....", "#####"],
            'O' => [".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###."],
            'W' => ["#...#", "#...#", "#...#", "#.#.#", "#.#.#", "#.#.#", ".#.#."],
            'R' => ["####.", "#...#", "#...#", "####.", "#.#..", "#..#.", "#...#"],
            'D' => ["####.", "#...#", "#...#", "#...#", "#...#", "#...#", "####."],
            'A' => [".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#"],
            'B' => ["####.", "#...#", "#...#", "####.", "#...#", "#...#", "####."],
            'C' => [".###.", "#...#", "#....", "#....", "#....", "#...#", ".###."],
            '1' => ["..#..", ".##..", "..#..", "..#..", "..#..", "..#..", ".###."],
            '2' => [".###.", "#...#", "....#", "...#.", "..#..", ".#...", "#####"],
            '3' => [".###.", "#...#", "....#", "..##.", "....#", "#...#", ".###."],
            '4' => ["...#.", "..##.", ".#.#.", "#..#.", "#####", "...#.", "...#."],
            _ => [".....", ".....", ".....", ".....", ".....", ".....", "....."],
        }
    }

    /// `words` drawn black on white, each dot `dot` pixels square, as a PNG.
    fn rendered_png(words: &str, dot: u32) -> Vec<u8> {
        let advance = 6; // five dots and a gap
        let (margin, width) = (dot * 4, dot * advance * words.chars().count() as u32);
        let mut picture = image::RgbaImage::from_pixel(width + 2 * margin, dot * 7 + 2 * margin, image::Rgba([255, 255, 255, 255]));
        for (n, letter) in words.chars().enumerate() {
            for (row, dots) in glyph(letter).iter().enumerate() {
                for (column, on) in dots.chars().enumerate() {
                    if on != '#' {
                        continue;
                    }
                    let (x0, y0) = (margin + (n as u32 * advance + column as u32) * dot, margin + row as u32 * dot);
                    for y in y0..y0 + dot {
                        for x in x0..x0 + dot {
                            picture.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
                        }
                    }
                }
            }
        }
        let mut out = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// On a Mac only: Vision itself reads words drawn in a picture — through `MacRecognizer`, and
    /// through "Copy text from image"'s read of an image clip (`recall::image_text`).
    #[test]
    fn rendered_words_are_read_by_vision_and_by_the_image_text_verbs() {
        let png = rendered_png("HELLO WORLD", 12);
        let text = MacRecognizer.recognize(&png).unwrap().expect("Vision read no text in the picture");
        let read = text.to_uppercase();
        assert!(read.contains("HELLO") && read.contains("WORLD"), "Vision read {text:?}");

        let store = crate::store::Store::open_in_memory().unwrap();
        let id = crate::store::clips::new_id();
        crate::store::clips::insert(
            &store,
            &crate::store::clips::NewClip {
                id: id.clone(),
                kind: crate::contracts::ClipKind::Image,
                hash: "h-rendered".into(),
                preview_text: "PNG image".into(),
                source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![crate::store::clips::NewFlavor { uti: "public.png".into(), bytes: crate::store::clips::FlavorBytes::Inline(png) }],
                copied_at: "2026-11-01T08:00:00Z".into(),
            },
        )
        .unwrap();
        let found = crate::recall::image_text::read(&store, &MacRecognizer, &id).unwrap();
        let words = found.expect("the verbs' read found no text").to_uppercase();
        assert!(words.contains("HELLO") && words.contains("WORLD"), "the verbs read {words:?}");
    }

    /// On a Mac only: a code comes back exactly as drawn — the reason "Copy text from image" reads
    /// with language correction off (`recognize_exact`), which tables measured "fixing" codes, IDs
    /// and part numbers towards dictionary words.
    ///
    /// Not `AB12CD34`: this 5×7 `D` is a `0` to anyone — Vision read "AB12C034" — and the test is
    /// about correction, not about a glyph that is ambiguous as drawn.
    #[test]
    fn a_code_in_a_picture_is_read_back_exactly() {
        let png = rendered_png("AB12CE34", 12);
        let exact = MacRecognizer.recognize_exact(&png).unwrap().expect("Vision read no text in the picture");
        // Printed, not asserted — what the corrected reader makes of the same picture, so a run with
        // `--nocapture` shows whether this test tells the two readers apart.
        eprintln!("corrected: {:?}, exact: {exact:?}", MacRecognizer.recognize(&png));
        assert_eq!(exact.trim(), "AB12CE34", "Vision, uncorrected, read {exact:?}");
    }
}
