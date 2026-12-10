//! The small parsers of text Dibs did not write: command output the updater reads (`df -P`,
//! `mount`), an application's XML `Info.plist` (`actions::apps`), an app name turned into a verb
//! id, and the argv a second launch hands over (`instance`).
//!
//! Properties:
//! - none of them panics;
//! - a mount point read from `df` output is a non-empty suffix of one of its lines;
//! - XML entity decoding inverts escaping, and decodes once — `&amp;lt;` is `&lt;`, not `<`;
//! - a plist value found for a key is non-empty and is what followed the key;
//! - an app slug is a registrable verb id: non-empty, no `.`, no leading, trailing or doubled `-`;
//! - a ready file named in argv is only ever an absolute path named the way `ready_file_for`
//!   names one, because creating it is a side effect anyone who can start the app can request.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::actions::apps::{expand_tilde, slug};
use dibs_lib::fuzzing::{decode_xml_entities, plist_string_for_key};
use dibs_lib::instance::{handoff_from_args, handover_failed_from_args, ready_file_from_args, requested_exe};
use dibs_lib::updates::{mount_is_read_only, mount_point_in_df_output};

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    text: String,
    key: String,
    args: Vec<String>,
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fuzz_target!(|input: Input| {
    let text = &input.text;

    if let Some(mount) = mount_point_in_df_output(text) {
        assert!(!mount.is_empty());
        assert!(text.lines().any(|l| l.trim_end().ends_with(&mount)), "{mount:?} is not in {text:?}");
    }
    let _ = mount_is_read_only(text, &input.key);
    let df = format!("Filesystem 512-blocks Used Available Capacity Mounted on\n{text} 10 5 5 50% /Volumes/{}", input.key.trim());
    let _ = mount_point_in_df_output(&df);

    assert_eq!(decode_xml_entities(&escape(text)), *text, "entity decoding does not invert escaping");
    let key = input.key.replace(['<', '>'], "");
    if let Some(value) = plist_string_for_key(text, &key) {
        assert!(!value.is_empty());
    }
    let plist = format!("<dict><key>{key}</key>\n\t<string>{}</string></dict>", escape(text));
    let found = plist_string_for_key(&plist, &key);
    assert_eq!(found.as_deref(), Some(text.trim()).filter(|t| !t.is_empty()), "the value after {key:?}");

    let id = slug(text);
    assert!(!id.is_empty() && !id.contains('.') && !id.contains("--"), "{text:?} slugged to {id:?}");
    assert!(!id.starts_with('-') && !id.ends_with('-'), "{text:?} slugged to {id:?}");
    let _ = expand_tilde(text);

    let argv = || std::iter::once("/Applications/Dibs.app/Contents/MacOS/Dibs".to_owned()).chain(input.args.iter().cloned());
    let _ = (handoff_from_args(argv()), handover_failed_from_args(argv()));
    if let Some(ready) = ready_file_from_args(argv()) {
        let name = ready.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        assert!(ready.is_absolute() && name.starts_with("dibs-handover-") && name.ends_with(".ready"), "{ready:?}");
    }
    let _ = requested_exe(&input.args, text);
});
