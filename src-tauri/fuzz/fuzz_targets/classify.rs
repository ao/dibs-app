//! What every copy goes through (`capture::classify`): the kind a clip is given, the `meta` stored
//! beside it, an image header's dimensions, and a `file://` clip's paths.
//!
//! Properties:
//! - nothing panics, whatever the text and whichever flavours came with it;
//! - a kind the classifier gives is one its verbs can act on: `Base64` decodes, `Json` formats,
//!   `Color` converts (`actions`), so the panel never offers a verb that can only fail;
//! - an image header is read without reading past the bytes that are there.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::actions::{codec, color, json_fmt};
use dibs_lib::capture::classify::{
    classify, extract_meta, file_paths, image_dimensions, IMAGE_UTIS, UTI_FILE_URL, UTI_HTML, UTI_RTF, UTI_TEXT,
};
use dibs_lib::contracts::ClipKind;

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    text: String,
    flavours: Vec<u8>,
    bytes: Vec<u8>,
}

fuzz_target!(|input: Input| {
    let text = input.text.as_str();
    let mut utis = vec![UTI_TEXT.to_owned()];
    for pick in &input.flavours {
        let all: Vec<&str> = [UTI_RTF, UTI_HTML, UTI_FILE_URL].into_iter().chain(IMAGE_UTIS.iter().copied()).collect();
        utis.push(all[usize::from(*pick) % all.len()].to_owned());
    }

    let kind = classify(text, &utis);
    let trimmed = text.trim();
    match kind {
        ClipKind::Base64 => assert!(codec::decode_base64_to_bytes(trimmed).is_ok(), "Base64 that does not decode: {text:?}"),
        ClipKind::Json => assert!(json_fmt::pretty(trimmed).is_ok(), "Json that does not format: {text:?}"),
        ClipKind::Color => assert!(color::parse(trimmed).is_ok(), "a Color the converter refuses: {text:?}"),
        _ => {}
    }

    let flavours: Vec<(String, Vec<u8>)> = utis
        .iter()
        .map(|uti| (uti.clone(), if uti == UTI_TEXT { text.as_bytes().to_vec() } else { input.bytes.clone() }))
        .collect();
    // An image's `meta` decodes a thumbnail, whose decoder catches its own panics by design.
    // No file URLs of their own (`Clipboard::file_urls`): a file clip's paths then come from its
    // text, the fallback, which is the parser fuzzed here.
    let meta = dibs_fuzz::tolerating_caught_panics(|| extract_meta(kind, text, &flavours, None));
    assert!(meta.is_object());

    let _ = image_dimensions("", &input.bytes);
    for path in file_paths(text) {
        assert!(!path.is_empty());
    }
});
