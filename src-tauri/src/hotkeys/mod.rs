//! Global hotkey registry.

pub mod double_tap;
pub mod registry;

use tauri_plugin_global_shortcut::Shortcut;

/// Which surface owns the accelerator that just fired.
///
/// Exists because comparing accelerators as **strings** does not work, and failed
/// silently: the hotkey registered, the keypress arrived, and nothing happened.
///
/// The two sides spell the same chord differently. Settings store what a human
/// wrote and what `global-hotkey` parses — `"CmdOrCtrl+Shift+M"`. The handler
/// receives a `Shortcut`, whose `to_string()` goes through
/// `HotKey::into_string()` (global-hotkey 0.8.0, src/hotkey.rs:117) and emits
/// `"shift+super+KeyM"`. Three differences, each enough on its own:
///
/// | | stored | received |
/// |---|---|---|
/// | modifier names | `CmdOrCtrl`, `Shift` | `super`, `shift` |
/// | order | as written | always SHIFT, CONTROL, ALT, SUPER |
/// | key | `M` | `KeyM` |
///
/// So the comparison is done on *parsed* shortcuts. `Shortcut: FromStr` is the
/// same parser the registration used, which is the point: a format change in the
/// plugin moves both sides together and cannot silently unroute every hotkey
/// again.
///
/// An unparseable stored accelerator is skipped rather than propagated. It cannot
/// have registered in the first place, so it cannot be the chord that fired.
pub fn surface_for_shortcut(
    bindings: &[(crate::contracts::SurfaceId, String)],
    fired: &Shortcut,
) -> Option<crate::contracts::SurfaceId> {
    bindings
        .iter()
        .find(|(_, accelerator)| {
            accelerator
                .parse::<Shortcut>()
                .is_ok_and(|parsed| parsed == *fired)
        })
        .map(|(surface, _)| *surface)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::SurfaceId;

    /// The bug this module exists for, stated as an assertion.
    #[test]
    fn a_stored_accelerator_does_not_equal_the_string_the_handler_receives() {
        let fired: Shortcut = "CmdOrCtrl+Shift+M".parse().unwrap();

        // If this ever becomes equal, string comparison would start working and
        // this module could go — but silently, so assert it rather than assume it.
        assert_ne!(
            fired.to_string(),
            "CmdOrCtrl+Shift+M",
            "the plugin's own spelling differs from the stored one; that is the whole problem"
        );
    }

    #[test]
    fn routes_a_chord_whose_two_spellings_disagree() {
        let bindings = vec![
            (SurfaceId::Clipboard, "CmdOrCtrl+Shift+M".to_owned()),
            (SurfaceId::Ask, "Alt+Space".to_owned()),
        ];

        // Exactly what the global-shortcut handler is handed.
        let fired: Shortcut = "CmdOrCtrl+Shift+M".parse().unwrap();
        assert_eq!(
            surface_for_shortcut(&bindings, &fired),
            Some(SurfaceId::Clipboard)
        );

        let fired: Shortcut = "Alt+Space".parse().unwrap();
        assert_eq!(surface_for_shortcut(&bindings, &fired), Some(SurfaceId::Ask));
    }

    /// macOS only, and for the same reason as `appicon.rs`'s bundle test: the assertion is
    /// that `Command`, `Cmd`, `Super` and `CmdOrCtrl` are ONE modifier, which is true on
    /// macOS and false elsewhere — `tauri-plugin-global-shortcut` parses `Super` to the
    /// Windows/Linux key. So this is a statement about the platform, and gating it is what
    /// lets the Rust suite run in a Linux container at all.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_equivalent_chord_written_differently_still_routes() {
        // `Command`, `Cmd`, `Super` and `CmdOrCtrl` are the same modifier on
        // macOS, and a user editing settings.json by hand may write any of them.
        // Parsing makes them equal; string comparison would not.
        let bindings = vec![(SurfaceId::Clipboard, "Command+Shift+M".to_owned())];
        let fired: Shortcut = "CmdOrCtrl+Shift+M".parse().unwrap();

        assert_eq!(
            surface_for_shortcut(&bindings, &fired),
            Some(SurfaceId::Clipboard)
        );
    }

    #[test]
    fn an_unbound_chord_routes_nowhere() {
        let bindings = vec![(SurfaceId::Clipboard, "CmdOrCtrl+Shift+M".to_owned())];
        let fired: Shortcut = "CmdOrCtrl+Shift+J".parse().unwrap();

        assert_eq!(surface_for_shortcut(&bindings, &fired), None);
    }

    #[test]
    fn an_unparseable_binding_is_skipped_rather_than_panicking() {
        // The settings file is user-editable, so this is reachable. It also could
        // never have registered, so it cannot be the chord that fired.
        let bindings = vec![
            (SurfaceId::Clipboard, "not-a-chord".to_owned()),
            (SurfaceId::Ask, "Alt+Space".to_owned()),
        ];
        let fired: Shortcut = "Alt+Space".parse().unwrap();

        assert_eq!(surface_for_shortcut(&bindings, &fired), Some(SurfaceId::Ask));
    }
}
