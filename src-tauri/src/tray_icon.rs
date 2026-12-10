//! The menu bar icon: a rounded tile with a D cut out of it, drawn rather than shipped.
//!
//! ## Why a D tile, and not the bird it replaces
//!
//! The owner, 2026-12-07: "I don't like the icon that is in the system tray. It's a [bird] that
//! looks terrible … much more bold/professional/cool". Two reasons it failed, both measurable:
//!
//! - **It filled the whole square.** Tail tip to beak, the bird ran edge to edge of the 22-point
//!   image, where the system's own icons keep about 3 points of air on every side. Next to Wi-Fi
//!   and the battery it looked cramped and larger than everything else.
//! - **Its features were sub-pixel.** The tail's hairline and the wing's hole — the two things that
//!   said which bird it was — are one or two pixels at 22 points, so they turned into noise. A
//!   letter survives that size, a picture rarely does.
//!
//! And the app is Dibs now, so a bird says nothing about it. The owner picked the tile from five
//! drawn directions, each shown at real size beside Wi-Fi and the battery: a solid rounded square
//! with the D knocked out, the way 1Password and Things mark their menu items. The app icon is the
//! same mark (`icons/source/dibs-icon.svg`), so the menu bar and Finder agree.
//!
//! ## Why this is code and not a PNG
//!
//! 1. **It renders at any size.** The geometry is on a 22-unit grid, so the same definition
//!    rasterises at 22 px for a standard display and 44 px for a Retina one. A PNG has to be exported
//!    twice and the two drift.
//! 2. **It is a template image, which is a mask.** macOS wants menu bar icons as alpha-only artwork
//!    and tints them itself — black on a light menu bar, white on a dark one, white again when the
//!    menu is open. So the *only* channel that matters is alpha: there is no colour to get wrong.
//! 3. **The shape is assertable.** A silhouette is a claim about which pixels are opaque, and the
//!    tests below check the ones that make it a D tile rather than a blob.
//!
//! The D is a *hole*, because in a template image white can only be absence: the menu bar shows
//! through the letter, whichever colour the system tints the tile.

/// The drawing grid. Every coordinate below is in these units, the same numbers as the SVG the owner
/// chose from (a 22 × 22 `viewBox`), so the two can be compared by eye.
const GRID: f32 = 22.0;

/// The tile: a rounded square, centred, 17 units across, which leaves the 2.5-unit margin the
/// system's icons keep.
const TILE_CENTRE: f32 = 11.0;
const TILE_HALF: f32 = 8.5;
const TILE_RADIUS: f32 = 4.6;

/// The D, as the centre line of a stroke: a stem, a top and bottom bar, and a right-hand half
/// circle. Shifted 0.6 left of centre, because a D's weight sits in its bowl and a geometrically
/// centred one looks pushed right.
const D_LEFT: f32 = 7.5;
const D_TOP: f32 = 6.6;
const D_BOTTOM: f32 = 15.4;
/// Where the bars meet the bowl, and the bowl's centre.
const D_BOWL_X: f32 = 10.4;
const D_BOWL_Y: f32 = (D_TOP + D_BOTTOM) / 2.0;
const D_BOWL_RADIUS: f32 = (D_BOTTOM - D_TOP) / 2.0;
/// Half the stroke's width. 2.3 units: at 22 px that is 2.3 pixels, the thinnest stroke that
/// stays a clean hole on a non-Retina display rather than a grey line.
const D_HALF_STROKE: f32 = 1.15;

/// Inside the rounded square: the usual signed-distance test for a box with rounded corners.
fn in_tile(x: f32, y: f32) -> bool {
    let inner = TILE_HALF - TILE_RADIUS;
    let qx = (x - TILE_CENTRE).abs() - inner;
    let qy = (y - TILE_CENTRE).abs() - inner;
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    let inside = qx.max(qy).min(0.0);
    outside + inside <= TILE_RADIUS
}

/// Distance from `p` to the segment `a`–`b`.
fn to_segment((px, py): (f32, f32), (ax, ay): (f32, f32), (bx, by): (f32, f32)) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let t = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (px - (ax + t * dx)).hypot(py - (ay + t * dy))
}

/// On the D's stroke: within half a stroke of its centre line. Measuring distance to the line,
/// rather than filling an outline, is what gives the corners where the stem meets the bars their
/// round join — the same as the SVG's `stroke-linejoin="round"`.
fn on_d(x: f32, y: f32) -> bool {
    let p = (x, y);
    let stem = to_segment(p, (D_LEFT, D_TOP), (D_LEFT, D_BOTTOM));
    let top = to_segment(p, (D_LEFT, D_TOP), (D_BOWL_X, D_TOP));
    let bottom = to_segment(p, (D_LEFT, D_BOTTOM), (D_BOWL_X, D_BOTTOM));
    // The bowl is the right half of the circle only. Left of its centre the nearest point of the
    // half circle is one of its two ends, which the bars already end at.
    let bowl = if x >= D_BOWL_X {
        ((x - D_BOWL_X).hypot(y - D_BOWL_Y) - D_BOWL_RADIUS).abs()
    } else {
        f32::INFINITY
    };
    stem.min(top).min(bottom).min(bowl) <= D_HALF_STROKE
}

/// How many samples per axis, per pixel.
///
/// 4 means 16 samples and therefore 17 possible alpha levels, which is plenty for a mask this
/// small and is what keeps the tile's corners and the D's bowl from looking like a staircase.
const SUPERSAMPLE: u32 = 4;

/// Rasterise the tile as RGBA, `size` × `size`.
///
/// Black with a coverage alpha. The colour is irrelevant under `icon_as_template(true)` — macOS
/// reads only alpha and tints the result — but black is the honest value to store, and it also means
/// the icon still looks right if the template flag is ever lost.
pub fn tile_rgba(size: u32) -> Vec<u8> {
    let mut out = vec![0u8; (size as usize) * (size as usize) * 4];
    let samples = SUPERSAMPLE * SUPERSAMPLE;
    let scale = GRID / size as f32;

    for py in 0..size {
        for px in 0..size {
            let mut hits = 0u32;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    // Sample at sub-pixel centres, not corners: corners double-count the shared
                    // edge between neighbouring pixels.
                    let x = (px as f32 + (sx as f32 + 0.5) / SUPERSAMPLE as f32) * scale;
                    let y = (py as f32 + (sy as f32 + 0.5) / SUPERSAMPLE as f32) * scale;
                    if in_tile(x, y) && !on_d(x, y) {
                        hits += 1;
                    }
                }
            }

            let alpha = ((hits * 255) / samples) as u8;
            let i = ((py as usize) * (size as usize) + px as usize) * 4;
            // Premultiplied-safe: with RGB at zero, any alpha is valid either way, so this cannot be
            // wrong whichever convention the consumer assumes.
            out[i + 3] = alpha;
        }
    }

    out
}

/// The size to draw at, in pixels.
///
/// 44, which is 22 points at 2×. macOS downsamples for a non-Retina display, and downsampling a mask
/// is lossless-looking in a way that upsampling never is.
pub const TRAY_ICON_PX: u32 = 44;

#[cfg(test)]
mod tests {
    use super::*;

    /// Alpha at a point given in grid units, for assertions that read like the SVG.
    fn alpha_at(pixels: &[u8], size: u32, x: f32, y: f32) -> u8 {
        let px = ((x / GRID * size as f32) as u32).min(size - 1);
        let py = ((y / GRID * size as f32) as u32).min(size - 1);
        pixels[((py * size + px) * 4 + 3) as usize]
    }

    #[test]
    fn the_bitmap_is_the_size_asked_for() {
        assert_eq!(tile_rgba(22).len(), 22 * 22 * 4);
        assert_eq!(tile_rgba(TRAY_ICON_PX).len(), (44 * 44 * 4) as usize);
    }

    #[test]
    fn it_is_a_mask_and_nothing_else() {
        // Template images are alpha-only. A stray colour channel would be ignored by macOS and
        // wrong everywhere else, so it should not be there at all.
        for chunk in tile_rgba(TRAY_ICON_PX).chunks_exact(4) {
            assert_eq!((chunk[0], chunk[1], chunk[2]), (0, 0, 0), "the icon must carry no colour");
        }
    }

    #[test]
    fn the_letter_is_cut_out_of_the_tile_so_the_menu_bar_shows_through_it() {
        // In a template image white can only be absence. A D drawn as a darker shape would vanish
        // when macOS tints the whole image one colour; only a hole survives the tint.
        let size = TRAY_ICON_PX;
        let pixels = tile_rgba(size);
        assert_eq!(alpha_at(&pixels, size, D_LEFT, D_BOWL_Y), 0, "the stem");
        assert_eq!(alpha_at(&pixels, size, 9.0, D_TOP), 0, "the top bar");
        assert_eq!(alpha_at(&pixels, size, D_BOWL_X + D_BOWL_RADIUS, D_BOWL_Y), 0, "the bowl");
    }

    #[test]
    fn the_inside_of_the_d_stays_solid_so_it_reads_as_a_letter_and_not_a_window() {
        // Knocking out a filled D would leave a D-shaped hole: at 16 points that reads as a
        // semicircle, not a letter. The counter has to stay tile-coloured.
        let size = TRAY_ICON_PX;
        let pixels = tile_rgba(size);
        assert_eq!(alpha_at(&pixels, size, 11.0, D_BOWL_Y), 255, "the counter");
        // And the tile around the letter is solid on every side of it.
        assert_eq!(alpha_at(&pixels, size, 4.5, 11.0), 255, "left of the stem");
        assert_eq!(alpha_at(&pixels, size, 17.8, 11.0), 255, "right of the bowl");
        assert_eq!(alpha_at(&pixels, size, 11.0, 4.0), 255, "above the D");
        assert_eq!(alpha_at(&pixels, size, 11.0, 18.0), 255, "below the D");
    }

    #[test]
    fn it_keeps_the_margin_the_system_icons_keep() {
        // The bird this replaced ran edge to edge of the image, which is half of why it looked
        // cramped beside Wi-Fi and the battery. Nothing may be drawn in the outer two units.
        let size = TRAY_ICON_PX;
        let pixels = tile_rgba(size);
        for t in [1.0, 6.0, 11.0, 16.0, 21.0] {
            for (x, y) in [(1.0, t), (21.0, t), (t, 1.0), (t, 21.0)] {
                assert_eq!(alpha_at(&pixels, size, x, y), 0, "the margin at ({x}, {y})");
            }
        }
    }

    #[test]
    fn the_tile_has_rounded_corners_not_square_ones() {
        // A square tile reads as a generic "stop" glyph; the rounding is what makes it an app's mark.
        let size = TRAY_ICON_PX;
        let pixels = tile_rgba(size);
        let edge = TILE_CENTRE - TILE_HALF;
        assert_eq!(alpha_at(&pixels, size, edge + 0.3, edge + 0.3), 0, "the corner is cut away");
        assert_eq!(alpha_at(&pixels, size, edge + 0.3, TILE_CENTRE), 255, "the side is not");
    }

    #[test]
    fn the_edges_are_smoothed_rather_than_stepped() {
        // The point of supersampling: a rounded corner or a bowl on a 22 px mask is a staircase
        // without it, and a staircase in the menu bar is the tell of a pasted bitmap.
        let partial = tile_rgba(TRAY_ICON_PX)
            .chunks_exact(4)
            .filter(|p| p[3] > 0 && p[3] < 255)
            .count();
        assert!(partial > 40, "expected antialiased edge pixels, found {partial}");
    }

    #[test]
    fn the_letter_survives_being_small() {
        // 22 px is the non-Retina case, where the stroke is about two pixels wide. If the hole
        // closes up there the icon is a black square.
        let size = 22;
        let pixels = tile_rgba(size);
        assert!(alpha_at(&pixels, size, D_LEFT, D_BOWL_Y) < 60, "the stem is still a hole");
        assert!(alpha_at(&pixels, size, 11.0, D_BOWL_Y) > 200, "the counter is still solid");
        assert!(alpha_at(&pixels, size, 4.5, 11.0) > 200, "the tile is still solid");
    }
}
