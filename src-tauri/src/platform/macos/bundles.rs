//! Reveal, version, trash and the icon, for an application bundle.
//!
//! The AppKit calls behind [`Bundles`], and nothing else — the bundle *size* is a
//! `std::fs` walk and lives in `actions::appverbs` so it can be tested without a Mac.
//!
//! None of these spawns a process. That is why the verbs above them declare no
//! `Permission::Shell`, unlike `apps::AppAction`, which runs `/usr/bin/open`.

use crate::platform::{Bundles, PlatformError, Result};
// `AnyThread` is what provides `NSBitmapImageRep::alloc` — and its name is the statement
// that matters here: objc2 marks a main-thread-only class with `MainThreadOnly` instead,
// and nothing in the icon path carries that marker. That is the compiler agreeing that the
// rasterisation below can run on whatever thread the icon cache gives it.
use objc2::AnyThread;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace,
    NSGraphicsContext, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSBundle, NSDictionary, NSFileManager, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use std::path::Path;

pub struct MacBundles;

impl MacBundles {
    pub fn new() -> Self {
        Self
    }
}

impl Default for MacBundles {
    fn default() -> Self {
        Self::new()
    }
}

impl Bundles for MacBundles {
    fn reveal(&self, path: &Path) -> Result<()> {
        // Checked here, because the AppKit call below returns nothing: a bundle that has
        // moved since the catalogue last scanned would otherwise be a silent no-op, and
        // "Reveal in Finder did nothing" is exactly what this verb was reported for.
        if std::fs::symlink_metadata(path).is_err() {
            return Err(PlatformError::Failed(format!(
                "{} is not there any more — the launcher's list is out of date",
                path.display()
            )));
        }

        // `activateFileViewerSelectingURLs:`, **not** `selectFile:inFileViewerRootedAtPath:`.
        //
        // That was the bug. `selectFile:` opens a Finder viewer but promises nothing about
        // bringing Finder forward, and Dibs is an `Accessory` app whose panel is a
        // non-activating `NSPanel` sitting above the normal window level. So Finder
        // dutifully opened a window *behind* Dibs and nothing appeared to happen.
        //
        // This one is documented to display the URLs **and activate the Finder** — the
        // activation is in the selector name, and it is the half that was missing.
        let url = NSURL::fileURLWithPath(&ns_path(path));
        let urls = NSArray::from_slice(&[&*url]);
        NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);
        Ok(())
    }

    fn version(&self, path: &Path) -> Option<String> {
        let bundle = NSBundle::bundleWithPath(&ns_path(path))?;
        let info = bundle.infoDictionary()?;
        let value = info.objectForKey(&NSString::from_str("CFBundleShortVersionString"))?;
        // A plist value is `Any`: a bundle is free to store a number or a dictionary
        // under this key, and a wrong downcast must be `None` rather than a panic.
        let text = value.downcast::<NSString>().ok()?.to_string();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(trimmed.to_owned())
    }

    fn open_path(&self, path: &Path) -> Result<()> {
        // Existence checked first, for the same reason `reveal` does it: `openURL:` answers
        // `false` for a missing file *and* for a file no application claims, and only the
        // first of those is something the user can act on.
        if std::fs::symlink_metadata(path).is_err() {
            return Err(PlatformError::Failed(format!(
                "{} is not there any more",
                path.display()
            )));
        }
        let url = NSURL::fileURLWithPath(&ns_path(path));
        if NSWorkspace::sharedWorkspace().openURL(&url) {
            return Ok(());
        }
        Err(PlatformError::Failed(format!(
            "no application would open {}",
            path.display()
        )))
    }

    fn open_url(&self, url: &str) -> Result<()> {
        // The allowlist lives here rather than at the call site, so every route to this
        // capability is bounded by it — a verb, a command, or whatever asks next. Clip text is
        // arbitrary data from another application; a scheme that is not one of these three does
        // not get handed to Launch Services.
        const ALLOWED: &[&str] = &["http://", "https://", "mailto:"];
        // URI schemes are ASCII case-insensitive. Compare only the fixed prefix without
        // lowercasing the rest of the untrusted URL or broadening the allowlist.
        if !ALLOWED.iter().any(|scheme| {
            url.get(..scheme.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
        }) {
            return Err(PlatformError::Failed(
                "only http, https and mailto links can be opened".to_owned(),
            ));
        }

        let Some(parsed) = NSURL::URLWithString(&NSString::from_str(url)) else {
            // `URLWithString:` answers nil for a string that is not a URL at all. Reported
            // rather than swallowed: a link that silently does nothing is the bug this whole
            // round has been about.
            return Err(PlatformError::Failed("that is not a valid link".to_owned()));
        };
        if NSWorkspace::sharedWorkspace().openURL(&parsed) {
            return Ok(());
        }
        Err(PlatformError::Failed(
            "no application would open that link".to_owned(),
        ))
    }

    fn trash(&self, path: &Path) -> Result<()> {
        let url = NSURL::fileURLWithPath(&ns_path(path));
        let manager = NSFileManager::defaultManager();
        // `None` for the resulting URL: knowing where in the Trash it landed would only
        // be useful for an undo, and macOS's own "Put Back" already does that better
        // than a path we recorded could.
        manager
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|err| PlatformError::Failed(err.localizedDescription().to_string()))
    }

    fn icon_png(&self, path: &Path, edge: u32) -> Option<Vec<u8>> {
        // Checked here because the AppKit call below *cannot* fail: `iconForFile:` is
        // typed to return an image, and for a path that is not there it answers a generic
        // icon rather than nothing. A bundle deleted since the catalogue last walked would
        // otherwise paint that generic mark in its row, which reads as a bug in Dibs rather
        // than as a stale list. Same trap `reveal` records above, same answer.
        //
        // Only *absence* is filtered, and that is deliberate — see the trait's docs for the
        // measurement. A path that exists but is not a usable bundle gets the generic
        // application icon, which is what the rest of macOS shows for it.
        if edge == 0 || std::fs::symlink_metadata(path).is_err() {
            return None;
        }

        let icon = NSWorkspace::sharedWorkspace().iconForFile(&ns_path(path));
        image_png(&icon, edge)
    }
}

/// An icon drawn into an `edge` × `edge` bitmap and encoded as PNG — the half of [`MacBundles`]'s
/// `icon_png` after the image is in hand, shared with a System Settings pane's declared-type icon
/// (`system_settings.rs`). Runs on any thread, for the reason `AnyThread` above gives.
pub(crate) fn image_png(icon: &objc2_app_kit::NSImage, edge: u32) -> Option<Vec<u8>> {
    // Drawn into a bitmap of *our* size, never `TIFFRepresentation`.
    //
    // That was the first design and it is a trap: an icon `NSImage` carries around
    // thirty representations from 16 px to 2048 px and `TIFFRepresentation`
    // serialises every one of them — 73,949,448 bytes for Calculator alone,
    // measured. Drawing asks AppKit to pick the right representation for the rect
    // and hands back a few kilobytes.
    let side = f64::from(edge);
    let px = isize::try_from(edge).ok()?;
    // SAFETY: a null `planes` is the documented way to have AppKit allocate the
    // pixel buffer itself, and zero `bytesPerRow`/`bitsPerPixel` ask it to derive
    // both from the geometry. The remaining arguments describe 8-bit RGBA, which is
    // what `NSDeviceRGBColorSpace` with 4 samples and alpha means.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px,
            px,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }?;
    rep.setSize(NSSize::new(side, side));

    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    // The current graphics context is per *thread*, which is both why this whole
    // method can run off the UI thread and why the save/restore pair is not
    // optional: without it the next thing drawn on this thread would inherit our
    // bitmap as its destination.
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    icon.drawInRect_fromRect_operation_fraction(
        NSRect::new(NSPoint::ZERO, NSSize::new(side, side)),
        // `NSRect::ZERO` as the source means "the whole image", which is what lets
        // AppKit choose the representation closest to the destination rect.
        NSRect::ZERO,
        NSCompositingOperation::SourceOver,
        1.0,
    );
    NSGraphicsContext::restoreGraphicsState_class();

    // SAFETY: the properties dictionary is empty, so there is no value whose type
    // could disagree with the key it is filed under.
    let png = unsafe {
        rep.representationUsingType_properties(
            NSBitmapImageFileType::PNG,
            &NSDictionary::new(),
        )
    }?;
    Some(png.to_vec())
}

/// A path as an `NSString`.
///
/// `to_string_lossy` rather than a `&str` requirement, because a path on disk is bytes
/// and need not be UTF-8. A bundle with an un-decodable name should be revealable with a
/// replacement character in the message, not unrevealable.
fn ns_path(path: &Path) -> objc2::rc::Retained<NSString> {
    NSString::from_str(&path.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pre-check, which is the half of `reveal` that is testable without a Finder.
    ///
    /// Worth its own test because it is the difference between a verb that reports "the
    /// launcher's list is out of date" and one that silently does nothing —
    /// `activateFileViewerSelectingURLs:` returns `void`, so a missing bundle produces no
    /// error of its own.
    #[test]
    fn revealing_something_that_is_gone_is_an_error_rather_than_a_no_op() {
        let missing = std::env::temp_dir().join("dibs-bundles-does-not-exist.app");
        let err = MacBundles::new().reveal(&missing).expect_err("should refuse");
        assert!(err.to_string().contains("not there any more"), "{err}");
    }

    /// Reads a real bundle's version through `NSBundle`.
    ///
    /// `/System/Applications/Calculator.app` ships a binary `Info.plist`, which is the
    /// whole reason this goes through AppKit rather than reusing `apps::display_name`'s
    /// XML sniffing — so a pass here is evidence about the *binary* plist path.
    #[test]
    fn a_system_bundles_version_is_readable() {
        let calculator = Path::new("/System/Applications/Calculator.app");
        if !calculator.exists() {
            // A stripped or future macOS may not ship it. Skipping is honest; asserting
            // would make this a test about the machine.
            return;
        }
        let version = MacBundles::new().version(calculator);
        assert!(version.is_some(), "no CFBundleShortVersionString");
        assert!(
            version.as_deref().is_some_and(|v| v.chars().next().is_some_and(|c| c.is_ascii_digit())),
            "version does not look like a version: {version:?}"
        );
    }

    /// A real bundle rasterises to a real PNG, and a missing one to `None`.
    ///
    /// The `None` half is the one worth pinning: `-[NSWorkspace iconForFile:]` cannot
    /// return nil, so without the existence check in `icon_png` this would quietly
    /// succeed with the generic document icon. Asserting the PNG signature rather than a
    /// byte count because the bytes are AppKit's and will change between macOS releases.
    #[test]
    fn a_system_bundles_icon_rasterises_to_a_png() {
        const PNG_MAGIC: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let calculator = Path::new("/System/Applications/Calculator.app");
        if !calculator.exists() {
            // Same reason as the version test above: skipping is honest, asserting would
            // make this a test about the machine.
            return;
        }
        let bytes = MacBundles::new()
            .icon_png(calculator, 72)
            .expect("an installed application should have an icon");
        assert!(
            bytes.starts_with(PNG_MAGIC),
            "not a PNG: first bytes {:?}",
            &bytes[..bytes.len().min(8)]
        );

        let missing = std::env::temp_dir().join("dibs-icon-does-not-exist.app");
        assert_eq!(
            MacBundles::new().icon_png(&missing, 72),
            None,
            "a path that is not there must be None, not the generic document icon"
        );
        assert_eq!(
            MacBundles::new().icon_png(calculator, 0),
            None,
            "a zero edge has no bitmap to draw into"
        );
    }

    /// The same bytes off the main thread.
    ///
    /// This is the property the whole design rests on: the icon cache runs this from a
    /// blocking pool so a keystroke never waits on Icon Services, and that is only legal
    /// because nothing in the chain is main-thread-only (`NSGraphicsContext`'s current
    /// context is per *thread*, which is the mechanism). Cheap to pin, and the failure it
    /// would catch — an AppKit assertion or a blank bitmap — is otherwise invisible until
    /// it happens on a user's machine.
    #[test]
    fn an_icon_is_identical_when_rasterised_off_the_main_thread() {
        let calculator = Path::new("/System/Applications/Calculator.app");
        if !calculator.exists() {
            return;
        }
        let here = MacBundles::new().icon_png(calculator, 48);
        let there = std::thread::spawn(|| {
            MacBundles::new().icon_png(Path::new("/System/Applications/Calculator.app"), 48)
        })
        .join()
        .expect("the worker must not panic inside AppKit");
        assert!(here.is_some(), "no icon on the main thread");
        assert_eq!(here, there, "the two threads disagree about the same icon");
    }

    /// Writes four real icons out for a human to look at. **Run it on purpose:**
    /// `cargo test -- --ignored --nocapture icons_for_a_human_to_look_at`
    ///
    /// Ignored rather than deleted for the same reason as `reveal_activates_finder` below:
    /// no assertion can see whether the picture is the *right* picture. A PNG signature
    /// and a byte count pass just as happily for a blank bitmap, a 1-pixel smear or the
    /// generic document icon — which is precisely the failure this file's existence check
    /// exists to prevent, and the one a reviewer should check with their eyes once.
    #[test]
    #[ignore = "writes PNGs for a human to inspect; run explicitly"]
    fn icons_for_a_human_to_look_at() {
        let out = std::env::temp_dir().join("dibs-icon-probe");
        std::fs::create_dir_all(&out).expect("probe dir");
        for bundle in [
            "/System/Applications/Calculator.app",
            "/System/Applications/Mail.app",
            "/Applications/Safari.app",
            "/System/Library/CoreServices/Finder.app",
        ] {
            let path = Path::new(bundle);
            if !path.exists() {
                println!("skipped (not installed): {bundle}");
                continue;
            }
            match MacBundles::new().icon_png(path, 72) {
                Some(png) => {
                    let name = path.file_stem().unwrap().to_string_lossy().to_string();
                    let file = out.join(format!("{name}.png"));
                    std::fs::write(&file, &png).expect("write");
                    println!("{} bytes -> {}", png.len(), file.display());
                }
                None => println!("no icon: {bundle}"),
            }
        }
    }

    /// Actually opens a Finder window. **Run it on purpose:**
    /// `cargo test -- --ignored reveal_activates_finder`
    ///
    /// Ignored rather than deleted, because it is the only thing that can prove the bug
    /// this file was changed for: `selectFile:inFileViewerRootedAtPath:` also "succeeded",
    /// and Finder opened *behind* Dibs's always-on-top panel. No assertion can see
    /// activation, so the check is that a human watching sees Finder come forward.
    #[test]
    #[ignore = "opens a Finder window; run explicitly"]
    fn reveal_activates_finder() {
        MacBundles::new()
            .reveal(Path::new("/System/Applications/Calculator.app"))
            .expect("reveal should succeed");
    }
}
