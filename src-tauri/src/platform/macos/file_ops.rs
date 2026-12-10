//! The file verbs' AppKit side (`files::system::FileShell`): Quick Look in front of the panel,
//! a PDF's text, and which applications open a file.
//!
//! ## Quick Look over the panel
//!
//! Dibs's panel sits at level 101 (`panel::PANEL_LEVEL`) so it shows over full-screen apps,
//! and `QLPreviewPanel` — the shared panel Finder's space bar opens — is an ordinary floating
//! panel *below* that, and wants a controller in the key window's responder chain that a Tauri
//! window does not have. So this is Quick Look's own view, `QLPreviewView`, in a panel of
//! Dibs's: one level above the panel, on every Space, **non-activating and never key** — so
//! the field keeps the keyboard. ↑ and ↓ move the cursor and the preview follows it (the panel
//! asks again for the row under the cursor), ⌘Y or ⎋ closes it. Created once, kept and reused.
//!
//! ## A PDF's text
//!
//! PDFKit's `PDFDocument`, page by page until the limit, so a 2 000-page manual costs the pages
//! the limit needs and not the book. A scan has no text, and answers `None`.
//!
//! Both frameworks are linked here by name and their classes looked up at run time
//! (`AnyClass::get`), so a Mac without one degrades to "not available" rather than failing to
//! launch. Main-thread work goes through `windows::dispatch_to_main`.

use std::cell::RefCell;
use std::path::Path;

use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSPanel, NSView, NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString, NSURL};

use crate::files::system::{AppChoice, FileShell};

#[link(name = "Quartz", kind = "framework")]
extern "C" {}
#[link(name = "PDFKit", kind = "framework")]
extern "C" {}

thread_local! {
    /// The Quick Look panel and its view, made once on the main thread and kept.
    static LOOK: RefCell<Option<(Retained<NSPanel>, Retained<AnyObject>)>> = const { RefCell::new(None) };
}

fn url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

/// Show `path` in the Quick Look panel, making it the first time. Main thread.
fn show(mtm: MainThreadMarker, path: &Path) -> Result<(), String> {
    LOOK.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.is_none() {
            let class = AnyClass::get(c"QLPreviewView").ok_or("Quick Look is not available on this Mac.")?;
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(760.0, 560.0));
            let style = NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::UtilityWindow
                | NSWindowStyleMask::NonactivatingPanel;
            let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
                NSPanel::alloc(mtm),
                frame,
                style,
                NSBackingStoreType::Buffered,
                false,
            );
            panel.setFloatingPanel(true);
            panel.setBecomesKeyOnlyIfNeeded(true);
            panel.setHidesOnDeactivate(false);
            // SAFETY: the panel is kept in `LOOK` for the life of the process, so AppKit must not
            // release it when the user closes it with its button.
            unsafe { panel.setReleasedWhenClosed(false) };
            panel.setLevel((super::panel::PANEL_LEVEL + 1) as isize);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            // SAFETY: `QLPreviewView` is an `NSView` subclass; `alloc` then
            // `initWithFrame:style:` (style 0, `QLPreviewViewStyleNormal` — an `NSUInteger`, so a
            // `usize`, which is what the message's encoding is checked against) is its designated
            // initialiser, and the frame is a plain `NSRect`.
            let view: Option<Retained<AnyObject>> = unsafe {
                let alloc: Allocated<AnyObject> = msg_send![class, alloc];
                msg_send![alloc, initWithFrame: frame, style: 0usize]
            };
            let view = view.ok_or("Quick Look would not start.")?;
            // SAFETY: the object is a `QLPreviewView`, which is an `NSView`.
            let as_view: &NSView = unsafe { &*(Retained::as_ptr(&view).cast::<NSView>()) };
            panel.setContentView(Some(as_view));
            panel.center();
            *cell = Some((panel, view));
        }
        let (panel, view) = cell.as_ref().ok_or("Quick Look would not start.")?;
        let item = url(path);
        // SAFETY: an `NSURL` is a `QLPreviewItem` (Quick Look's own category on it).
        let _: () = unsafe { msg_send![&**view, setPreviewItem: &*item] };
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        panel.setTitle(&NSString::from_str(&title));
        panel.orderFrontRegardless();
        Ok(())
    })
}

fn hide() {
    LOOK.with(|cell| {
        if let Some((panel, view)) = cell.borrow().as_ref() {
            // The item first: a film or a song Quick Look was playing stops with it.
            // SAFETY: `setPreviewItem:` takes a nullable `id<QLPreviewItem>`.
            let _: () = unsafe { msg_send![&**view, setPreviewItem: Option::<&AnyObject>::None] };
            panel.orderOut(None);
        }
    });
}

/// Wait for `work` on the main thread (this is called from a blocking thread, never the main one).
fn on_main<T: Send + 'static>(work: impl FnOnce(MainThreadMarker) -> T + Send + 'static, fallback: T) -> T {
    if let Some(mtm) = MainThreadMarker::new() {
        return work(mtm);
    }
    let (tx, rx) = std::sync::mpsc::channel();
    super::windows::dispatch_to_main(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            let _ = tx.send(work(mtm));
        }
    });
    rx.recv().unwrap_or(fallback)
}

/// A PDF's text, page by page, at most `max_chars`. Any thread.
fn pdf_text(path: &Path, max_chars: usize) -> Option<String> {
    autoreleasepool(|_| {
        let class = AnyClass::get(c"PDFDocument")?;
        let file = url(path);
        // SAFETY: `PDFDocument`'s `initWithURL:` returns nil for a file it cannot read; `alloc`
        // is its class's.
        let doc: Option<Retained<AnyObject>> = unsafe {
            let alloc: Allocated<AnyObject> = msg_send![class, alloc];
            msg_send![alloc, initWithURL: &*file]
        };
        let doc = doc?;
        // SAFETY: `pageCount` is an `NSUInteger` property of every `PDFDocument`.
        let pages: usize = unsafe { msg_send![&*doc, pageCount] };
        let mut out = String::new();
        // Counted as it grows: counting the whole text again before every page made a long
        // document quadratic (a nit of the 0.3.0 hunt's).
        let mut chars = 0usize;
        for index in 0..pages {
            if chars >= max_chars {
                break;
            }
            autoreleasepool(|_| {
                // SAFETY: `pageAtIndex:` for an index below `pageCount`; `string` is the page's
                // text, nil for a page with none.
                let page: Option<Retained<AnyObject>> = unsafe { msg_send![&*doc, pageAtIndex: index] };
                let Some(page) = page else { return };
                let text: Option<Retained<NSString>> = unsafe { msg_send![&*page, string] };
                if let Some(text) = text {
                    if !out.is_empty() {
                        out.push_str("\n\n");
                        chars += 2;
                    }
                    let text = text.to_string();
                    chars += text.chars().count();
                    out.push_str(&text);
                }
            });
        }
        let out: String = out.chars().take(max_chars).collect();
        (!out.trim().is_empty()).then_some(out)
    })
}

pub struct MacFileShell;

impl FileShell for MacFileShell {
    fn quick_look(&self, path: &Path) -> Result<(), String> {
        let path = path.to_path_buf();
        on_main(move |mtm| show(mtm, &path), Err("Quick Look did not answer.".into()))
    }

    fn close_quick_look(&self) {
        on_main(|_| hide(), ());
    }

    fn pdf_text(&self, path: &Path, max_chars: usize) -> Option<String> {
        pdf_text(path, max_chars)
    }

    fn apps_for(&self, path: &Path) -> Vec<AppChoice> {
        autoreleasepool(|_| {
            let ws = NSWorkspace::sharedWorkspace();
            let file = url(path);
            let default = ws.URLForApplicationToOpenURL(&file).and_then(|u| u.path()).map(|p| p.to_string());
            let mut out: Vec<AppChoice> = Vec::new();
            for app in ws.URLsForApplicationsToOpenURL(&file).iter().take(40) {
                let Some(p) = app.path().map(|p| p.to_string()) else { continue };
                if out.iter().any(|a| a.path == p) {
                    continue;
                }
                let name = Path::new(&p).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone());
                out.push(AppChoice { default: default.as_deref() == Some(p.as_str()), name, path: p });
            }
            out.sort_by(|a, b| b.default.cmp(&a.default).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
            out
        })
    }

    fn installed(&self, bundle: &str) -> bool {
        autoreleasepool(|_| NSWorkspace::sharedWorkspace().URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle)).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-page PDF saying `Hello Dibs`, written by hand: header, catalog, pages, page,
    /// content stream, font, and a cross-reference table with each object's offset.
    fn tiny_pdf() -> Vec<u8> {
        let stream = "BT /F1 24 Tf 72 720 Td (Hello Dibs) Tj ET";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        out
    }

    #[test]
    fn a_pdfs_text_is_read_through_pdfkit_and_capped() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("hello.pdf");
        std::fs::write(&pdf, tiny_pdf()).unwrap();
        let text = MacFileShell.pdf_text(&pdf, 1000).expect("PDFKit read no text");
        assert!(text.contains("Hello Dibs"), "{text:?}");
        assert_eq!(MacFileShell.pdf_text(&pdf, 5).unwrap().chars().count(), 5);
        // Not a PDF: no text, no panic.
        std::fs::write(dir.path().join("nope.pdf"), "not a pdf").unwrap();
        assert!(MacFileShell.pdf_text(&dir.path().join("nope.pdf"), 1000).is_none());
    }

    /// The arguments `show` sends, as the runtime declares them: a debug build checks a message's
    /// encoding, so a signed `style` where Quick Look takes an `NSUInteger` would panic on ⌘Y. (The
    /// panel itself needs the main thread and a run loop a test has not; `qlprobe.swift` measured
    /// the same calls over a level-101 panel.)
    #[test]
    fn quick_looks_own_view_takes_the_arguments_show_sends() {
        let class = AnyClass::get(c"QLPreviewView").expect("Quartz is linked");
        let init = class.instance_method(objc2::sel!(initWithFrame:style:)).expect("initWithFrame:style:");
        // self, _cmd, frame, style.
        let style = init.argument_type(3).expect("a style argument");
        assert_eq!(style.to_str().unwrap(), "Q", "QLPreviewViewStyle is an NSUInteger");
        assert!(class.instance_method(objc2::sel!(setPreviewItem:)).is_some());
        let pdf = AnyClass::get(c"PDFDocument").expect("PDFKit is linked");
        let page = pdf.instance_method(objc2::sel!(pageAtIndex:)).expect("pageAtIndex:");
        assert_eq!(page.argument_type(2).unwrap().to_str().unwrap(), "Q");
    }

    #[test]
    fn macos_lists_the_apps_that_open_a_file_and_knows_what_is_installed() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("note.txt");
        std::fs::write(&note, "hello").unwrap();
        let apps = MacFileShell.apps_for(&note);
        assert!(!apps.is_empty(), "no app opens a .txt");
        assert!(apps.iter().filter(|a| a.default).count() <= 1);
        assert!(apps.iter().all(|a| a.path.ends_with(".app")), "{apps:?}");
        assert!(MacFileShell.installed("com.apple.finder"));
        assert!(!MacFileShell.installed("com.ataiva.dibs.no-such-app"));
    }
}
