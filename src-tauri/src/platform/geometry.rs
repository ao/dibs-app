//! Keeping a window on screen. Pure arithmetic, no native calls.
//!
//! ## Why this is its own module
//!
//! "the window should never have any part that is not visible or that is outside of
//! the screen bounds itself. this is very important."
//!
//! That is a claim about arithmetic, and arithmetic that lives inside a function which
//! also calls `NSScreen` cannot be tested — you would be asserting the shape of the
//! machine the test happens to run on. Every number below is decided here, where a
//! test can hand it a 6016×3384 screen, a cursor in the bottom-right corner and a
//! window bigger than the display, and check the answer.
//!
//! It has already gone wrong twice. The panel was reported as "hidden behind the mac
//! notch", and the cursor path clamped exactly one edge — `y.max(0)` — so a cursor near
//! the right edge put most of the window off the side of the display, and a cursor near
//! the bottom put it under the Dock.
//!
//! ## The coordinate space
//!
//! Everything here is in **logical points, top-left origin, y growing downward** — the
//! space Tauri's `LogicalPosition` uses. Callers convert from Cocoa's bottom-left
//! origin *before* calling in, which keeps the flip in one place next to the `NSScreen`
//! call that supplies the primary screen's height.
//!
//! Logical rather than physical on purpose: physical coordinates need a scale factor,
//! and on a mixed-DPI desk there is no single correct one — the old code multiplied a
//! *global* coordinate by *one screen's* `backingScaleFactor`, which is wrong for every
//! screen but the primary. Points have no scale factor to get wrong.

/// Floating-point slack at a display edge, far below one backing pixel.
///
/// Subtracting a width to clamp an origin and adding it again to verify the far edge can differ by
/// a few trillionths of a point on negative-origin displays. Treating that as off-screen made an
/// already clamped panel move again on every display notification.
const EDGE_EPSILON: f64 = 1e-7;

/// A rectangle in logical points, top-left origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    /// Whether every edge of `self` is inside `outer`. What the requirement says.
    pub fn is_inside(&self, outer: &Rect) -> bool {
        self.x + EDGE_EPSILON >= outer.x
            && self.y + EDGE_EPSILON >= outer.y
            && self.right() <= outer.right() + EDGE_EPSILON
            && self.bottom() <= outer.bottom() + EDGE_EPSILON
    }
}

/// Fit `desired` entirely inside `bounds`, shrinking it if it cannot fit otherwise.
///
/// Two steps, and the order matters:
///
/// 1. **Shrink to fit.** A window wider or taller than the visible area cannot be moved
///    into it, so moving alone cannot satisfy the requirement. This is not theoretical:
///    the hub is 860×800 by default and a 1280×800 laptop display has a visible height
///    of about 750 once the menu bar and Dock are subtracted. Clamping the position
///    alone would leave 50 points under the Dock forever.
/// 2. **Slide into range.** Push the origin right/down if it is short of the top-left
///    edge, then left/up if the far edge overhangs. The second clamp is applied after
///    the first so the top-left edge wins a conflict — with a window exactly the size
///    of the bounds both clamps are satisfied, and with a *larger* one step 1 has
///    already removed the conflict.
///
/// `bounds` is the screen's **visible** frame, not its full frame. That is what excludes
/// the menu bar, the notch and the Dock, and it is the difference between this and the
/// code that produced "i think it's being hidden behind the mac notch".
pub fn clamp_into(desired: Rect, bounds: Rect) -> Rect {
    let width = desired.width.min(bounds.width);
    let height = desired.height.min(bounds.height);

    let max_x = bounds.right() - width;
    let max_y = bounds.bottom() - height;

    // `min` before `max` so that when `max_x < bounds.x` — impossible after the shrink
    // above, but not if a caller passes a degenerate `bounds` — the origin still lands
    // on the visible top-left rather than outside it.
    let x = desired.x.min(max_x).max(bounds.x);
    let y = desired.y.min(max_y).max(bounds.y);

    Rect::new(x, y, width, height)
}

/// Where to put a window that is being opened at the pointer.
///
/// The cursor lands just inside the window's top-left corner rather than at its centre,
/// which is what Maccy, LaunchBar and every macOS context menu do: the list grows down
/// and to the right from where you clicked, so the row nearest the pointer is the first
/// one — and a centred window would put row ten under your hand.
///
/// [`CURSOR_INSET`] is the small offset that keeps the pointer from landing exactly on
/// the window's edge, where a click would hit the frame rather than the first row.
pub fn at_cursor(cursor_x: f64, cursor_y: f64, size: (f64, f64), bounds: Rect) -> Rect {
    let (width, height) = size;
    clamp_into(
        Rect::new(
            cursor_x - CURSOR_INSET,
            cursor_y - CURSOR_INSET,
            width,
            height,
        ),
        bounds,
    )
}

/// How far above and to the left of the pointer the window's corner sits, in points.
///
/// Small and deliberate. Zero would put the pointer on the 1-point window edge, where
/// the first click lands on the frame instead of the row under it; anything large enough
/// to notice makes the panel feel detached from the gesture that opened it.
pub const CURSOR_INSET: f64 = 8.0;

/// Centre horizontally, a third of the way down — the launcher position, clamped.
///
/// A third rather than a half because the window grows downward as the list fills, and
/// because the eye rests above centre. Still clamped: a window taller than the visible
/// area would otherwise start above the menu bar.
pub fn centred(size: (f64, f64), bounds: Rect) -> Rect {
    let (width, height) = size;
    clamp_into(
        Rect::new(
            bounds.x + (bounds.width - width) / 2.0,
            bounds.y + (bounds.height - height) / 3.0,
            width,
            height,
        ),
        bounds,
    )
}

/// The smallest the hub is laid out for, in points: `tauri.conf.json`'s `minWidth` and
/// `minHeight` for the clipboard window, which a test holds to this.
pub const MIN_PANEL_SIZE: (f64, f64) = (420.0, 400.0);

/// Whether `bounds`, a screen's visible frame, can hold the panel at [`MIN_PANEL_SIZE`].
///
/// `false` means a display in the middle of changing, not a small one: no Mac display is that
/// small, but `visibleFrame` has been seen at 0×0 while one reconfigures (a monitor waking, a
/// resolution change). [`clamp_into`] fits whatever it is given, so clamping into that made the
/// panel 0×0 — and a 0×0 panel stays invisible for the rest of the session. A caller that hears
/// `false` leaves the panel where it is.
pub fn can_hold_panel(bounds: &Rect) -> bool {
    bounds.width >= MIN_PANEL_SIZE.0 && bounds.height >= MIN_PANEL_SIZE.1
}

/// The visible frame to place the panel in: `chosen` when it can hold the panel, otherwise the
/// primary display's when that can, otherwise `None`.
///
/// Refusing a mid-change screen used to leave the panel where it was, and `show` orders it front
/// regardless: if that frame was on a display unplugged while the panel was hidden, it came up off
/// every screen, holding the keyboard (re-check, 2026-10-26). The primary carries the menu bar and
/// is the likeliest display to be whole while another changes.
pub fn bounds_for_panel(chosen: Rect, primary: Option<Rect>) -> Option<Rect> {
    [Some(chosen), primary].into_iter().flatten().find(can_hold_panel)
}

/// The size the user chose for the panel, kept apart from the size a screen forced on it.
///
/// [`clamp_into`] shrinks a panel that does not fit, which is right for the screen it is about to
/// appear on and wrong as a memory. The shrunk size was what the window measured when it lost
/// focus, so `window_state` saved it, and the next placement started from it: one show on a small
/// display shrank the panel for good, and it never grew back on the large one. So the shell says
/// what it applied ([`Self::applied`]) and asks what the user's size is ([`Self::chosen`]), which
/// is both what to place from and what to save.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChosenSize {
    chosen: Option<(f64, f64)>,
    /// What a placement last set, when that was not the chosen size.
    forced: Option<(f64, f64)>,
}

impl ChosenSize {
    /// The user's size, given what the window measures now: the chosen one while the window is
    /// still at the size a placement forced, and otherwise what it measures — which is then the
    /// user's own, because only they resize it.
    pub fn chosen(&mut self, measured: (f64, f64)) -> (f64, f64) {
        if let (Some(chosen), Some(forced)) = (self.chosen, self.forced) {
            if same_size(forced, measured) {
                return chosen;
            }
        }
        self.chosen = Some(measured);
        self.forced = None;
        measured
    }

    /// Record the size a placement just gave the window. Anything but the chosen size was the
    /// screen's doing.
    pub fn applied(&mut self, size: (f64, f64)) {
        self.forced = match self.chosen {
            Some(chosen) if !same_size(chosen, size) => Some(size),
            _ => None,
        };
    }
}

/// Equal to within a point: AppKit may round a frame it is given to the backing pixels.
fn same_size(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < 1.0 && (a.1 - b.1).abs() < 1.0
}

/// Which of `screens` (each display's full frame) the point is on, as an index.
///
/// Against the *full* frame, not the visible one: a pointer in the menu bar is still on that
/// screen, and testing the visible frame would fall through to another display.
pub fn screen_under(x: f64, y: f64, screens: &[Rect]) -> Option<usize> {
    screens
        .iter()
        .position(|f| x >= f.x && x < f.right() && y >= f.y && y < f.bottom())
}

/// Which of `screens` (each display's full frame) holds the largest part of `frame`, as an
/// index — `None` when it overlaps none of them.
///
/// The largest part, which is how AppKit picks a window's `screen` too: a panel dragged mostly
/// onto a second display belongs to that display, whichever one has the keyboard. Placing the
/// panel "where it was left" used to clamp it into `NSScreen::mainScreen` — the screen with the
/// *focused* window — so a panel left on display B was pulled to display A's edge whenever the
/// app the user was in sat on A (review, 2026-10-26).
pub fn screen_holding_most_of(frame: Rect, screens: &[Rect]) -> Option<usize> {
    screens
        .iter()
        .map(|screen| overlap(&frame, screen))
        .enumerate()
        .filter(|(_, area)| *area > 0.0)
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(index, _)| index)
}

/// Where an open panel should go once the displays have changed — `None` to leave it.
///
/// `screens` pairs each display's full frame with its visible frame, primary first. The panel
/// belongs to the display holding most of it, or to the primary when a display unplugged under it
/// left it on none, and is clamped into that display's visible frame unless it is already wholly
/// inside. A display that cannot hold the panel is mid-change ([`can_hold_panel`]) and is left for
/// the notification that follows it.
pub fn after_screens_changed(frame: Rect, screens: &[(Rect, Rect)]) -> Option<Rect> {
    let frames: Vec<Rect> = screens.iter().map(|(full, _)| *full).collect();
    let (_, bounds) = *screens.get(screen_holding_most_of(frame, &frames).unwrap_or(0))?;
    if !can_hold_panel(&bounds) || frame.is_inside(&bounds) {
        return None;
    }
    Some(clamp_into(frame, bounds))
}

/// The area two rectangles share, zero when they are apart.
fn overlap(a: &Rect, b: &Rect) -> f64 {
    let width = a.right().min(b.right()) - a.x.max(b.x);
    let height = a.bottom().min(b.bottom()) - a.y.max(b.y);
    width.max(0.0) * height.max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This machine: a 14" MacBook Pro, menu bar and Dock removed.
    fn laptop() -> Rect {
        Rect::new(0.0, 38.0, 1512.0, 906.0)
    }

    /// A second display to the right, as macOS lays one out in logical points.
    fn side_display() -> Rect {
        Rect::new(1512.0, 25.0, 2560.0, 1415.0)
    }

    #[test]
    fn a_window_already_inside_is_left_alone() {
        let bounds = laptop();
        let window = Rect::new(300.0, 200.0, 860.0, 600.0);
        assert_eq!(clamp_into(window, bounds), window);
        assert!(window.is_inside(&bounds));
    }

    #[test]
    fn a_cursor_in_the_bottom_right_corner_does_not_push_the_window_off_screen() {
        // The bug the old code had: it clamped `y.max(0)` and nothing else, so a
        // pointer near the right or bottom edge put most of the panel outside the
        // display. This is the assertion that was missing.
        let bounds = laptop();
        let placed = at_cursor(1510.0, 940.0, (860.0, 800.0), bounds);

        assert!(placed.is_inside(&bounds), "{placed:?} escaped {bounds:?}");
        assert_eq!(placed.right(), bounds.right());
        assert_eq!(placed.bottom(), bounds.bottom());
    }

    #[test]
    fn a_cursor_at_the_very_top_keeps_the_window_clear_of_the_menu_bar_and_notch() {
        // "i think it's being hidden behind the mac notch." The visible frame already
        // excludes both; the fix is using it, and then clamping to it.
        let bounds = laptop();
        let placed = at_cursor(700.0, 2.0, (860.0, 600.0), bounds);

        assert_eq!(placed.y, bounds.y, "the window must start below the menu bar");
        assert!(placed.is_inside(&bounds));
    }

    #[test]
    fn a_window_taller_than_the_screen_is_shrunk_rather_than_pushed_under_the_dock() {
        // Moving cannot fix this, so clamping the position alone would leave part of
        // the window permanently off screen — which is the requirement, not a nicety.
        // The default hub is 860×800 and a small laptop's visible height is less.
        let bounds = Rect::new(0.0, 38.0, 1280.0, 712.0);
        let placed = at_cursor(600.0, 400.0, (860.0, 800.0), bounds);

        assert_eq!(placed.height, bounds.height);
        assert_eq!(placed.width, 860.0, "width still fitted, so it is untouched");
        assert!(placed.is_inside(&bounds));
    }

    #[test]
    fn a_window_wider_than_the_screen_is_shrunk_too() {
        let bounds = Rect::new(0.0, 38.0, 600.0, 712.0);
        let placed = at_cursor(300.0, 300.0, (860.0, 400.0), bounds);

        assert_eq!(placed.width, 600.0);
        assert_eq!(placed.x, bounds.x);
        assert!(placed.is_inside(&bounds));
    }

    #[test]
    fn the_cursor_sits_just_inside_the_window_not_at_its_centre() {
        // The list grows down and right from the pointer, as every macOS context menu
        // does — so the row nearest your hand is the first one.
        //
        // A window small enough that no clamp fires, deliberately: this test is about
        // the anchor, and the clamping cases have their own tests. A larger one would
        // pass or fail on whether the clamp happened to kick in, which is a different
        // claim wearing this test's name.
        let bounds = laptop();
        let placed = at_cursor(500.0, 300.0, (400.0, 300.0), bounds);

        assert_eq!(placed.x, 500.0 - CURSOR_INSET);
        assert_eq!(placed.y, 300.0 - CURSOR_INSET);
        assert!(placed.is_inside(&bounds));
    }

    #[test]
    fn the_anchor_yields_to_the_bottom_edge_when_the_window_would_overhang() {
        // The inset is a preference; staying on screen is the requirement. A tall window
        // near the vertical middle of a laptop display already overhangs, so the clamp
        // fires and the cursor ends up *inside* the window rather than at its corner.
        let bounds = laptop();
        let placed = at_cursor(500.0, 400.0, (860.0, 600.0), bounds);

        assert_eq!(placed.y, bounds.bottom() - 600.0);
        assert!(placed.y < 400.0 - CURSOR_INSET, "the anchor gave way");
        assert!(placed.is_inside(&bounds));
    }

    #[test]
    fn a_second_display_is_clamped_to_its_own_bounds_not_the_primary() {
        // The old cursor path multiplied a *global* coordinate by *one screen's* scale
        // factor, so everything but the primary display was wrong. Working in points
        // against the containing screen's own visible frame is what removes the class.
        let bounds = side_display();
        let placed = at_cursor(4070.0, 1435.0, (860.0, 800.0), bounds);

        assert!(placed.is_inside(&bounds), "{placed:?} escaped {bounds:?}");
        assert!(placed.x >= 1512.0, "must stay on the second display");
    }

    /// The laptop and the side display as `NSScreen` frames: full height, menu bar included.
    fn two_full_frames() -> Vec<Rect> {
        vec![Rect::new(0.0, 0.0, 1512.0, 982.0), Rect::new(1512.0, 0.0, 2560.0, 1440.0)]
    }

    #[test]
    fn a_panel_left_on_the_second_display_belongs_to_that_display() {
        // "Where it was left" clamped against the screen with the keyboard focus, so a panel on
        // display B was dragged to display A's edge whenever the user's app was on A. Its own
        // screen is the one holding most of it — here B, though its corner is on A.
        let screens = two_full_frames();
        let mostly_on_b = Rect::new(1300.0, 200.0, 860.0, 800.0);
        assert_eq!(screen_holding_most_of(mostly_on_b, &screens), Some(1));

        let mostly_on_a = Rect::new(900.0, 100.0, 860.0, 800.0);
        assert_eq!(screen_holding_most_of(mostly_on_a, &screens), Some(0));
    }

    #[test]
    fn a_panel_on_no_display_has_no_screen_of_its_own() {
        // A display unplugged under it: the caller then falls back, rather than this inventing one.
        let orphan = Rect::new(5000.0, 3000.0, 860.0, 800.0);
        assert_eq!(screen_holding_most_of(orphan, &two_full_frames()), None);
        // Touching an edge is not being on it.
        let touching = Rect::new(-860.0, 0.0, 860.0, 800.0);
        assert_eq!(screen_holding_most_of(touching, &two_full_frames()), None);
    }

    #[test]
    fn the_pointer_is_on_the_display_whose_full_frame_contains_it_menu_bar_included() {
        let screens = two_full_frames();
        assert_eq!(screen_under(2000.0, 5.0, &screens), Some(1), "in B's menu bar");
        assert_eq!(screen_under(1511.0, 500.0, &screens), Some(0));
        assert_eq!(screen_under(1512.0, 500.0, &screens), Some(1), "edges belong to the right");
        assert_eq!(screen_under(-1.0, 500.0, &screens), None);
    }

    /// Each display as `(frame, visibleFrame)`: the laptop, and the side display to its right.
    fn laptop_and_side() -> Vec<(Rect, Rect)> {
        vec![
            (Rect::new(0.0, 0.0, 1512.0, 982.0), laptop()),
            (Rect::new(1512.0, 0.0, 2560.0, 1440.0), side_display()),
        ]
    }

    #[test]
    fn an_open_panel_whose_display_is_unplugged_comes_back_onto_the_one_that_is_left() {
        // Nothing watched for this: a borderless panel left off every screen, still holding the
        // keyboard, where nobody could see it or click it away.
        let on_the_side = Rect::new(2000.0, 300.0, 860.0, 800.0);
        let only_the_laptop = &laptop_and_side()[..1];

        let placed = after_screens_changed(on_the_side, only_the_laptop).expect("moved");
        assert!(placed.is_inside(&laptop()), "{placed:?}");
        assert_eq!((placed.width, placed.height), (860.0, 800.0), "it fits, so it keeps its size");
    }

    #[test]
    fn an_open_panel_still_inside_its_display_is_left_where_it_is() {
        let on_the_side = Rect::new(2000.0, 300.0, 860.0, 800.0);
        assert_eq!(after_screens_changed(on_the_side, &laptop_and_side()), None);
    }

    #[test]
    fn an_open_panel_overhanging_its_display_after_a_change_is_pulled_back_inside() {
        // A resolution drop, or the Dock moving: the panel now hangs off the laptop's edge.
        let overhanging = Rect::new(1000.0, 400.0, 860.0, 800.0);
        let placed = after_screens_changed(overhanging, &laptop_and_side()[..1]).expect("moved");
        assert!(placed.is_inside(&laptop()), "{placed:?}");
    }

    #[test]
    fn a_display_mid_change_is_not_a_place_to_move_an_open_panel_to() {
        let anywhere = Rect::new(2000.0, 300.0, 860.0, 800.0);
        let reconfiguring = [(Rect::new(0.0, 0.0, 1512.0, 982.0), Rect::new(0.0, 0.0, 0.0, 0.0))];
        assert_eq!(after_screens_changed(anywhere, &reconfiguring), None);
        assert_eq!(after_screens_changed(anywhere, &[]), None, "no displays at all");
    }

    #[test]
    fn centring_keeps_the_window_inside_a_short_screen() {
        let bounds = Rect::new(0.0, 38.0, 1280.0, 712.0);
        let placed = centred((860.0, 800.0), bounds);
        assert!(placed.is_inside(&bounds));
    }

    #[test]
    fn centring_puts_it_a_third_down_when_there_is_room() {
        let bounds = laptop();
        let placed = centred((860.0, 600.0), bounds);

        assert_eq!(placed.x, (1512.0 - 860.0) / 2.0);
        assert_eq!(placed.y, 38.0 + (906.0 - 600.0) / 3.0);
    }

    #[test]
    fn a_degenerate_screen_still_produces_a_rect_on_it() {
        // Defensive: `visibleFrame` has been observed as zero-sized during display
        // reconfiguration (a monitor waking, a resolution change). The window must not
        // be flung to a negative coordinate on the way through. `clamp_into` fits what it is
        // given — a 0×0 panel here — so `can_hold_panel` is what keeps a caller from asking.
        let bounds = Rect::new(0.0, 0.0, 0.0, 0.0);
        let placed = clamp_into(Rect::new(500.0, 500.0, 860.0, 800.0), bounds);

        assert_eq!(placed, Rect::new(0.0, 0.0, 0.0, 0.0));
        assert!(!can_hold_panel(&bounds));
    }

    #[test]
    fn a_screen_mid_change_cannot_hold_the_panel_and_a_real_one_can() {
        // The 0×0 `visibleFrame` of a reconfiguring display was clamped into, the panel became
        // 0×0, and it stayed invisible for the session. The smallest real screen is far larger.
        assert!(!can_hold_panel(&Rect::new(0.0, 0.0, 0.0, 0.0)));
        assert!(!can_hold_panel(&Rect::new(0.0, 25.0, 1512.0, 0.0)));
        assert!(can_hold_panel(&laptop()));
        assert!(can_hold_panel(&Rect::new(0.0, 0.0, MIN_PANEL_SIZE.0, MIN_PANEL_SIZE.1)));
    }

    #[test]
    fn a_screen_mid_change_hands_the_panel_to_the_primary_display() {
        // Left where it was, the panel came up on a display unplugged while it was hidden.
        let reconfiguring = Rect::new(1512.0, 0.0, 0.0, 0.0);
        assert_eq!(bounds_for_panel(reconfiguring, Some(laptop())), Some(laptop()));
        // A whole screen is used as it is.
        assert_eq!(bounds_for_panel(side_display(), Some(laptop())), Some(side_display()));
        // With nothing that can hold it, there is nowhere to put it.
        assert_eq!(bounds_for_panel(reconfiguring, Some(reconfiguring)), None);
        assert_eq!(bounds_for_panel(reconfiguring, None), None);
    }

    #[test]
    fn the_minimum_panel_size_is_the_one_tauri_conf_declares() {
        // One number, one home: the window's own minimum and the one placement refuses below.
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
        let clipboard = conf["app"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["label"] == "clipboard")
            .expect("the clipboard window");
        assert_eq!(clipboard["minWidth"].as_f64(), Some(MIN_PANEL_SIZE.0));
        assert_eq!(clipboard["minHeight"].as_f64(), Some(MIN_PANEL_SIZE.1));
    }

    #[test]
    fn a_size_a_small_screen_forced_is_not_remembered_and_the_panel_grows_back() {
        // The user's 860×800 is shown on a 712-point-tall screen and clamped. It used to be the
        // 712 that was saved on blur and placed from next time, so the panel never grew back.
        let mut size = ChosenSize::default();
        let small = Rect::new(0.0, 38.0, 1280.0, 712.0);

        let start = size.chosen((860.0, 800.0));
        let placed = clamp_into(Rect::new(0.0, 38.0, start.0, start.1), small);
        size.applied((placed.width, placed.height));
        assert_eq!(placed.height, 712.0, "the control: this show did shrink it");

        // Focus lost with the window still at the forced size: the user's size is what is saved.
        assert_eq!(size.chosen((placed.width, placed.height)), (860.0, 800.0));

        // The next show, on the laptop, starts from 860×800 again.
        let start = size.chosen((placed.width, placed.height));
        let placed = clamp_into(Rect::new(0.0, 38.0, start.0, start.1), laptop());
        size.applied((placed.width, placed.height));
        assert_eq!((placed.width, placed.height), (860.0, 800.0));
    }

    #[test]
    fn a_resize_after_a_forced_shrink_is_the_users_new_size() {
        // The user drags the shrunk panel to 700×600: that is their size now, not the old one.
        let mut size = ChosenSize::default();
        size.chosen((860.0, 800.0));
        size.applied((860.0, 712.0));

        assert_eq!(size.chosen((700.0, 600.0)), (700.0, 600.0));
        assert_eq!(size.chosen((700.0, 600.0)), (700.0, 600.0), "and it stays theirs");
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(256))]

            #[test]
            fn every_finite_window_clamps_to_a_finite_rect_wholly_inside_its_display(
                bx in -20_000.0f64..20_000.0,
                by in -20_000.0f64..20_000.0,
                bw in 420.0f64..6_000.0,
                bh in 400.0f64..4_000.0,
                x in -40_000.0f64..40_000.0,
                y in -40_000.0f64..40_000.0,
                width in 0.0f64..8_000.0,
                height in 0.0f64..8_000.0,
            ) {
                let bounds = Rect::new(bx, by, bw, bh);
                let placed = clamp_into(Rect::new(x, y, width, height), bounds);
                prop_assert!([placed.x, placed.y, placed.width, placed.height].iter().all(|n| n.is_finite()));
                prop_assert!(placed.is_inside(&bounds), "{placed:?} escaped {bounds:?}");
                prop_assert_eq!(clamp_into(placed, bounds), placed, "clamping was not idempotent");
            }

            #[test]
            fn an_orphaned_panel_returns_whole_to_primary_from_any_direction(
                primary_x in -5_000.0f64..5_000.0,
                primary_y in -5_000.0f64..5_000.0,
                width in 420.0f64..3_000.0,
                height in 400.0f64..2_000.0,
                side in 0usize..4,
            ) {
                let primary = Rect::new(primary_x, primary_y, width, height);
                let gap = 10_000.0;
                let orphan = match side {
                    0 => Rect::new(primary.x - gap, primary.y, 860.0, 800.0),
                    1 => Rect::new(primary.right() + gap, primary.y, 860.0, 800.0),
                    2 => Rect::new(primary.x, primary.y - gap, 860.0, 800.0),
                    _ => Rect::new(primary.x, primary.bottom() + gap, 860.0, 800.0),
                };
                let placed = after_screens_changed(orphan, &[(primary, primary)]).expect("the orphan must move");
                prop_assert!(placed.is_inside(&primary), "{placed:?} escaped {primary:?}");
            }
        }
    }
}
