//! Where a shortcut run from a clip's verbs (→ / ⌘K) sends what it gave back, and who may ask.
//!
//! A verb's new clip is written with Dibs's private provenance marker
//! (`ipc::commands::run_action`). Its registration says capture should record it, so the normal
//! pipeline still handles every new clip while an unregistered marked write fails closed.
//! A shortcut is not like the other verbs: it can take as long as it likes (a dialog, a web request),
//! and by the time it ends the user may have copied something else. Writing over that would lose
//! the user's own copy to a result they may have forgotten they asked for.

use crate::contracts::{ActionResult, ToastVariant};

/// What becomes of a verb's output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// The clipboard, registered for normal capture; it becomes history and is what ⌘V pastes.
    Clipboard,
    /// The history only: the user copied something since the run started, and that stays.
    HistoryOnly,
}

/// Where the output of a run that started at `copied_at_start` (the clipboard's `changeCount`)
/// goes, now that the count is `copied_now`.
pub fn delivery(copied_at_start: u64, copied_now: u64) -> Delivery {
    if copied_now == copied_at_start {
        Delivery::Clipboard
    } else {
        Delivery::HistoryOnly
    }
}

fn copied_and_kept() -> ActionResult {
    ActionResult::Toast {
        message: "Copied and kept in your history.".into(),
        variant: ToastVariant::Info,
    }
}

fn kept_not_copied(message: &str) -> ActionResult {
    ActionResult::Toast {
        message: format!("Kept in your history, but not copied — {message}"),
        variant: ToastVariant::Error,
    }
}

fn neither_copied_nor_kept(message: &str) -> ActionResult {
    ActionResult::Toast {
        message: format!("Neither copied nor kept — {message}"),
        variant: ToastVariant::Error,
    }
}

/// The toast for a result that went to the history only — said, because the user may press ⌘V
/// expecting the shortcut's output and get what they copied since.
pub fn kept_in_history() -> ActionResult {
    ActionResult::Toast {
        message: "The shortcut's result is in your history. Your clipboard still holds what you copied while it ran.".into(),
        variant: ToastVariant::Info,
    }
}

/// `run_action`'s gate for a shortcut verb: from the clipboard panel's page and no other. Ask's
/// page draws model output, and must never be able to run something (`commands`' module docs);
/// `run_action` itself gates only a file noun.
pub fn refuse_off_the_panel(label: &str, action_id: &str) -> Result<(), String> {
    if super::catalog::shortcut_id(action_id).is_some() {
        crate::ipc::commands::require_panel(label)?;
    }
    Ok(())
}

/// The folder the history keeps a large result's bytes in (`capture_once`'s `app_data_dir`, the
/// capture poller's own), as Tauri found it — or why there is none. **Never the current folder**:
/// `unwrap_or_default()` made a lookup that failed the empty path, and a relative path is the
/// current folder too, which for an app is `/` or wherever it was launched from.
///
/// Ask filing, image text, file copies and every verb use this, not only Shortcuts, so the message
/// names no surface: it said "the shortcut's result" on all of them (R16G-8).
pub fn history_folder<E: std::fmt::Display>(found: Result<std::path::PathBuf, E>) -> Result<std::path::PathBuf, String> {
    match found {
        Ok(dir) if dir.is_absolute() => Ok(dir),
        Ok(dir) => Err(format!("Dibs's own folder came back as {dir:?}, not a full path, so the result was not kept.")),
        Err(e) => Err(format!("Dibs could not find its own folder, so the result was not kept: {e}")),
    }
}

/// What a shortcut result says when history alone was possible but capture is paused.
pub const PAUSED_NOT_KEPT: &str =
    "Capture is paused, so the shortcut's result was not kept. Your clipboard still holds what you copied while it ran.";

/// What a shortcut result says when history alone was possible and another rule refused it.
pub const RULE_NOT_KEPT: &str =
    "The shortcut's result was not kept: you copied something while it ran, and your history's rules refused it.";

const ERASED_NOT_KEPT: &str =
    "The shortcut's result was erased before the clipboard write finished, so it is not in your history.";

fn history_only_refusal(reason: crate::self_write::HistoryRefusal) -> ActionResult {
    ActionResult::Toast {
        message: match reason {
            crate::self_write::HistoryRefusal::Paused => PAUSED_NOT_KEPT,
            crate::self_write::HistoryRefusal::Rule => RULE_NOT_KEPT,
            crate::self_write::HistoryRefusal::Gone => ERASED_NOT_KEPT,
        }
        .into(),
        variant: ToastVariant::Info,
    }
}

/// What a verb on a clip delivers, done — `run_action`'s last step. Every new clip is inserted
/// synchronously through `self_write::record_new_clip`; a clipboard delivery then makes a separate
/// suppress-only pasteboard write. A shortcut that observed another copy skips that write and says
/// that its result is in history. What was inserted or deduped is returned so the caller can notify
/// the list and sync before reporting success.
///
/// `app_data_dir` is [`history_folder`]'s answer and is required for either route because the
/// direct insertion may store a large flavor there.
#[derive(Debug, Clone, Copy)]
pub struct DeliveryOrigin<'a> {
    copied_at_start: Option<u64>,
    source_clips: &'a [String],
}

impl<'a> DeliveryOrigin<'a> {
    pub fn new(copied_at_start: Option<u64>, source_clips: &'a [String]) -> Self {
        Self { copied_at_start, source_clips }
    }
}

pub fn deliver(
    result: ActionResult,
    origin: DeliveryOrigin<'_>,
    clipboard: &dyn crate::platform::Clipboard,
    focused: &dyn crate::platform::FocusedApp,
    store: &crate::store::Store,
    settings: &crate::settings::Settings,
    app_data_dir: Result<&std::path::Path, &str>,
) -> Result<(ActionResult, Option<crate::capture::CaptureOutcome>), String> {
    let DeliveryOrigin { copied_at_start, source_clips } = origin;
    let (ActionResult::NewClip { text } | ActionResult::ReplaceClip { text }) = &result else {
        return Ok((result, None));
    };
    let to = copied_at_start.map_or(Delivery::Clipboard, |at_start| delivery(at_start, clipboard.change_count()));
    let provenance = crate::self_write::WriteProvenance::from_clips(source_clips);
    // Either route: nothing reached the clipboard (a history-only result never touches it) and
    // nothing was kept, so it is decision 10's "neither" toast. A raw error reached the user as
    // ActionsPanel's "<title>: The result was not saved…" (R16G-8).
    let folder = match app_data_dir {
        Ok(folder) => folder,
        Err(message) => return Ok((neither_copied_nor_kept(message), None)),
    };
    let history = match crate::self_write::record_new_clip(
        store,
        focused,
        settings,
        folder,
        &[(crate::capture::classify::UTI_TEXT.to_owned(), text.as_bytes().to_vec())],
        provenance.clone(),
    ) {
        Ok(history) => history,
        Err(message) => return Ok((neither_copied_nor_kept(&message), None)),
    };
    match to {
        Delivery::Clipboard => {
            let copy = crate::self_write::write(
                store,
                clipboard,
                &[(crate::capture::classify::UTI_TEXT.to_owned(), text.as_bytes().to_vec())],
                provenance,
            );
            let history = history.verified_after_clipboard_write(store);
            match (history, copy) {
                (crate::self_write::NewClipRecord::Kept(recorded), Ok(())) => {
                    Ok((copied_and_kept(), Some(*recorded)))
                }
                (crate::self_write::NewClipRecord::Kept(_), Err(message))
                    if crate::self_write::erase_started(&message) =>
                {
                    Ok((neither_copied_nor_kept(&message), None))
                }
                (crate::self_write::NewClipRecord::Kept(recorded), Err(message)) => {
                    // The row has committed and will be announced. The copy failure must not hide
                    // that durable outcome or invite a retry that only bumps the row again.
                    Ok((kept_not_copied(&message), Some(*recorded)))
                }
                (crate::self_write::NewClipRecord::NotKept(reason), Ok(())) => Ok((
                    ActionResult::Toast {
                        message: reason.copied_message().into(),
                        variant: ToastVariant::Info,
                    },
                    None,
                )),
                (crate::self_write::NewClipRecord::NotKept(reason), Err(message)) => Ok((
                    neither_copied_nor_kept(&format!(
                        "{}; the clipboard write failed: {message}",
                        reason.reason()
                    )),
                    None,
                )),
            }
        }
        Delivery::HistoryOnly => match history {
            crate::self_write::NewClipRecord::Kept(recorded) => {
                Ok((kept_in_history(), Some(*recorded)))
            }
            crate::self_write::NewClipRecord::NotKept(reason) => {
                Ok((history_only_refusal(reason), None))
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::catalog::{action_id, tests::ID_A};

    #[test]
    fn direct_history_has_no_provenance_free_production_door() {
        let source = include_str!("deliver.rs");
        let production = source.split("#[cfg(test)]").next().unwrap();
        assert!(!production.contains("record_without_the_clipboard"));
    }

    #[test]
    fn a_result_goes_to_the_clipboard_only_while_nothing_new_was_copied() {
        assert_eq!(delivery(41, 41), Delivery::Clipboard);
        assert_eq!(delivery(41, 42), Delivery::HistoryOnly, "a run that ended after the user copied wrote over their copy");
        assert_eq!(delivery(41, 45), Delivery::HistoryOnly);
    }

    struct Desk {
        clipboard: crate::platform::fake::FakeClipboard,
        app: crate::platform::fake::FakeFocusedApp,
        store: crate::store::Store,
        settings: crate::settings::Settings,
        dir: tempfile::TempDir,
    }

    fn desk() -> Desk {
        let dir = tempfile::tempdir().unwrap();
        Desk {
            clipboard: crate::platform::fake::FakeClipboard::new(),
            app: crate::platform::fake::FakeFocusedApp::new(),
            store: crate::store::Store::open_in_memory().unwrap(),
            settings: crate::settings::Settings::load(dir.path()),
            dir,
        }
    }

    fn seed_text(d: &Desk, text: &str, focused: &dyn crate::platform::FocusedApp) -> Option<crate::capture::CaptureOutcome> {
        let board = crate::platform::fake::FakeClipboard::new();
        board.set_text(text);
        crate::capture::capture_once(&board, focused, &d.store, &d.settings, d.dir.path()).unwrap()
    }

    fn deliver_on(d: &Desk, result: ActionResult, at_start: Option<u64>) -> (ActionResult, Option<crate::capture::CaptureOutcome>) {
        deliver(result, DeliveryOrigin::new(at_start, &[]), &d.clipboard, &d.app, &d.store, &d.settings, Ok(d.dir.path())).unwrap()
    }

    fn clipboard_text(d: &Desk) -> Option<String> {
        use crate::platform::Clipboard;
        match d.clipboard.read_at_most(crate::capture::classify::UTI_TEXT, u64::MAX) {
            crate::platform::FlavorRead::Bytes(bytes) => Some(String::from_utf8(bytes).unwrap()),
            _ => None,
        }
    }

    /// F5-4's original premise: pause means nothing new is recorded, whichever path produced it.
    #[test]
    fn a_shortcut_that_ends_while_capture_is_paused_says_so_and_keeps_nothing() {
        use crate::platform::Clipboard;
        let d = desk();
        d.settings.set(crate::tray::KEY_CAPTURE_PAUSED, serde_json::json!(true)).unwrap();
        d.clipboard.set_text("before");
        let at_start = d.clipboard.change_count();
        d.clipboard.set_text("the user's own copy");
        let (said, recorded) = deliver_on(&d, ActionResult::NewClip { text: "bonjour".into() }, Some(at_start));
        assert!(recorded.is_none(), "{recorded:?}");
        assert_eq!(crate::store::clips::count(&d.store).unwrap(), 0);
        assert_eq!(clipboard_text(&d).as_deref(), Some("the user's own copy"));
        let ActionResult::Toast { message, .. } = said else { panic!("{said:?}") };
        assert_eq!(message, PAUSED_NOT_KEPT);
    }

    #[test]
    fn a_rule_that_refuses_history_still_allows_a_clipboard_delivery_and_says_both_outcomes() {
        let _writes = crate::self_write::serialise_tests();
        let d = desk();
        d.settings
            .set(crate::capture::filter::KEY_IGNORED_APPS, serde_json::json!(["com.work.app"]))
            .unwrap();
        let ignored = crate::platform::fake::FakeFocusedApp::with_app("com.work.app", "Work");

        let (said, recorded) = deliver(
            ActionResult::NewClip { text: "still copied".into() },
            DeliveryOrigin::new(None, &[]),
            &d.clipboard,
            &ignored,
            &d.store,
            &d.settings,
            Ok(d.dir.path()),
        )
        .unwrap();

        assert!(recorded.is_none());
        assert_eq!(crate::store::clips::count(&d.store).unwrap(), 0);
        assert_eq!(clipboard_text(&d).as_deref(), Some("still copied"));
        let ActionResult::Toast { message, variant } = said else { panic!("{said:?}") };
        assert_eq!(message, crate::self_write::HistoryRefusal::Rule.copied_message());
        assert_eq!(variant, ToastVariant::Info);
    }

    #[test]
    fn a_shortcut_that_ends_after_the_user_copied_leaves_their_copy_and_goes_to_the_history() {
        use crate::platform::Clipboard;
        let d = desk();
        d.clipboard.set_text("before");
        let at_start = d.clipboard.change_count();
        // While it ran, the user copied something else.
        d.clipboard.set_text("the user's own copy");
        let (said, recorded) = deliver_on(&d, ActionResult::NewClip { text: "bonjour".into() }, Some(at_start));
        assert_eq!(clipboard_text(&d).as_deref(), Some("the user's own copy"), "the shortcut wrote over what the user copied");
        let Some(crate::capture::CaptureOutcome::Inserted { clip, .. }) = recorded else { panic!("{recorded:?}") };
        assert_eq!(clip.preview_text, "bonjour");
        let ActionResult::Toast { message, .. } = said else { panic!("{said:?}") };
        assert!(message.contains("history"), "{message}");
    }

    /// A hidden source that finishes after the user copied must be refused before the history
    /// changes. Hiding the inserted result afterwards leaves a transaction window where search can
    /// see it, and re-records bytes the hide contract says Dibs never records again.
    ///
    /// The refusal is decision 10's "neither" toast, not an IPC error: an error reached the user as
    /// ActionsPanel's "<title>: The result was not saved…" instead of saying what happened to the
    /// clipboard and the history (R16G-8).
    #[test]
    fn a_history_only_result_with_a_hidden_source_is_refused_before_history_changes() {
        let _capture_turns = crate::self_write::share_capture_turns();
        use crate::platform::Clipboard;
        let d = desk();
        let work = crate::platform::fake::FakeFocusedApp::with_app("com.work.app", "Work");
        let Some(crate::capture::CaptureOutcome::Inserted { clip: source, .. }) =
            seed_text(&d, "the memo the shortcut runs on", &work)
        else {
            panic!("the source was not recorded")
        };
        crate::store::clips::set_secret(&d.store, &source.id, true).unwrap();
        let before = crate::store::clips::count(&d.store).unwrap();
        d.clipboard.set_text("before");
        let at_start = d.clipboard.change_count();
        d.clipboard.set_text("the user's own copy");

        let (said, recorded) = deliver(
            ActionResult::NewClip { text: "a selected or normalised part of the memo".into() },
            DeliveryOrigin::new(Some(at_start), std::slice::from_ref(&source.id)),
            &d.clipboard,
            &d.app,
            &d.store,
            &d.settings,
            Ok(d.dir.path()),
        )
        .unwrap();

        let ActionResult::Toast { message, variant } = said else { panic!("{said:?}") };
        assert_eq!(variant, ToastVariant::Error);
        assert!(message.starts_with("Neither copied nor kept"), "{message}");
        assert!(message.contains("hidden"), "{message}");
        assert!(recorded.is_none());
        assert_eq!(crate::store::clips::count(&d.store).unwrap(), before, "hidden ancestry entered history before being hidden again");
        assert_eq!(clipboard_text(&d).as_deref(), Some("the user's own copy"));
    }

    #[test]
    fn a_history_only_result_with_a_shown_source_still_records_normally() {
        let _capture_turns = crate::self_write::share_capture_turns();
        use crate::platform::Clipboard;
        let d = desk();
        let Some(crate::capture::CaptureOutcome::Inserted { clip: source, .. }) =
            seed_text(&d, "shown source", &d.app)
        else {
            panic!("the source was not recorded")
        };
        d.clipboard.set_text("before");
        let at_start = d.clipboard.change_count();
        d.clipboard.set_text("the user's own copy");

        let (_, recorded) = deliver(
            ActionResult::NewClip { text: "derived result".into() },
            DeliveryOrigin::new(Some(at_start), std::slice::from_ref(&source.id)),
            &d.clipboard,
            &d.app,
            &d.store,
            &d.settings,
            Ok(d.dir.path()),
        )
        .unwrap();

        assert!(matches!(recorded, Some(crate::capture::CaptureOutcome::Inserted { .. })));
        assert_eq!(clipboard_text(&d).as_deref(), Some("the user's own copy"));
    }

    #[test]
    fn a_hidden_source_refuses_a_transformed_new_clip_without_comparing_its_bytes() {
        use crate::platform::Clipboard as _;
        let _writes = crate::self_write::serialise_tests();
        let d = desk();
        let source = seed_text(&d, "  derived output  ", &d.app);
        let Some(crate::capture::CaptureOutcome::Inserted { clip: source, .. }) = source else {
            panic!("the source was not recorded")
        };
        crate::store::clips::set_secret(&d.store, &source.id, true).unwrap();
        d.clipboard.set_text("the user's clipboard");
        let before = d.clipboard.change_count();

        let (said, recorded) = deliver(
            ActionResult::NewClip { text: "derived output".into() },
            DeliveryOrigin::new(None, std::slice::from_ref(&source.id)),
            &d.clipboard,
            &d.app,
            &d.store,
            &d.settings,
            Ok(d.dir.path()),
        )
        .unwrap();

        let ActionResult::Toast { message, variant } = said else { panic!("{said:?}") };
        assert_eq!(variant, ToastVariant::Error);
        assert!(message.starts_with("Neither copied nor kept"), "{message}");
        assert!(message.contains("hidden"), "{message}");
        assert!(recorded.is_none());
        assert_eq!(d.clipboard.change_count(), before, "the refused result replaced the user's clipboard");
    }

    #[test]
    fn a_new_clip_that_still_contains_hidden_source_text_is_refused_before_the_clipboard_changes() {
        let _writes = crate::self_write::serialise_tests();
        let d = desk();
        let source = seed_text(&d, "PIN 4242", &d.app);
        let Some(crate::capture::CaptureOutcome::Inserted { clip: source, .. }) = source else {
            panic!("the source was not recorded")
        };
        crate::store::clips::set_secret(&d.store, &source.id, true).unwrap();
        d.clipboard.set_text("the user's clipboard");

        let (said, recorded) = deliver(
            ActionResult::NewClip { text: "Card: PIN 4242".into() },
            DeliveryOrigin::new(None, std::slice::from_ref(&source.id)),
            &d.clipboard,
            &d.app,
            &d.store,
            &d.settings,
            Ok(d.dir.path()),
        )
        .unwrap();

        let ActionResult::Toast { message, variant } = said else { panic!("{said:?}") };
        assert_eq!(variant, ToastVariant::Error);
        assert!(message.starts_with("Neither copied nor kept"), "{message}");
        assert!(message.contains("hidden"), "{message}");
        assert!(recorded.is_none());
        assert_eq!(clipboard_text(&d).as_deref(), Some("the user's clipboard"));
    }

    #[test]
    fn verb_and_shortcut_new_clips_exist_before_their_suppressed_copy_is_observed() {
        use crate::platform::Clipboard;
        let _writes = crate::self_write::serialise_tests();
        let d = desk();

        d.clipboard.set_text("before");
        let at_start = d.clipboard.change_count();
        let (said, recorded) = deliver_on(
            &d,
            ActionResult::NewClip { text: "bonjour".into() },
            Some(at_start),
        );
        assert_eq!(clipboard_text(&d).as_deref(), Some("bonjour"));
        assert_eq!(
            said,
            ActionResult::Toast {
                message: "Copied and kept in your history.".into(),
                variant: ToastVariant::Info,
            }
        );
        assert!(recorded.as_ref().is_some_and(|outcome| outcome.is_inserted()), "the Shortcut returned before its row existed");
        assert!(d.clipboard.types().iter().any(|uti| uti == crate::self_write::OWN_WRITE_UTI));
        d.clipboard.reset_read_count();
        assert!(crate::capture::capture_once(&d.clipboard, &d.app, &d.store, &d.settings, d.dir.path()).unwrap().is_none());
        assert_eq!(d.clipboard.read_call_count(), 0, "capture read a registered suppress-only write");

        d.clipboard.set_text("later");
        let (said, recorded) = deliver_on(
            &d,
            ActionResult::NewClip { text: "UPPER".into() },
            None,
        );
        assert_eq!(clipboard_text(&d).as_deref(), Some("UPPER"));
        assert_eq!(said, copied_and_kept());
        assert!(recorded.as_ref().is_some_and(|outcome| outcome.is_inserted()), "the verb returned before its row existed");
    }

    #[test]
    fn a_write_failure_after_insert_says_the_result_is_already_in_history() {
        let _writes = crate::self_write::serialise_tests();
        let d = desk();
        d.clipboard.fail_next_write();

        let (said, recorded) = deliver_on(
            &d,
            ActionResult::NewClip { text: "kept before copy".into() },
            None,
        );

        assert!(recorded.is_some(), "the insert outcome was lost");
        assert_eq!(crate::store::clips::count(&d.store).unwrap(), 1);
        let ActionResult::Toast { message, variant } = said else { panic!("{said:?}") };
        assert_eq!(variant, ToastVariant::Error);
        assert!(message.starts_with("Kept in your history, but not copied"), "{message}");
    }

    #[test]
    fn a_folder_tauri_could_not_find_or_a_relative_one_is_an_error_never_the_current_folder() {
        // `unwrap_or_default()` made a failed lookup the empty path: the current folder, which for
        // an app is `/` or wherever it was launched from — and a large result's bytes went there.
        assert!(history_folder(Err::<std::path::PathBuf, _>("no home folder")).unwrap_err().contains("no home folder"));
        assert!(history_folder(Ok::<_, String>(std::path::PathBuf::new())).is_err(), "the empty path is the current folder");
        assert!(history_folder(Ok::<_, String>(std::path::PathBuf::from("blobs"))).is_err(), "a relative folder");
        // Ask filing, image text, file copies and verbs all use this folder. Its message said "the
        // shortcut's result" on every one of them (R16G-8).
        for said in [
            history_folder(Err::<std::path::PathBuf, _>("no home folder")).unwrap_err(),
            history_folder(Ok::<_, String>(std::path::PathBuf::from("blobs"))).unwrap_err(),
        ] {
            assert!(!said.contains("shortcut"), "a non-Shortcut surface was told about a shortcut: {said}");
        }
        let home = std::env::temp_dir();
        assert_eq!(history_folder(Ok::<_, String>(home.clone())), Ok(home));
    }

    #[test]
    fn a_result_for_the_history_with_no_folder_for_it_fails_and_leaves_the_clipboard_alone() {
        let _writes = crate::self_write::serialise_tests();
        use crate::platform::Clipboard;
        let d = desk();
        d.clipboard.set_text("before");
        let at_start = d.clipboard.change_count();
        d.clipboard.set_text("the user's own copy");
        // Neither happened, and the toast says so rather than surfacing a raw error (R16G-8).
        let failed = deliver(ActionResult::NewClip { text: "bonjour".into() }, DeliveryOrigin::new(Some(at_start), &[]), &d.clipboard, &d.app, &d.store, &d.settings, Err("no folder"));
        assert_eq!(failed, Ok((neither_copied_nor_kept("no folder"), None)));
        assert_eq!(clipboard_text(&d).as_deref(), Some("the user's own copy"));
        // Direct insertion needs the folder before either route changes history or clipboard.
        let at_start = d.clipboard.change_count();
        let (said, recorded) = deliver(
            ActionResult::NewClip { text: "bonjour".into() },
            DeliveryOrigin::new(Some(at_start), &[]),
            &d.clipboard,
            &d.app,
            &d.store,
            &d.settings,
            Ok(d.dir.path()),
        )
        .unwrap();
        assert_eq!(clipboard_text(&d).as_deref(), Some("bonjour"));
        assert_eq!(said, copied_and_kept());
        assert!(recorded.as_ref().is_some_and(|outcome| outcome.is_inserted()));
    }

    #[test]
    fn a_shortcut_verb_runs_from_the_clipboard_panel_and_from_no_other_page() {
        let id = action_id(ID_A);
        assert_eq!(refuse_off_the_panel("clipboard", &id), Ok(()));
        for page in ["ask", "settings", "hub", ""] {
            assert!(refuse_off_the_panel(page, &id).is_err(), "{page:?} could run a shortcut");
        }
        // Not a shortcut: the registry's verbs keep their own rules.
        assert_eq!(refuse_off_the_panel("ask", "text.upper"), Ok(()));
    }
}
