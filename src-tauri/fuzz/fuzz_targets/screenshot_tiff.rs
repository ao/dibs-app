//! The screenshot check's TIFF reader (`capture::rebuild::meaning`, through `dibs_lib::fuzzing`)
//! and its PNG profile read (`capture::rebuild::png_profile`).
//!
//! Every copy that brings a PNG and a TIFF — every screenshot, and anything else an app chooses to
//! put on the pasteboard in those two types — has its TIFF decoded here, on the capture thread,
//! *outside* the `catch_unwind` that guards thumbnails. The poller survives a panic, but the copy
//! that caused it is not recorded: a malformed TIFF beside a good PNG would lose the PNG too.
//!
//! Property: neither read panics, and both return promptly (the fuzzer's timeout and memory limit
//! are the bounds — the `tiff` crate's own limits are what keep a small file from asking for a huge
//! picture).
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::capture::rebuild::png_profile;
use dibs_lib::fuzzing::screenshot_tiff_is_readable;

fuzz_target!(|data: &[u8]| {
    let _ = screenshot_tiff_is_readable(data);
    let _ = png_profile(data);
});
