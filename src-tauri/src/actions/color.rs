//! Colour parsing and conversion between the three notations people paste.
//!
//! Maccy has no answer here at all; a designer copying `#1e40af` out of Figma and
//! needing `rgb(30, 64, 175)` for a canvas call currently opens a website. This is
//! the ⌘K version of that website.
//!
//! ## Relationship to `capture::classify::normalize_color`
//!
//! They are different jobs and both should exist:
//!
//! * `classify::normalize_color` is a **display** normaliser. It runs on every
//!   clipboard change and produces the `#rrggbb` the list's swatch is painted
//!   with. It deliberately returns `None` for `hsl()` and for percentage `rgb()`,
//!   because a swatch is a nicety and a wrong swatch is worse than no swatch.
//! * this module is a **converter**. It runs only when a user asked for one, so it
//!   must handle everything, including the forms `classify` declines.
//!
//! `the_classifier_and_this_module_agree_on_the_forms_they_both_accept` pins the
//! overlap, so the swatch and the conversion can never disagree about a colour.
//!
//! ## What is not here
//!
//! **Named colours.** `rebeccapurple` needs a 148-entry table, and every entry is
//! a chance to typo a hex value that nothing would catch. `capture::classify` does
//! not recognise names either, so a clip containing one is `ClipKind::Text` and
//! these actions are not offered on it — the two decisions are consistent rather
//! than accidentally aligned.

use super::{ActionError, Result};

/// A parsed colour: 8-bit channels plus optional alpha.
///
/// Channels are `u8` rather than `f64` because every notation this converts
/// between is 8-bit in practice, and carrying float channels would invite
/// round-trips that drift. `alpha` is `None` when the input did not specify one,
/// which is distinct from `Some(1.0)`: it is what lets `#1e40af` convert to
/// `rgb(30, 64, 175)` rather than `rgba(30, 64, 175, 1)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub alpha: Option<f64>,
}

/// Parse any of `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`,
/// `hsl()` and `hsla()`.
///
/// Both the legacy comma syntax and CSS Color 4's space syntax are accepted
/// (`rgb(30 64 175 / 0.5)`), because both appear in real stylesheets and a
/// converter that took only one would fail on half its input.
pub fn parse(input: &str) -> Result<Color> {
    let text = input.trim();

    if let Some(hex) = text.strip_prefix('#') {
        return parse_hex(hex);
    }

    let lower = text.to_ascii_lowercase();
    let (function, args) = lower
        .split_once('(')
        .and_then(|(f, rest)| rest.strip_suffix(')').map(|a| (f.trim(), a)))
        .ok_or_else(unrecognised)?;

    let parts = split_args(args);
    match function {
        "rgb" | "rgba" => parse_rgb(&parts),
        "hsl" | "hsla" => parse_hsl(&parts),
        _ => Err(unrecognised()),
    }
}

/// The one error this module produces.
///
/// A single message rather than one per malformed sub-part: the input is a
/// clipboard string, so the message must not quote it, and without the text
/// "expected #rrggbb, rgb() or hsl()" is the only actionable thing left to say.
fn unrecognised() -> ActionError {
    ActionError::Input(
        "not a colour this understands — expected #rgb, #rrggbb, #rrggbbaa, \
         rgb(), rgba(), hsl() or hsla(). Named colours are not supported."
            .to_owned(),
    )
}

fn parse_hex(hex: &str) -> Result<Color> {
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(unrecognised());
    }
    // Shorthand doubles each nibble: #abc is #aabbcc, not #0a0b0c.
    let expanded: String = match hex.len() {
        3 | 4 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 | 8 => hex.to_owned(),
        _ => return Err(unrecognised()),
    };
    let byte = |i: usize| u8::from_str_radix(&expanded[i..i + 2], 16).ok();

    Ok(Color {
        r: byte(0).ok_or_else(unrecognised)?,
        g: byte(2).ok_or_else(unrecognised)?,
        b: byte(4).ok_or_else(unrecognised)?,
        alpha: if expanded.len() == 8 {
            // Hex alpha is 0..255; the struct carries 0.0..1.0.
            byte(6).map(|a| f64::from(a) / 255.0)
        } else {
            None
        },
    })
}

/// Split the inside of a colour function into its arguments.
///
/// `/` is turned into a separator, which is what makes CSS Color 4's
/// `rgb(30 64 175 / 50%)` and the legacy `rgba(30, 64, 175, 0.5)` parse through
/// the same code path.
fn split_args(args: &str) -> Vec<String> {
    args.replace('/', ",")
        .split([',', ' ', '\t', '\n'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// One channel, as `0..=255`. Accepts `128` or `50%`.
fn channel(part: &str) -> Result<u8> {
    let value = match part.strip_suffix('%') {
        Some(percent) => number(percent)? / 100.0 * 255.0,
        None => number(part)?,
    };
    // Clamped rather than rejected: CSS clamps out-of-range channels too, and a
    // stylesheet containing `rgb(300, 0, 0)` is asking for red.
    Ok(value.round().clamp(0.0, 255.0) as u8)
}

/// Alpha, as `0.0..=1.0`. Accepts `0.5` or `50%`.
fn alpha(part: &str) -> Result<f64> {
    let value = match part.strip_suffix('%') {
        Some(percent) => number(percent)? / 100.0,
        None => number(part)?,
    };
    Ok(value.clamp(0.0, 1.0))
}

/// A percentage as `0.0..=1.0`, for hsl's saturation and lightness. The `%` is
/// optional because plenty of hand-written CSS omits it.
fn percentage(part: &str) -> Result<f64> {
    Ok(number(part.trim_end_matches('%'))?.clamp(0.0, 100.0) / 100.0)
}

fn number(part: &str) -> Result<f64> {
    part.trim().parse::<f64>().map_err(|_| unrecognised())
}

fn parse_rgb(parts: &[String]) -> Result<Color> {
    if parts.len() < 3 || parts.len() > 4 {
        return Err(unrecognised());
    }
    Ok(Color {
        r: channel(&parts[0])?,
        g: channel(&parts[1])?,
        b: channel(&parts[2])?,
        alpha: optional_alpha(parts)?,
    })
}

/// The fourth argument as an alpha value, if there is one.
fn optional_alpha(parts: &[String]) -> Result<Option<f64>> {
    match parts.get(3) {
        Some(part) => Ok(Some(alpha(part)?)),
        None => Ok(None),
    }
}

fn parse_hsl(parts: &[String]) -> Result<Color> {
    if parts.len() < 3 || parts.len() > 4 {
        return Err(unrecognised());
    }
    // `deg` is the only angle unit worth accepting: `turn`, `rad` and `grad` are
    // legal CSS and effectively never appear in a colour anyone copies, and
    // silently misreading `0.5turn` as 0.5 degrees would be worse than refusing.
    let hue_text = parts[0].trim_end_matches("deg");
    let hue = number(hue_text)?.rem_euclid(360.0);

    let (r, g, b) = hsl_to_rgb(hue, percentage(&parts[1])?, percentage(&parts[2])?);
    Ok(Color {
        r,
        g,
        b,
        alpha: optional_alpha(parts)?,
    })
}

impl Color {
    /// `#rrggbb`, or `#rrggbbaa` when the colour is not fully opaque.
    ///
    /// Lowercase, because that is what CSS, Figma and Tailwind all emit, and
    /// mixing cases in a stylesheet is a diff nobody wants.
    ///
    /// A specified-but-opaque alpha (`rgba(1,2,3,1)`) collapses to six digits:
    /// `#010203ff` is the same colour spelled less readably.
    pub fn to_hex(&self) -> String {
        match self.alpha {
            Some(a) if a < 1.0 => format!(
                "#{:02x}{:02x}{:02x}{:02x}",
                self.r,
                self.g,
                self.b,
                (a * 255.0).round().clamp(0.0, 255.0) as u8
            ),
            _ => format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b),
        }
    }

    /// `rgb(r, g, b)`, or `rgba(r, g, b, a)`.
    ///
    /// The legacy comma form rather than CSS Color 4's `rgb(r g b / a)`: it is
    /// what every target of a paste understands, including older browsers, SVG
    /// attributes and most design tools' input fields.
    pub fn to_rgb(&self) -> String {
        match self.alpha {
            Some(a) if a < 1.0 => format!(
                "rgba({}, {}, {}, {})",
                self.r,
                self.g,
                self.b,
                format_alpha(a)
            ),
            _ => format!("rgb({}, {}, {})", self.r, self.g, self.b),
        }
    }

    /// `hsl(h, s%, l%)`, or `hsla(h, s%, l%, a)`.
    ///
    /// Rounded to whole degrees and whole percentage points, because that is the
    /// precision hsl is used at and `hsl(225.93103, 70.73171%, 40.19608%)` is not
    /// something anyone wants pasted into a stylesheet. The round trip is
    /// therefore lossy: by up to five 8-bit steps in a channel, at worst — measured
    /// over all 16.7 million colours, and the worst is `rgb(2, 228, 230)`, which
    /// comes back `rgb(2, 223, 227)`; most colours lose one or two. Asserted, not
    /// hand-waved, by `converting_to_hsl_and_back_stays_within_five_eight_bit_steps`.
    /// (This said "about one step", pinned by a test of seven colours that all
    /// happened to lose two or fewer; the `color` fuzz target found 3 within
    /// seconds.)
    pub fn to_hsl(&self) -> String {
        let (h, s, l) = self.to_hsl_parts();
        let (h, s, l) = (h.round() as i64, (s * 100.0).round(), (l * 100.0).round());
        match self.alpha {
            Some(a) if a < 1.0 => format!("hsla({h}, {s}%, {l}%, {})", format_alpha(a)),
            _ => format!("hsl({h}, {s}%, {l}%)"),
        }
    }

    /// Hue in degrees `0..360`, saturation and lightness in `0.0..=1.0`.
    pub fn to_hsl_parts(&self) -> (f64, f64, f64) {
        let r = f64::from(self.r) / 255.0;
        let g = f64::from(self.g) / 255.0;
        let b = f64::from(self.b) / 255.0;

        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let lightness = (max + min) / 2.0;
        let delta = max - min;

        if delta == 0.0 {
            // Achromatic: hue is undefined, and 0 is the conventional answer.
            // Reporting anything else would make grey convert to a colour that
            // *looks* like it has a hue.
            return (0.0, 0.0, lightness);
        }

        let saturation = if lightness < 0.5 {
            delta / (max + min)
        } else {
            delta / (2.0 - max - min)
        };

        let hue = 60.0
            * if max == r {
                ((g - b) / delta).rem_euclid(6.0)
            } else if max == g {
                (b - r) / delta + 2.0
            } else {
                (r - g) / delta + 4.0
            };

        (hue.rem_euclid(360.0), saturation, lightness)
    }
}

/// Alpha with up to three decimals and no trailing zeros: `0.5`, not `0.500`.
fn format_alpha(a: f64) -> String {
    let rendered = format!("{a:.3}");
    let trimmed = rendered.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// `h` in degrees, `s` and `l` in `0.0..=1.0`.
fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let h_prime = h / 60.0;
    let x = c * (1.0 - (h_prime.rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;

    let (r, g, b) = match h_prime as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        // 5, and 6 only when h is exactly 360, which `rem_euclid` has already
        // folded to 0 — kept as the catch-all so the match is exhaustive.
        _ => (c, 0.0, x),
    };

    let to_byte = |v: f64| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    (to_byte(r), to_byte(g), to_byte(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color {
            r,
            g,
            b,
            alpha: None,
        }
    }

    // ── parsing ──────────────────────────────────────────────────────────

    #[test]
    fn hex_shorthand_doubles_each_nibble() {
        // `#abc` is `#aabbcc`, not `#0a0b0c`. Getting this backwards produces a
        // colour that is recognisably wrong but only if you look.
        assert_eq!(parse("#abc").unwrap(), rgb(0xaa, 0xbb, 0xcc));
        assert_eq!(parse("#1e40af").unwrap(), rgb(30, 64, 175));
        assert_eq!(parse("#1E40AF").unwrap(), rgb(30, 64, 175));
    }

    #[test]
    fn hex_alpha_is_parsed_from_both_lengths() {
        assert_eq!(parse("#00000080").unwrap().alpha, Some(128.0 / 255.0));
        // #rgba shorthand: `8` becomes `88`.
        assert_eq!(parse("#0008").unwrap().alpha, Some(136.0 / 255.0));
        assert_eq!(parse("#000000").unwrap().alpha, None);
    }

    #[test]
    fn rgb_accepts_both_the_legacy_and_the_modern_syntax() {
        // Both appear in real stylesheets; a converter that took one would fail
        // on half its input.
        let expected = rgb(30, 64, 175);

        assert_eq!(parse("rgb(30, 64, 175)").unwrap(), expected);
        assert_eq!(parse("rgb(30 64 175)").unwrap(), expected);
        assert_eq!(parse("RGB( 30 , 64 , 175 )").unwrap(), expected);
    }

    #[test]
    fn rgb_alpha_is_accepted_after_a_comma_or_a_slash() {
        for input in [
            "rgba(30, 64, 175, 0.5)",
            "rgb(30 64 175 / 0.5)",
            "rgb(30 64 175 / 50%)",
        ] {
            let parsed = parse(input).unwrap();
            assert_eq!((parsed.r, parsed.g, parsed.b), (30, 64, 175), "{input}");
            assert_eq!(parsed.alpha, Some(0.5), "{input}");
        }
    }

    #[test]
    fn percentage_channels_are_scaled_to_bytes() {
        // The form `capture::classify` declines to normalise, which is exactly
        // why this module has to handle it.
        assert_eq!(parse("rgb(0%, 50%, 100%)").unwrap(), rgb(0, 128, 255));
    }

    #[test]
    fn out_of_range_channels_are_clamped_rather_than_rejected() {
        // CSS clamps too, and `rgb(300, -20, 0)` is asking for red.
        assert_eq!(parse("rgb(300, -20, 0)").unwrap(), rgb(255, 0, 0));
        assert_eq!(parse("rgba(0,0,0,5)").unwrap().alpha, Some(1.0));
    }

    #[test]
    fn hsl_is_parsed_and_converted_to_rgb() {
        assert_eq!(parse("hsl(0, 100%, 50%)").unwrap(), rgb(255, 0, 0));
        assert_eq!(parse("hsl(120, 100%, 50%)").unwrap(), rgb(0, 255, 0));
        assert_eq!(parse("hsl(240, 100%, 50%)").unwrap(), rgb(0, 0, 255));
        assert_eq!(parse("hsl(0, 0%, 100%)").unwrap(), rgb(255, 255, 255));
        assert_eq!(parse("hsl(0, 0%, 0%)").unwrap(), rgb(0, 0, 0));
    }

    #[test]
    fn hue_wraps_and_accepts_a_deg_suffix() {
        // 480 is 120, and -120 is 240. A converter that did not wrap would
        // produce black for either.
        assert_eq!(parse("hsl(480, 100%, 50%)").unwrap(), rgb(0, 255, 0));
        assert_eq!(parse("hsl(-120, 100%, 50%)").unwrap(), rgb(0, 0, 255));
        assert_eq!(parse("hsl(120deg 100% 50%)").unwrap(), rgb(0, 255, 0));
    }

    #[test]
    fn an_unparseable_colour_is_rejected_without_quoting_the_input() {
        for input in [
            "",
            "rebeccapurple",
            "#12345",
            "#ggg",
            "rgb(1,2)",
            "rgb(1,2,3,4,5)",
            "hsl(1,2)",
            "cmyk(0,0,0,1)",
            "rgb(a,b,c)",
            "rgb 1 2 3",
            "0.5turn",
        ] {
            assert!(
                parse(input).is_err(),
                "expected {input:?} to be rejected, but it parsed"
            );
        }

        let err = parse("hunter2").expect_err("not a colour");
        assert!(!err.to_string().contains("hunter2"), "{err}");
        assert!(err.to_string().contains("#rrggbb"), "{err}");
    }

    #[test]
    fn a_named_colour_is_rejected_and_the_message_says_so() {
        // Deliberately unsupported (see the module docs). The message has to say
        // that, or it reads like a bug.
        let err = parse("rebeccapurple").expect_err("names are not supported");

        assert!(err.to_string().contains("Named colours"), "{err}");
    }

    // ── rendering ────────────────────────────────────────────────────────

    #[test]
    fn hex_output_is_lowercase_and_six_digits_when_opaque() {
        assert_eq!(parse("rgb(30, 64, 175)").unwrap().to_hex(), "#1e40af");
        assert_eq!(parse("#1E40AF").unwrap().to_hex(), "#1e40af");
    }

    #[test]
    fn a_specified_but_opaque_alpha_does_not_produce_eight_hex_digits() {
        // `#010203ff` is the same colour spelled less readably.
        assert_eq!(parse("rgba(1, 2, 3, 1)").unwrap().to_hex(), "#010203");
        assert_eq!(parse("rgba(1, 2, 3, 1)").unwrap().to_rgb(), "rgb(1, 2, 3)");
    }

    #[test]
    fn transparency_survives_every_conversion() {
        // The one thing a colour converter must not silently drop.
        let half = parse("#1e40af80").unwrap();

        assert_eq!(half.to_hex(), "#1e40af80");
        assert!(
            half.to_rgb().starts_with("rgba(30, 64, 175, 0.50"),
            "{}",
            half.to_rgb()
        );
        assert!(half.to_hsl().starts_with("hsla("), "{}", half.to_hsl());
    }

    #[test]
    fn alpha_is_rendered_without_trailing_zeros() {
        assert_eq!(
            parse("rgba(0,0,0,0.5)").unwrap().to_rgb(),
            "rgba(0, 0, 0, 0.5)"
        );
        assert_eq!(parse("rgba(0,0,0,0)").unwrap().to_rgb(), "rgba(0, 0, 0, 0)");
        assert_eq!(
            parse("rgba(0,0,0,0.25)").unwrap().to_rgb(),
            "rgba(0, 0, 0, 0.25)"
        );
    }

    #[test]
    fn hsl_output_is_rounded_to_whole_degrees_and_percents() {
        // `hsl(225.93103, 70.73171%, 40.19608%)` is not something anyone wants
        // pasted into a stylesheet.
        assert_eq!(parse("#1e40af").unwrap().to_hsl(), "hsl(226, 71%, 40%)");
        assert_eq!(parse("#ff0000").unwrap().to_hsl(), "hsl(0, 100%, 50%)");
        assert_eq!(parse("#00ff00").unwrap().to_hsl(), "hsl(120, 100%, 50%)");
        assert_eq!(parse("#0000ff").unwrap().to_hsl(), "hsl(240, 100%, 50%)");
    }

    #[test]
    fn grey_has_no_hue_rather_than_an_arbitrary_one() {
        // Hue is mathematically undefined when the channels are equal. Any
        // non-zero answer would make grey convert to something that looks
        // coloured.
        for grey in ["#000000", "#808080", "#ffffff"] {
            let hsl = parse(grey).unwrap().to_hsl();
            assert!(hsl.starts_with("hsl(0, 0%,"), "{grey} → {hsl}");
        }
        assert_eq!(parse("#808080").unwrap().to_hsl(), "hsl(0, 0%, 50%)");
    }

    #[test]
    fn converting_to_hsl_and_back_stays_within_five_eight_bit_steps() {
        // The round trip is lossy because the output is rounded to whole degrees
        // and percents. That is a deliberate readability trade, so the size of
        // the loss is asserted rather than assumed — a bug in the conversion
        // would show up here as a much larger error. Five is the measured worst
        // over every 24-bit colour (`to_hsl`'s doc), and the last two fixtures are
        // the worst and one the fuzz target found at three; the property test
        // below holds the bound on generated colours too.
        for hex in [
            "#1e40af", "#ff0000", "#00ff80", "#123456", "#fedcba", "#010203", "#7f7f80",
            "#02e4e6", "#00b000",
        ] {
            let original = parse(hex).unwrap();
            let round_tripped = parse(&original.to_hsl()).unwrap();

            for (a, b, channel) in [
                (original.r, round_tripped.r, 'r'),
                (original.g, round_tripped.g, 'g'),
                (original.b, round_tripped.b, 'b'),
            ] {
                assert!(
                    a.abs_diff(b) <= 5,
                    "{hex} channel {channel}: {a} became {b} via {}",
                    original.to_hsl()
                );
            }
        }
    }

    #[test]
    fn hex_and_rgb_round_trip_exactly() {
        // Both are 8-bit, so unlike hsl there is no excuse for any loss at all.
        for hex in ["#000000", "#ffffff", "#1e40af", "#0a0b0c", "#1e40af80"] {
            let color = parse(hex).unwrap();
            assert_eq!(parse(&color.to_rgb()).unwrap().to_hex(), hex);
            assert_eq!(parse(&color.to_hex()).unwrap().to_hex(), hex);
        }
    }

    #[test]
    fn every_hue_sector_is_reachable() {
        // Six branches in `hsl_to_rgb`, one per 60° sector. A sector indexed off
        // by one produces a plausible-looking wrong colour, so each is checked
        // against a value that can only come from the right branch.
        let expected = [
            (0, (255, 0, 0)),
            (60, (255, 255, 0)),
            (120, (0, 255, 0)),
            (180, (0, 255, 255)),
            (240, (0, 0, 255)),
            (300, (255, 0, 255)),
            (359, (255, 0, 4)),
        ];

        for (hue, (r, g, b)) in expected {
            let color = parse(&format!("hsl({hue}, 100%, 50%)")).unwrap();
            assert_eq!((color.r, color.g, color.b), (r, g, b), "hue {hue}");
        }
    }

    #[test]
    fn the_classifier_and_this_module_agree_on_the_forms_they_both_accept() {
        // The swatch in the list and the colour this converts must never be
        // different colours. `classify` returns `None` for the forms it declines,
        // and those are skipped rather than asserted equal.
        for input in [
            "#abc",
            "#1E40AF",
            "#1e40af",
            "rgb(30, 64, 175)",
            "rgba(30,64,175,0.5)",
        ] {
            let Some(classified) = crate::capture::classify::normalize_color(input) else {
                continue;
            };
            let converted = parse(input).unwrap();
            // `classify` never emits an alpha channel, so compare the opaque form.
            let opaque = Color {
                alpha: None,
                ..converted
            };
            assert_eq!(opaque.to_hex(), classified, "disagreement on {input}");
        }
    }

    /// Properties over generated colours, run by every `cargo test`. The `color` fuzz target in
    /// `src-tauri/fuzz/` holds the same claims for longer.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn hex_and_rgb_read_back_as_the_colour_that_wrote_them(r in any::<u8>(), g in any::<u8>(), b in any::<u8>()) {
                let colour = Color { r, g, b, alpha: None };
                prop_assert_eq!(parse(&colour.to_hex()).unwrap(), colour);
                prop_assert_eq!(parse(&colour.to_rgb()).unwrap(), colour);
                let hsl = parse(&colour.to_hsl()).unwrap();
                for (x, y) in [(hsl.r, r), (hsl.g, g), (hsl.b, b)] {
                    prop_assert!(x.abs_diff(y) <= 5, "{:?} came back as {:?}", colour, hsl);
                }
            }

            #[test]
            fn the_swatch_and_the_converter_name_the_same_colour(
                channels in proptest::array::uniform3(-20.0f64..300.0),
                spaces in any::<bool>(),
            ) {
                // `actions::color`'s header promises the list's swatch and ⌘K's conversion never
                // disagree. A fractional channel is where they did (`normalize_color` truncated).
                let [r, g, b] = channels;
                let text = if spaces { format!("rgb({r} {g} {b})") } else { format!("rgb({r}, {g}, {b})") };
                if let Some(swatch) = crate::capture::classify::normalize_color(&text) {
                    prop_assert_eq!(swatch, parse(&text).unwrap().to_hex(), "{}", text);
                }
            }

            #[test]
            fn a_clip_classified_a_colour_is_one_the_converter_reads(
                name in prop::sample::select(vec!["rgb", "rgba", "hsl", "HSLA", "hſl", "Hſla"]),
                parts in proptest::collection::vec("-?[0-9٤١३]{1,3}(\\.[0-9])?%?", 3..=4),
                separator in prop::sample::select(vec![", ", " ", ",\u{a0}"]),
            ) {
                // The `color` fuzz target's first property, at the digits and letters it was broken
                // by: `\d` is any script's digit and `(?i)s` is also `ſ`, and the converter reads
                // ASCII (`capture::classify`'s `RE_FUNC_COLOR`).
                let text = format!("{name}({})", parts.join(separator));
                let utis = [crate::capture::classify::UTI_TEXT.to_owned()];
                if crate::capture::classify::classify(&text, &utis) == crate::contracts::ClipKind::Color {
                    prop_assert!(parse(&text).is_ok(), "classified as a colour, refused by the converter: {:?}", text);
                }
            }
        }
    }
}
