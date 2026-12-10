//! The TIFF AppKit makes of a PNG — the one encoder behind `Clipboard::tiff_from_png`.
//!
//! `NSBitmapImageRep` reads the PNG through ImageIO, which takes the resolution from its `pHYs`,
//! and `TIFFRepresentation` writes it back out as `XResolution`/`YResolution`/`ResolutionUnit`.
//!
//! **The colour space is set here, not taken from the read.** Since macOS 26 ImageIO's PNG writer
//! puts a `cICP` chunk beside `iCCP`, and its reader prefers `cICP`: a PNG whose `iCCP` holds the
//! display's own profile is read back as the system's Display P3, and a TIFF written from that
//! carries the system profile — another colour profile from the one the copy's own TIFF carried
//! (the verifier, 2026-10-15: this display's 4,064-byte profile came back as Display P3's 536).
//! So the rep is retagged with the PNG's own `iCCP` profile — `bitmapImageRepByRetaggingWithColorSpace:`,
//! which changes the tag and not one sample — before the TIFF is written. Measured by the verifier
//! and in this module's tests: with the retag, the TIFF of an ImageIO-written screenshot and the
//! rebuild of its PNG are byte-identical, for the system profile and for a display's.
//!
//! What AppKit does **not** carry is the PNG's Exif: `TIFFRepresentation`, and
//! `representationUsingType:properties:` with `NSImageEXIFData` set, both write no Exif directory
//! (measured, macOS 26.7.1). `capture::rebuild` decides what that costs.
//!
//! **The caller holds the autorelease pool** (`MacClipboard::tiff_from_png`): `TIFFRepresentation`
//! returns its `NSData` autoreleased, and this runs on the capture thread, whose pool is never
//! popped (`clipboard.rs` module docs). The bytes are copied out before the pool drains.

use crate::platform::{PlatformError, Result};
use objc2::AllocAnyThread;
use objc2_app_kit::{NSBitmapImageRep, NSColorSpace};
use objc2_foundation::NSData;

pub(crate) fn tiff_from_png(png: &[u8], profile: Option<&[u8]>) -> Result<Vec<u8>> {
    let data = NSData::with_bytes(png);
    // `initWithData:` rather than `imageRepWithData:`, so the rep itself is owned (+1) and not
    // one more object in the pool.
    let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &data)
        .ok_or_else(|| PlatformError::Failed("AppKit could not read the PNG".into()))?;
    let rep = match profile {
        None => rep,
        Some(icc) => {
            let space = NSColorSpace::initWithICCProfileData(NSColorSpace::alloc(), &NSData::with_bytes(icc))
                .ok_or_else(|| PlatformError::Failed("AppKit could not read the PNG's colour profile".into()))?;
            rep.bitmapImageRepByRetaggingWithColorSpace(&space).ok_or_else(|| {
                PlatformError::Failed("AppKit would not tag the PNG with its own colour profile".into())
            })?
        }
    };
    let tiff = rep
        .TIFFRepresentation()
        .ok_or_else(|| PlatformError::Failed("AppKit would not write a TIFF of the PNG".into()))?;
    Ok(tiff.to_vec())
}

/// A copy shaped like a macOS screenshot, written the way `/usr/sbin/screencapture` writes one.
///
/// For tests only, and here because it is AppKit and ImageIO: `tests/architecture.rs` keeps every
/// native import in this directory.
#[cfg(test)]
pub(crate) struct Screenshot {
    pub png: Vec<u8>,
    pub tiff: Vec<u8>,
}

/// The colour space a test screenshot is tagged with.
#[cfg(test)]
pub(crate) enum Space<'a> {
    DisplayP3,
    Srgb,
    /// An ICC profile's bytes — a display's own, as `screencapture` tags a capture.
    Icc(&'a [u8]),
}

/// One bitmap in memory, tagged with `space` and a resolution, as an `NSBitmapImageRep`.
///
/// `pixels` is `width × height × spp` samples. With `spp == 4` they are premultiplied — AppKit's
/// default bitmap format, and the window server's — so a TIFF written of it tags its alpha
/// associated, and the PNG's, which is straight, is what the encoder un-premultiplies.
#[cfg(test)]
fn bitmap(
    width: usize,
    height: usize,
    spp: usize,
    pixels: &[u8],
    space: Space<'_>,
    dpi: f64,
) -> objc2::rc::Retained<NSBitmapImageRep> {
    use objc2_app_kit::NSDeviceRGBColorSpace;
    use objc2_foundation::NSSize;

    assert_eq!(pixels.len(), width * height * spp, "the pixels are not width × height × spp");
    unsafe {
        let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            width as isize,
            height as isize,
            8,
            spp as isize,
            spp == 4,
            false,
            NSDeviceRGBColorSpace,
            (width * spp) as isize,
            (8 * spp) as isize,
        )
        .expect("AppKit made no bitmap");
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), rep.bitmapData(), pixels.len());
        let space = match space {
            Space::DisplayP3 => NSColorSpace::displayP3ColorSpace(),
            Space::Srgb => NSColorSpace::sRGBColorSpace(),
            Space::Icc(icc) => NSColorSpace::initWithICCProfileData(NSColorSpace::alloc(), &NSData::with_bytes(icc))
                .expect("AppKit would not read the profile"),
        };
        let rep = rep.bitmapImageRepByRetaggingWithColorSpace(&space).expect("AppKit would not retag");
        // Points, not pixels: `size` is what a resolution *is* to AppKit — 144 dpi is a bitmap
        // half as many points wide as it has pixels.
        rep.setSize(NSSize::new(width as f64 * 72.0 / dpi, height as f64 * 72.0 / dpi));
        rep
    }
}

/// The pair as AppKit writes it: the bitmap's `TIFFRepresentation`, and its PNG.
#[cfg(test)]
pub(crate) fn screenshot(
    width: usize,
    height: usize,
    spp: usize,
    pixels: &[u8],
    space: Space<'_>,
    dpi: f64,
) -> Screenshot {
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSBitmapImageFileType;
    use objc2_foundation::NSDictionary;

    autoreleasepool(|_| unsafe {
        let rep = bitmap(width, height, spp, pixels, space, dpi);
        let tiff = rep.TIFFRepresentation().expect("AppKit wrote no TIFF").to_vec();
        let png = rep
            .representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
            .expect("AppKit wrote no PNG")
            .to_vec();
        Screenshot { png, tiff }
    })
}

/// The pair as `/usr/sbin/screencapture` writes it: one `CGImage`, written by ImageIO as a TIFF
/// and as a PNG with the properties that binary imports — `kCGImagePropertyDPIWidth`/`Height`
/// and, with `exif`, `kCGImagePropertyExifDictionary` holding `ExifUserComment` "Screenshot" and
/// `ExifPixelXDimension`/`YDimension` (read off its symbol imports by the verifier, 2026-10-15).
///
/// The `CGImage` is read back from AppKit's TIFF of the bitmap, which carries `space` as its
/// profile tag and nothing else ImageIO would prefer, so the image arrives in exactly that space.
#[cfg(test)]
pub(crate) fn imageio_screenshot(
    width: usize,
    height: usize,
    spp: usize,
    pixels: &[u8],
    space: Space<'_>,
    dpi: f64,
    exif: bool,
) -> Screenshot {
    use core_foundation::base::{CFType, CFTypeRef, TCFType};
    use core_foundation::data::{CFData, CFDataRef};
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::number::CFNumber;
    use core_foundation::string::{CFString, CFStringRef};
    use objc2::rc::autoreleasepool;
    use std::ffi::c_void;

    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        static kCGImagePropertyDPIWidth: CFStringRef;
        static kCGImagePropertyDPIHeight: CFStringRef;
        static kCGImagePropertyExifDictionary: CFStringRef;
        static kCGImagePropertyExifUserComment: CFStringRef;
        static kCGImagePropertyExifPixelXDimension: CFStringRef;
        static kCGImagePropertyExifPixelYDimension: CFStringRef;
        fn CGImageSourceCreateWithData(data: CFDataRef, options: CFDictionaryRef) -> *const c_void;
        fn CGImageSourceCreateImageAtIndex(
            source: *const c_void,
            index: usize,
            options: CFDictionaryRef,
        ) -> *const c_void;
        fn CGImageDestinationCreateWithData(
            data: *mut c_void,
            kind: CFStringRef,
            count: usize,
            options: CFDictionaryRef,
        ) -> *const c_void;
        fn CGImageDestinationAddImage(dest: *const c_void, image: *const c_void, properties: CFDictionaryRef);
        fn CGImageDestinationFinalize(dest: *const c_void) -> bool;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFDataCreateMutable(allocator: *const c_void, capacity: isize) -> *mut c_void;
    }
    // Every object made here is owned (the Create Rule) and released by its wrapper's drop.
    // SAFETY: only ever handed a non-null object this function has just created.
    let owned = |object: *const c_void| unsafe { CFType::wrap_under_create_rule(object as CFTypeRef) };

    let source_tiff = autoreleasepool(|_| {
        bitmap(width, height, spp, pixels, space, dpi)
            .TIFFRepresentation()
            .expect("AppKit wrote no TIFF")
            .to_vec()
    });
    unsafe {
        let key = |k: CFStringRef| CFString::wrap_under_get_rule(k);
        let mut pairs: Vec<(CFString, CFType)> = vec![
            (key(kCGImagePropertyDPIWidth), CFNumber::from(dpi).as_CFType()),
            (key(kCGImagePropertyDPIHeight), CFNumber::from(dpi).as_CFType()),
        ];
        if exif {
            let exif = CFDictionary::from_CFType_pairs(&[
                (key(kCGImagePropertyExifUserComment), CFString::new("Screenshot").as_CFType()),
                (key(kCGImagePropertyExifPixelXDimension), CFNumber::from(width as i64).as_CFType()),
                (key(kCGImagePropertyExifPixelYDimension), CFNumber::from(height as i64).as_CFType()),
            ]);
            pairs.push((key(kCGImagePropertyExifDictionary), exif.as_CFType()));
        }
        let properties = CFDictionary::from_CFType_pairs(&pairs);

        let source = CGImageSourceCreateWithData(
            CFData::from_buffer(&source_tiff).as_concrete_TypeRef(),
            std::ptr::null(),
        );
        assert!(!source.is_null(), "ImageIO would not read AppKit's TIFF");
        let source = owned(source);
        let image = CGImageSourceCreateImageAtIndex(source.as_CFTypeRef(), 0, std::ptr::null());
        assert!(!image.is_null(), "ImageIO made no image");
        let image = owned(image);
        let encode = |kind: &str| {
            let out = CFDataCreateMutable(std::ptr::null(), 0);
            let out = CFData::wrap_under_create_rule(out as CFDataRef);
            let dest = CGImageDestinationCreateWithData(
                out.as_concrete_TypeRef() as *mut c_void,
                CFString::new(kind).as_concrete_TypeRef(),
                1,
                std::ptr::null(),
            );
            assert!(!dest.is_null(), "ImageIO will not write {kind}");
            let dest = owned(dest);
            CGImageDestinationAddImage(dest.as_CFTypeRef(), image.as_CFTypeRef(), properties.as_concrete_TypeRef());
            assert!(CGImageDestinationFinalize(dest.as_CFTypeRef()), "ImageIO could not finish the {kind}");
            out.bytes().to_vec()
        };
        Screenshot { tiff: encode("public.tiff"), png: encode("public.png") }
    }
}
