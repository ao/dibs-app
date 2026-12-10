//! Remembering where each surface's window was.
//!
//! `appearance.popupAt = "lastPosition"` is the shipped default, so this is not a
//! nicety — it is how the panel behaves out of the box. The user drags the panel
//! once to where they like it and it stays there, across restarts.
//!
//! Position is stored as a **fraction of the screen**, not as pixels. Absolute
//! coordinates break the moment a display is unplugged or the resolution changes:
//! the panel restores off-screen and the app looks broken while working perfectly.
//! Maccy stores fractions for the same reason.
//!
//! This lives in its own `window-state.json` rather than in `settings.json`
//! because it is runtime state, not a preference. Two consequences that both
//! matter: the settings schema stays a list of things a human would want to
//! change, and a corrupted geometry cannot take the user's real settings with it.

use crate::contracts::SurfaceId;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use tauri::{PhysicalSize, WebviewWindow};

/// A remembered window geometry.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    /// Horizontal position as a fraction of the monitor's width, 0.0..=1.0.
    pub x_fraction: f64,
    /// Vertical position as a fraction of the monitor's height, 0.0..=1.0.
    pub y_fraction: f64,
    /// The size, in **points** when `points` is set and in physical pixels when it is not.
    pub width: u32,
    pub height: u32,
    /// Whether `width` and `height` are points. Absent in files written before 0.1.6.
    ///
    /// They used to be physical pixels, and that is the bug a tester hit on 2026-10-22: a
    /// size saved on a 1× display (860×800 pixels = 860×800 points) came back on the 2×
    /// laptop screen as 860×800 *pixels* — 430×400 points, half size — and the panel could
    /// not be resized to undo it. Points mean the same size on every display. A size from
    /// an older file says nothing about which display it was measured on, so it is not
    /// guessed at: [`WindowGeometry::size_in_points`] ignores it and the window keeps its
    /// configured size. The position, a fraction of the screen, means the same in both.
    #[serde(default)]
    pub points: bool,
}

impl WindowGeometry {
    /// Clamp fractions into range and enforce a minimum size.
    ///
    /// Defends against a corrupted settings file putting the panel off-screen or
    /// at zero size — states a user cannot recover from without editing JSON,
    /// because the window they would use to fix it is the broken one.
    pub fn sanitised(self) -> Self {
        Self {
            x_fraction: self.x_fraction.clamp(0.0, 0.98),
            y_fraction: self.y_fraction.clamp(0.0, 0.98),
            width: self.width.clamp(200, 4000),
            height: self.height.clamp(120, 4000),
            points: self.points,
        }
    }

    /// The size to restore, in points — `None` for a size from before 0.1.6, which was
    /// measured in pixels on an unknown display (see [`WindowGeometry::points`]), and `None` for
    /// one below the panel's minimum (`geometry::MIN_PANEL_SIZE`).
    ///
    /// The second is not hypothetical. 0.1.6 to 0.1.8 saved 0×0: a 0×0 `visibleFrame` while a
    /// display reconfigured clamped the panel to nothing, and blur wrote that down. A size the
    /// user cannot drag the window down to is not theirs, so it is not restored — the window keeps
    /// its configured size, 860×800, rather than coming back at the minimum.
    pub fn size_in_points(&self) -> Option<(f64, f64)> {
        let (min_width, min_height) = crate::platform::geometry::MIN_PANEL_SIZE;
        let size = (f64::from(self.width), f64::from(self.height));
        (self.points && size.0 >= min_width && size.1 >= min_height).then_some(size)
    }

    /// Where this puts a window on a monitor whose top-left corner is at `origin` and which
    /// measures `size`, both in points — the same fraction of it that was saved.
    pub fn placed_on(&self, origin: (f64, f64), size: (f64, f64)) -> Restored {
        Restored {
            origin: (
                origin.0 + self.x_fraction * size.0,
                origin.1 + self.y_fraction * size.1,
            ),
            // Only a size measured in points. An older pixel size is dropped rather than applied:
            // applying it is exactly how a panel came back at half size (`WindowGeometry::points`).
            size: self.size_in_points(),
        }
    }
}

/// Where a remembered geometry puts a window now, in points, top-left origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Restored {
    pub origin: (f64, f64),
    /// `None` keeps the window's configured size (see [`WindowGeometry::size_in_points`]).
    pub size: Option<(f64, f64)>,
}

/// Per-surface geometry, persisted to `window-state.json`.
pub struct WindowState {
    path: PathBuf,
    entries: RwLock<HashMap<String, WindowGeometry>>,
    write_lock: Mutex<()>,
}

impl WindowState {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("window-state.json");
        let entries = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, WindowGeometry>>(&s).ok())
            .unwrap_or_default();

        Self {
            path,
            entries: RwLock::new(entries),
            write_lock: Mutex::new(()),
        }
    }

    pub fn get(&self, surface: SurfaceId) -> Option<WindowGeometry> {
        self.entries
            .read()
            .unwrap()
            .get(surface.label())
            .copied()
            .map(WindowGeometry::sanitised)
    }

    pub fn put(&self, surface: SurfaceId, geometry: WindowGeometry) -> Result<(), String> {
        self.entries
            .write()
            .unwrap()
            .insert(surface.label().to_string(), geometry.sanitised());
        self.persist()
    }

    fn persist(&self) -> Result<(), String> {
        let _guard = self.write_lock.lock().unwrap();
        let json = serde_json::to_string_pretty(&*self.entries.read().unwrap())
            .map_err(|e| e.to_string())?;

        if let Some(parent) = self.path.parent() {
            crate::private_files::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        // Write-then-rename so Dibs crashing mid-write cannot leave a truncated file
        // that fails to parse on next launch. Deliberately *not* flushed, unlike
        // `settings.json`: this runs every time a panel loses focus (`lib.rs`'s
        // `Focused(false)` arm, on the main thread), a flush costs ~6 ms, and what a
        // kernel panic or power loss can do to it without one — lose the newest
        // position, or leave a file `load` cannot parse and so ignores — costs the user
        // one drag of the panel. Owner-only (0600), like everything in the directory.
        crate::private_files::replace(
            &self.path,
            json.as_bytes(),
            crate::private_files::Flush::No,
        )
        // `Flush::No` asks for no flush, so it cannot end in `Replaced::NotFlushed`.
        .map(drop)
        .map_err(|e| e.to_string())
    }
}

/// Persist a surface's current geometry.
///
/// Called on hide rather than on every move: a drag emits a move event per frame,
/// and each save is a JSON write plus a rename.
///
/// `chosen` is the size to keep, in points, when the panel knows it better than the window's
/// measurement — the user's size, while a small screen has forced a smaller one
/// (`geometry::ChosenSize`). Saving the measurement there shrank the panel for good.
pub fn save(
    state: &WindowState,
    surface: SurfaceId,
    window: &WebviewWindow,
    chosen: Option<(f64, f64)>,
) -> Result<(), String> {
    let monitor = window
        .current_monitor()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "no current monitor".to_string())?;

    let PhysicalSize {
        width: mw,
        height: mh,
    } = *monitor.size();
    if mw == 0 || mh == 0 {
        return Err("monitor reported zero size".into());
    }

    let origin = *monitor.position();
    let pos = window.outer_position().map_err(|e| e.to_string())?;
    let size = window.outer_size().map_err(|e| e.to_string())?;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;

    // Points: what the window measures on the display it is on now, divided by that display's
    // scale (`WindowGeometry::points`) — unless the panel says the user chose otherwise.
    let (width, height) = chosen.unwrap_or((
        f64::from(size.width) / scale,
        f64::from(size.height) / scale,
    ));
    let geometry = WindowGeometry {
        x_fraction: (pos.x - origin.x) as f64 / mw as f64,
        y_fraction: (pos.y - origin.y) as f64 / mh as f64,
        width: width.round() as u32,
        height: height.round() as u32,
        points: true,
    };

    state.put(surface, geometry)
}

/// Where a surface's remembered geometry puts its window now — `Ok(None)` when nothing was
/// saved, and the caller falls back to the configured popup position.
///
/// Computed here and applied by the panel (`MacPanel::restore`), on the `NSPanel` itself. This
/// used to apply it through Tauri's size and position setters, which tao only queues: a launch
/// that shows the hub inside `setup` (a handover, a first run's tour) placed the panel before the
/// restore had landed (`MacPanel::reposition` says why that queue matters).
pub fn restore_target(
    state: &WindowState,
    surface: SurfaceId,
    window: &WebviewWindow,
) -> Result<Option<Restored>, String> {
    let Some(geometry) = state.get(surface) else {
        return Ok(None);
    };

    let monitor = window
        .current_monitor()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "no current monitor".to_string())?;
    // The monitor's own scale, so physical becomes points on the display the fractions are of.
    let scale = monitor.scale_factor();
    let origin = monitor.position().to_logical::<f64>(scale);
    let size = monitor.size().to_logical::<f64>(scale);

    Ok(Some(geometry.placed_on(
        (origin.x, origin.y),
        (size.width, size.height),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitising_clamps_off_screen_fractions() {
        let g = WindowGeometry {
            x_fraction: 4.2,
            y_fraction: -1.0,
            width: 450,
            height: 800,
            points: true,
        }
        .sanitised();

        // A fraction above 1.0 would place the panel entirely off the right edge,
        // leaving the user no way to drag it back.
        assert!(g.x_fraction <= 0.98);
        assert!(g.y_fraction >= 0.0);
    }

    #[test]
    fn sanitising_enforces_a_usable_minimum_size() {
        let g = WindowGeometry {
            x_fraction: 0.5,
            y_fraction: 0.5,
            width: 0,
            height: 0,
            points: true,
        }
        .sanitised();

        assert!(g.width >= 200);
        assert!(g.height >= 120);
    }

    /// 0.1.6–0.1.8 saved 0×0 (a reconfiguring display's 0×0 visible frame, clamped into, then
    /// saved on blur). Raised to the minimum it came back a 420×400 panel; it is not a size the
    /// user chose, so none is restored and the window keeps its configured 860×800.
    #[test]
    fn a_saved_size_below_the_panels_minimum_is_not_restored() {
        let dir = tempfile::tempdir().unwrap();
        let state = WindowState::load(dir.path());
        let zero = WindowGeometry {
            x_fraction: 0.3,
            y_fraction: 0.1,
            width: 0,
            height: 0,
            points: true,
        };
        state.put(SurfaceId::Clipboard, zero).unwrap();

        let got = state.get(SurfaceId::Clipboard).unwrap();
        assert_eq!(got.size_in_points(), None);
        assert_eq!(got.placed_on((0.0, 0.0), (1512.0, 982.0)).size, None);
        assert_eq!(got.x_fraction, 0.3, "the position is still restored");

        // The control: the minimum itself is a size the user can drag to, so it is theirs.
        let (min_width, min_height) = crate::platform::geometry::MIN_PANEL_SIZE;
        let at_min = WindowGeometry {
            width: min_width as u32,
            height: min_height as u32,
            ..zero
        };
        assert_eq!(at_min.size_in_points(), Some((min_width, min_height)));
    }

    #[test]
    fn sanitising_leaves_sane_geometry_untouched() {
        // The user's actual Maccy geometry (spec §7.4): 450x800 at roughly
        // 0.62/0.77 of the screen.
        let original = WindowGeometry {
            x_fraction: 0.6177777777777778,
            y_fraction: 0.7663716814159292,
            width: 450,
            height: 800,
            points: true,
        };
        assert_eq!(original.sanitised(), original);
    }

    #[test]
    fn a_size_saved_before_points_is_not_restored() {
        // A 0.1.5 file: the size is pixels on a display nobody recorded. A tester's 860×800
        // from a 1× screen came back at half size on a 2× one; dropping it is the fix.
        let legacy: WindowGeometry = serde_json::from_str(
            r#"{"x_fraction":0.3,"y_fraction":0.1,"width":860,"height":800}"#,
        )
        .unwrap();
        assert!(!legacy.points);
        assert_eq!(legacy.size_in_points(), None);
        // The position is a fraction of the screen, the same on either display, so it stays.
        assert_eq!(legacy.sanitised().x_fraction, 0.3);
    }

    #[test]
    fn a_size_saved_in_points_is_restored_as_points() {
        let geometry = WindowGeometry {
            x_fraction: 0.3,
            y_fraction: 0.1,
            width: 860,
            height: 800,
            points: true,
        };
        assert_eq!(geometry.size_in_points(), Some((860.0, 800.0)));
        let json = serde_json::to_string(&geometry).unwrap();
        assert!(json.contains(r#""points":true"#), "{json}");
    }

    /// A remembered position is the same fraction of whichever monitor it comes back on, in
    /// points — here a second display to the right of a laptop, the case where an origin of
    /// zero would be assumed and wrong.
    #[test]
    fn a_restored_position_is_the_saved_fraction_of_the_monitor_in_points() {
        let geometry = WindowGeometry {
            x_fraction: 0.25,
            y_fraction: 0.5,
            width: 860,
            height: 800,
            points: true,
        };
        let placed = geometry.placed_on((1512.0, 0.0), (2560.0, 1440.0));
        assert_eq!(placed.origin, (1512.0 + 640.0, 720.0));
        assert_eq!(placed.size, Some((860.0, 800.0)));

        // And a pre-0.1.6 size is not applied, whatever the monitor.
        let legacy = WindowGeometry { points: false, ..geometry };
        assert_eq!(legacy.placed_on((0.0, 0.0), (1512.0, 982.0)).size, None);
    }

    #[test]
    fn geometry_round_trips_through_json() {
        let original = WindowGeometry {
            x_fraction: 0.25,
            y_fraction: 0.33,
            width: 450,
            height: 800,
            points: true,
        };
        let json = serde_json::to_value(original).unwrap();
        let back: WindowGeometry = serde_json::from_value(json).unwrap();
        assert_eq!(original, back);
    }

    #[test]
    fn geometry_is_stored_per_surface_not_shared() {
        // Clipboard is 450x800 and Ask is 640x480; sharing one entry would make
        // each surface resize the other every time it closed.
        let dir = tempfile::tempdir().unwrap();
        let state = WindowState::load(dir.path());

        let clip = WindowGeometry {
            x_fraction: 0.6,
            y_fraction: 0.7,
            width: 450,
            height: 800,
            points: true,
        };
        let ask = WindowGeometry {
            x_fraction: 0.2,
            y_fraction: 0.2,
            width: 640,
            height: 480,
            points: true,
        };

        state.put(SurfaceId::Clipboard, clip).unwrap();
        state.put(SurfaceId::Ask, ask).unwrap();

        assert_eq!(state.get(SurfaceId::Clipboard), Some(clip));
        assert_eq!(state.get(SurfaceId::Ask), Some(ask));
    }

    #[test]
    fn geometry_persists_across_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let geometry = WindowGeometry {
            x_fraction: 0.42,
            y_fraction: 0.5,
            width: 500,
            height: 900,
            points: true,
        };

        {
            let state = WindowState::load(dir.path());
            state.put(SurfaceId::Clipboard, geometry).unwrap();
        }

        let reloaded = WindowState::load(dir.path());
        assert_eq!(reloaded.get(SurfaceId::Clipboard), Some(geometry));
    }

    #[test]
    fn an_absent_surface_returns_none_rather_than_a_default() {
        // The caller must be able to tell "never positioned" from "positioned at
        // 0,0", because those want different behaviour on first show.
        let dir = tempfile::tempdir().unwrap();
        let state = WindowState::load(dir.path());
        assert_eq!(state.get(SurfaceId::Ask), None);
    }

    #[test]
    fn a_corrupt_state_file_degrades_to_empty_rather_than_failing_to_launch() {
        // Losing a remembered window position is a shrug; refusing to start
        // because of it is not.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("window-state.json"), "{ not json").unwrap();

        let state = WindowState::load(dir.path());

        assert_eq!(state.get(SurfaceId::Clipboard), None);
    }

    #[test]
    fn stored_geometry_is_sanitised_on_the_way_in_and_out() {
        let dir = tempfile::tempdir().unwrap();
        let state = WindowState::load(dir.path());

        state
            .put(
                SurfaceId::Clipboard,
                WindowGeometry {
                    x_fraction: 99.0,
                    y_fraction: 99.0,
                    width: 1,
                    height: 1,
                    points: true,
                },
            )
            .unwrap();

        let got = state.get(SurfaceId::Clipboard).unwrap();
        assert!(got.x_fraction <= 0.98);
        assert!(got.width >= 200);
    }

    /// Where the user keeps the panel is not a secret, but it lives in the same
    /// directory as their history and was measured 0644 there. One rule for the
    /// whole directory is a rule nobody has to remember the exceptions to.
    #[cfg(unix)]
    #[test]
    fn the_window_state_file_is_written_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        crate::private_files::assert_the_default_would_be_loose(dir.path());
        let state = WindowState::load(dir.path());
        let geometry = WindowGeometry { x_fraction: 0.5, y_fraction: 0.5, width: 450, height: 800, points: true };

        state.put(SurfaceId::Clipboard, geometry).unwrap();

        let mode = std::fs::metadata(dir.path().join("window-state.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
