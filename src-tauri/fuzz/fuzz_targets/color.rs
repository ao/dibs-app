//! Colours, three ways: the classifier that labels a clip `Color` (`capture::classify`), the
//! swatch it paints (`classify::normalize_color`), and the ⌘K converter (`actions::color`).
//!
//! Properties:
//! - a clip the classifier calls a colour is one the converter can read — otherwise the panel
//!   offers "Convert to hex" on a clip where it can only fail;
//! - the swatch and the converter never name different colours — `actions::color`'s module doc
//!   promises exactly this;
//! - conversions round-trip: hex and `rgb()` exactly (alpha to the 8-bit step hex can carry), and
//!   `hsl()` within the five 8-bit steps its whole-number rounding costs at worst.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::actions::color::{parse, Color};
use dibs_lib::capture::classify::{classify, normalize_color, UTI_TEXT};
use dibs_lib::contracts::ClipKind;

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    raw: String,
    form: u8,
    a: f32,
    b: f32,
    c: f32,
    alpha: Option<f32>,
}

fn check(text: &str) {
    let kind = classify(text, &[UTI_TEXT.to_owned()]);
    let parsed = parse(text);
    if kind == ClipKind::Color {
        assert!(parsed.is_ok(), "classified as a colour, refused by the converter: {text:?}");
    }
    if let Some(swatch) = normalize_color(text.trim()) {
        if kind == ClipKind::Color {
            let converted = parsed.as_ref().expect("checked above");
            let opaque = Color { alpha: None, ..*converted };
            assert_eq!(&swatch[..7], opaque.to_hex(), "the swatch and the converter disagree about {text:?}");
        }
    }
    let Ok(color) = parsed else { return };

    let hex = parse(&color.to_hex()).expect("its own hex");
    assert_eq!((hex.r, hex.g, hex.b), (color.r, color.g, color.b), "hex round trip of {text:?}");
    let rgb = parse(&color.to_rgb()).expect("its own rgb()");
    assert_eq!((rgb.r, rgb.g, rgb.b), (color.r, color.g, color.b), "rgb round trip of {text:?}");
    let hsl = parse(&color.to_hsl()).expect("its own hsl()");
    for (x, y) in [(hsl.r, color.r), (hsl.g, color.g), (hsl.b, color.b)] {
        // Five: the measured worst over every 24-bit colour (`Color::to_hsl`'s doc).
        assert!(x.abs_diff(y) <= 5, "hsl round trip of {text:?}: {hsl:?} from {color:?}");
    }
    // An alpha so close to 1 that it rounds to `ff` is opaque to hex, which then reads back as 1.
    let step = |a: Option<f64>| a.filter(|a| *a < 1.0).map(|a| (a * 255.0).round() as u8).filter(|b| *b < 255);
    assert_eq!(step(hex.alpha), step(color.alpha), "hex lost the alpha of {text:?}");
}

fuzz_target!(|input: Input| {
    check(&input.raw);
    // Plausible functional forms, so the numeric paths are exercised and not only the parser's
    // refusals.
    let (a, b, c) = (input.a, input.b, input.c);
    let alpha = input.alpha.map(|x| format!(", {x}")).unwrap_or_default();
    let text = match input.form % 6 {
        0 => format!("rgb({a}, {b}, {c}{alpha})"),
        1 => format!("rgba({a},{b},{c}{alpha})"),
        2 => format!("hsl({a}, {b}%, {c}%{alpha})"),
        3 => format!("rgb({a} {b} {c} / {})", input.alpha.unwrap_or(1.0)),
        4 => format!("hsla({a}deg, {b}%, {c}%{alpha})"),
        _ => format!("rgb({a}%, {b}%, {c}%)"),
    };
    check(&text);
});
