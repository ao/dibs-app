//! What classifying a copy allocates, measured — in a test binary of its own, because the
//! measurement is a global allocator, and in the library's test binary it would count ~1,900
//! other tests' allocations running beside it (`store::clips`'s RSS note is the same argument).
//!
//! Classification runs on the capture path for every text copy, so its cost is a cost of
//! copying. It only has to *recognise* a kind, and recognising must not mean building.

use dibs_lib::capture::classify;
use dibs_lib::contracts::ClipKind;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The system allocator, keeping a count of live bytes and the highest it has been.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is forwarded unchanged to `System`; the counters are bookkeeping beside it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let now = LIVE.fetch_add(layout.size(), Ordering::SeqCst) + layout.size();
            PEAK.fetch_max(now, Ordering::SeqCst);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

#[test]
fn recognising_a_large_json_document_does_not_build_it() {
    // JSON detection parsed the copy into a `serde_json::Value` to learn whether it parsed, and
    // dropped it. A 4 MB array of numbers is ~4 million `Value`s at 32 bytes each, and the `Vec`
    // holding them doubles as it grows: well over 100 MB at the peak, on the capture thread, for
    // a copy the user expects to cost nothing. Validating into `IgnoredAny` builds nothing.
    let document = format!("[{}1]", "1,".repeat(2 * 1024 * 1024));

    let before = LIVE.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    let kind = classify::classify(&document, &[]);
    let grew = PEAK.load(Ordering::SeqCst).saturating_sub(before);

    assert_eq!(kind, ClipKind::Json, "the premise: it is recognised as JSON");
    assert!(
        grew < document.len(),
        "classifying a {} byte document allocated {grew} bytes at its peak",
        document.len()
    );
}
