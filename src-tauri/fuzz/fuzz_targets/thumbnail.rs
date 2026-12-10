//! A clip's thumbnail (`capture::thumbnail::data_url`): five decoders behind a header-only pixel
//! budget, all run on the capture path for any image an app puts on the pasteboard.
//!
//! The decoders' panics are caught by design (`thumbnail.rs` says why), so a caught panic is not a
//! finding here — `tolerating_caught_panics`. What `catch_unwind` cannot catch is a decode that
//! never ends or one that asks for gigabytes, and those stall or kill capture for good; the
//! fuzzer's `-timeout` and `-rss_limit_mb` are what this target is for.
//!
//! Properties: it returns promptly and within memory; a thumbnail is a PNG data URL no larger than
//! `MAX_DATA_URL_BYTES`; a format the header parser does not recognise gets none.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::capture::classify::image_dimensions;
use dibs_lib::capture::thumbnail::{data_url, MAX_DATA_URL_BYTES};

fuzz_target!(|data: &[u8]| {
    let url = dibs_fuzz::tolerating_caught_panics(|| data_url(data));
    if let Some(url) = url {
        assert!(url.starts_with("data:image/png;base64,"), "{}", &url[..url.len().min(40)]);
        assert!(url.len() <= MAX_DATA_URL_BYTES);
        assert!(image_dimensions("", data).is_some(), "a thumbnail of a format the header parser refuses");
    }
});
