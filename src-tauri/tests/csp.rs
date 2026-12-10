//! The webview's Content Security Policy, held to what the app actually loads.
//!
//! ## Why this is a test and not just a line of config
//!
//! `tauri.conf.json` shipped `"csp": null` while the app captured `public.html` by default
//! and rendered model answers through `marked`. `null` means **no policy at all**: any script
//! that got into either webview could fetch anything and call `invoke()`, and `invoke()` is a
//! path to the clipboard history and to the provider calls Rust makes with the user's keys.
//! The Ask surface's own sanitiser (`src/surfaces/ask/SafeHtml.tsx`) is the first gate; this
//! policy is the second, and a second gate is only worth having if it cannot quietly revert
//! to `null` in a config edit nobody reviews as security.
//!
//! ## How Tauri 2.11.5 applies it — read from the crate, not assumed
//!
//! - **Production, including `tauri build --debug`** (what `run.sh signed` and
//!   `npm run dev:signed` produce): `tauri build` enables the `custom-protocol` feature, so
//!   `is_dev()` is false (`tauri-2.11.5/src/lib.rs:308`) and `csp` — not `devCsp` — is used
//!   (`manager/mod.rs:369-380`). It is sent as a `Content-Security-Policy` **response
//!   header** on every HTML asset served over `tauri://` (`manager/mod.rs:435-452`,
//!   `protocol/tauri.rs:182-183`). A header, not a `<meta>`, which is why `frame-ancestors`
//!   below is honoured rather than ignored.
//! - Tauri adds to `script-src` before sending it: a `'sha256-…'` for **every** bundled `.js`
//!   file (`tauri-codegen-2.6.3/src/embedded_assets.rs:171-197`) and for any inline
//!   `<script>` in the HTML (`context.rs:47-65`), and a nonce for any inline `<style>`
//!   (`tauri-utils-2.9.3/src/html2.rs:67-77`), merged in at serve time by `replace_csp_nonce`
//!   (`manager/mod.rs:126-153`, which also adds `'self'`). So the shipped `script-src` is
//!   `'self'` plus one hash per chunk — a hash allows inline code with exactly that text, which
//!   loosens nothing. Vite's built `index.html` has one external module script and one external
//!   stylesheet and no inline `<style>`, so `style-src` ships exactly as written below.
//! - Tauri's own IPC bootstrap is injected as WebKit user scripts, which a page CSP does not
//!   govern. Its IPC calls are `fetch()`es to `ipc://localhost/<cmd>` on macOS
//!   (`scripts/core.js` `convertFileSrc`, `scripts/ipc-protocol.js:37`); a CSP that blocked
//!   that scheme would not break the app outright — it falls back to `postMessage` with a
//!   console warning — which is exactly the kind of silent degradation this file exists to
//!   prevent, so `connect-src` names it.
//! - **`tauri dev` gets no CSP at all**, whatever the config says. On desktop the webview
//!   loads `devUrl` straight from Vite; the dev-server proxy that would carry the header is
//!   mobile-only (`manager/webview.rs:43`, `PROXY_DEV_SERVER = cfg!(all(dev, mobile))`).
//!   That is why there is no `devCsp`: it would be a setting that does nothing, and one a
//!   reader would take as evidence that dev runs under a policy. Verify a policy change in
//!   a signed build, never under `tauri dev`.

use std::collections::BTreeMap;
use std::fs;

/// Directive → sources, from `app.security.<field>` — whichever of Tauri's two accepted
/// shapes it is in (a policy string, or a directive map whose values are a string or a list).
fn policy(field: &str) -> Option<BTreeMap<String, Vec<String>>> {
    let conf = fs::read_to_string("tauri.conf.json").expect("tauri.conf.json unreadable");
    let conf: serde_json::Value = serde_json::from_str(&conf).expect("tauri.conf.json is not JSON");
    let csp = &conf["app"]["security"][field];

    let split = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    match csp {
        serde_json::Value::Null => None,
        serde_json::Value::String(text) => Some(
            text.split(';')
                .filter_map(|directive| {
                    let mut words = directive.split_whitespace();
                    let name = words.next()?.to_owned();
                    Some((name, words.map(str::to_owned).collect()))
                })
                .collect(),
        ),
        serde_json::Value::Object(map) => Some(
            map.iter()
                .map(|(name, sources)| {
                    let sources = match sources {
                        serde_json::Value::String(s) => split(s),
                        serde_json::Value::Array(list) => list
                            .iter()
                            .flat_map(|s| split(s.as_str().unwrap_or_default()))
                            .collect(),
                        other => panic!("`{name}` has sources of an unexpected shape: {other}"),
                    };
                    (name.clone(), sources)
                })
                .collect(),
        ),
        other => panic!("app.security.{field} is neither null, a string nor a map: {other}"),
    }
}

fn shipped() -> BTreeMap<String, Vec<String>> {
    policy("csp").unwrap_or_else(|| {
        panic!(
            "app.security.csp is null: the webviews run with no Content Security Policy, so \
             any injected script can fetch anywhere and call invoke(). See this file's header."
        )
    })
}

fn sources<'a>(csp: &'a BTreeMap<String, Vec<String>>, directive: &str) -> &'a [String] {
    csp.get(directive).map(Vec::as_slice).unwrap_or_else(|| {
        panic!("the CSP has no `{directive}` directive; it has {:?}", csp.keys().collect::<Vec<_>>())
    })
}

#[test]
fn the_webviews_run_under_a_content_security_policy() {
    // The regression this file is named for: `null` is no policy at all.
    let csp = shipped();
    assert_eq!(
        sources(&csp, "default-src"),
        ["'none'"],
        "default-src is the fallback for every fetch directive not listed — fonts, media, \
         frames, workers, manifests. Dibs loads none of those, so anything unlisted is refused \
         rather than allowed from somewhere."
    );
}

#[test]
fn no_directive_lets_the_webview_reach_the_network() {
    // AGENTS.md §1.4: the webview asks Rust to make provider calls and never makes one itself.
    // Every source here must therefore be a keyword (`'self'`, `'none'`) or one of the two
    // schemes that never leave the process — inline `data:` and Tauri's `ipc:`. An
    // allowlist, because the denylist this replaced (wildcards, network schemes, anything
    // with a dot or `://`) let `localhost:11434` through: a dotless host, and exactly the
    // local Ollama endpoint someone would add "so Ask can call it directly". A remote origin
    // added "just for one image" would be a way for injected content to send the clipboard
    // somewhere.
    let csp = shipped();
    let local_schemes = ["data:", "ipc:"];
    for (directive, list) in &csp {
        for source in list {
            let keyword = source.len() > 2 && source.starts_with('\'') && source.ends_with('\'');
            assert!(
                keyword || local_schemes.contains(&source.as_str()),
                "`{directive}` allows `{source}`, which reaches beyond this app. The webview has \
                 no network of its own (AGENTS.md §1.4) — make the call from Rust instead."
            );
        }
    }
}

#[test]
fn script_and_style_come_only_from_the_bundle() {
    // No `'unsafe-inline'`, no `'unsafe-eval'`. The audit behind this (Oct 2026): the built
    // `dist/` has no inline script or style, no `eval`/`new Function`, and no code that creates
    // a `<style>` element or writes a `style` *attribute*; React's `style={}` goes through
    // CSSOM (`element.style.x = …`), which `style-src` does not govern. If a dependency starts
    // needing one of these, that is a finding to report, not a keyword to add — and note that
    // Tauri adds nonces to `style-src` the moment an inline `<style>` appears in `index.html`,
    // and a browser ignores `'unsafe-inline'` once a nonce is present.
    let csp = shipped();
    for directive in ["script-src", "style-src"] {
        assert_eq!(sources(&csp, directive), ["'self'"], "`{directive}`");
    }
}

#[test]
fn every_image_url_rust_hands_the_renderer_is_allowed() {
    // A relationship, not a constant. Three things reach `<img src>`: clip thumbnails
    // (`capture/thumbnail.rs`) and launcher icons (`actions/appicon.rs`), each built from its
    // module's `DATA_URL_PREFIX` and gated by `format.ts`'s `thumbnailSrc`, and the full-size
    // picture from `get_clip_image`. If any of them moved to another scheme, those images would
    // go blank with nothing but a console line to say why — so the scheme is read out of the
    // source, not restated here.
    let csp = shipped();
    let allowed = sources(&csp, "img-src");
    for file in ["src/capture/thumbnail.rs", "src/actions/appicon.rs"] {
        let source = fs::read_to_string(file).unwrap_or_else(|e| panic!("{file}: {e}"));
        let prefix = source
            .lines()
            .find_map(|line| line.trim().strip_prefix("const DATA_URL_PREFIX: &str = \""))
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_else(|| panic!("{file} no longer declares `const DATA_URL_PREFIX`"));
        let scheme = format!("{}:", prefix.split(':').next().unwrap());
        assert!(
            allowed.contains(&scheme),
            "{file} emits `{prefix}…` image URLs, and img-src {allowed:?} does not allow `{scheme}`"
        );
    }
    // The third: the full-size picture `ImageViewer.tsx` paints, which `get_clip_image` builds
    // inline with `format!` rather than from a prefix constant. Read out of that function's
    // body, so the viewer cannot go blank behind a policy the thumbnails still satisfy.
    let commands = fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs");
    let body = commands
        .split_once("pub fn clip_image_data_url(")
        .map(|(_, rest)| rest)
        .expect("ipc/commands.rs no longer has `clip_image_data_url`");
    let url = body
        .split('"')
        .find(|literal| literal.contains(";base64,"))
        .expect("`clip_image_data_url` no longer formats a `…;base64,` URL");
    let scheme = format!("{}:", url.split(':').next().unwrap());
    assert!(
        allowed.contains(&scheme),
        "get_clip_image emits `{url}` URLs, and img-src {allowed:?} does not allow `{scheme}`"
    );
    // And `'self'`, for the one bundled image: `index.html`'s favicon.
    assert!(allowed.contains(&"'self'".to_owned()), "img-src {allowed:?}");
}

#[test]
fn ipc_stays_on_tauris_custom_protocol() {
    // `connect-src` governs `fetch`, and `invoke()` is a `fetch` to `ipc://localhost/<cmd>` on
    // macOS. Blocked, Tauri falls back to `postMessage` with a console warning — every command
    // still works, which is precisely why it would never be noticed. `'self'` is for Vite's
    // modulepreload polyfill, which `fetch`es same-origin chunks on a WebKit too old to
    // preload natively (the bundle's floor is macOS 13).
    let csp = shipped();
    let connect = sources(&csp, "connect-src");
    assert!(connect.contains(&"ipc:".to_owned()), "connect-src {connect:?}");
    assert!(connect.contains(&"'self'".to_owned()), "connect-src {connect:?}");
}

#[test]
fn the_document_cannot_be_rebased_framed_or_made_to_submit_anywhere() {
    // Three directives that do not fall back to `default-src`, so `'none'` there does not
    // cover them. `<base href>` would re-point every relative URL in the bundle; a frame
    // around a panel is a clickjacking surface; and the one `<form>` in the app (the Ask key
    // prompt) calls `preventDefault`, so a real submission only ever comes from injected markup.
    // `object-src` is implied by `default-src` and stated anyway, because it is the directive
    // every CSP evaluator checks first.
    let csp = shipped();
    for directive in ["base-uri", "frame-ancestors", "form-action", "object-src"] {
        assert_eq!(sources(&csp, directive), ["'none'"], "`{directive}`");
    }
}

#[test]
fn there_is_no_dev_policy_because_tauri_dev_applies_none() {
    // See the header: on desktop, `tauri dev` loads Vite directly and attaches no policy, so a
    // `devCsp` here would be configuration that changes nothing while reading as though dev
    // were protected — and a *looser* one would invite "it works in dev" as evidence about a
    // signed build. If a Tauri upgrade starts proxying the desktop dev server, revisit this.
    assert!(
        policy("devCsp").is_none(),
        "app.security.devCsp is set, but desktop `tauri dev` loads devUrl directly and applies \
         no CSP (tauri-2.11.5 manager/webview.rs:43)"
    );
}
