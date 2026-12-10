//! **Every network call Dibs makes is a row of `privacy::network::NETWORK_CALLS`**, and this
//! census of the source fails on any it does not list.
//!
//! The list is what Settings › Privacy's *What leaves this Mac* and `docs/privacy.md` say, and the
//! README and the site link or port it. A list the code can outgrow silently is a privacy page
//! that lies, so it is held two ways: every place Dibs's own code opens a connection is named by
//! a row, and every address written in the code is a row's host or a named non-destination. The
//! style is `tests/architecture.rs`'s: the source read as text, comments and test modules left
//! out, with a control that shows the probe is reading what it claims to.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use dibs_lib::privacy::network::{hosts_in, Connection, Switch, NETWORK_CALLS, NOT_DESTINATIONS};

#[path = "support/source.rs"]
mod source;
use dibs_lib::settings::SCHEMA;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn files_under(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("readable").flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, ext, out);
        } else if path.extension().is_some_and(|e| e == ext) {
            out.push(path);
        }
    }
}

/// `src/**/*.rs`, each as `(path under src/, its code without its test modules)`. Tests are
/// full of addresses that are never contacted (`https://evil.test`), and they open no connection
/// of the app's.
fn sources() -> Vec<(String, String)> {
    let mut files = Vec::new();
    files_under(&root().join("src"), "rs", &mut files);
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let text = fs::read_to_string(&path).expect("readable");
            // Every test module removed by its braces, and nothing else: production code after an
            // early `#[cfg(test)]` item (a test-only field, a doc line) is still read (review I1).
            let code = source::without_test_modules(&text);
            let rel = path.strip_prefix(root().join("src")).expect("under src").to_string_lossy().replace('\\', "/");
            (rel, code)
        })
        .collect()
}

/// The lines of `code` that are code, not comments.
fn code_lines(code: &str) -> impl Iterator<Item = &str> {
    code.lines().filter(|line| {
        let t = line.trim_start();
        !t.starts_with("//") && !t.starts_with("/*") && !t.starts_with('*')
    })
}

fn socket_rows() -> impl Iterator<Item = &'static dibs_lib::privacy::network::NetworkCall> {
    NETWORK_CALLS.iter().filter(|c| c.connection == Connection::Socket)
}

/// The two ways Dibs's own code reaches the network: the one HTTP adapter, built
/// (`ai::transport::ReqwestTransport`), and the updater plugin, used. `reqwest::` itself is named
/// only by `ai/transport.rs` (`tests/architecture.rs` holds that), and the plugin is registered in
/// `lib.rs`, which opens nothing itself.
/// Whether `line` of `file` opens a connection of Dibs's own: builds the one HTTP adapter, by any
/// of its constructors (`ReqwestTransport::new`, `::with_timeouts`), or uses the updater plugin.
fn opens_a_connection(file: &str, line: &str) -> bool {
    (line.contains("ReqwestTransport::") && file != "ai/transport.rs")
        || (line.contains("tauri_plugin_updater::") && file != "lib.rs")
}

/// Re-review minors: `without_test_modules` removes a `pub(crate) mod tests` (11 files have one)
/// as it removes a `mod tests`, and an escaped quote in a char literal (`'\''`) does not end it — or
/// the next `"` opened a string that swallowed a `}` and with it the production code after.
#[test]
fn every_test_module_shape_is_removed_and_a_quote_char_ends_where_it_should() {
    let src = "fn keep_a() {}\n#[cfg(test)]\npub(crate) mod tests {\n    fn t() { let u = \"https://in-a-test.test\"; }\n}\nfn keep_b() {}\n";
    let read = source::without_test_modules(src);
    assert!(read.contains("keep_a") && read.contains("keep_b"), "{read}");
    assert!(!read.contains("in-a-test.test"), "a pub(crate) test module was read: {read}");

    let quotes = "fn keep_a() {}\n#[cfg(test)]\nmod tests {\n    const Q: [char; 2] = ['\\'','\"'];\n    fn t() {}\n}\nfn keep_b() {}\n";
    let read = source::without_test_modules(quotes);
    assert!(read.contains("keep_b"), "production code after the module was dropped: {read}");
    assert!(!read.contains("fn t()"), "the module was not removed: {read}");
}

/// Review I1: the opener probe knows every way the adapter is built, not one constructor of two.
#[test]
fn the_opener_probe_matches_every_constructor_of_the_adapter() {
    assert!(opens_a_connection("x.rs", "let t = ReqwestTransport::new()?;"));
    assert!(opens_a_connection("x.rs", "let t = crate::ai::transport::ReqwestTransport::with_timeouts(a, b)?;"));
    assert!(opens_a_connection("x.rs", "use tauri_plugin_updater::UpdaterExt;"));
    assert!(!opens_a_connection("ai/transport.rs", "ReqwestTransport::with_timeouts(a, b)"), "the adapter itself");
    assert!(!opens_a_connection("x.rs", "fn f(t: &ReqwestTransport) {}"), "a type is not a connection");
}

/// Review I1: the census reads production code wherever it sits, not only what comes before a
/// file's first `#[cfg(test)]` — which, in `sync/service.rs` (a test-only field at the top) and
/// `ai/aws.rs`, is most of the file. Each control is a symbol after that first line.
#[test]
fn the_census_reads_production_code_after_an_early_test_only_item() {
    let read: std::collections::BTreeMap<String, String> = sources().into_iter().collect();
    for (file, symbol) in [("sync/service.rs", "pub fn facts_of("), ("ai/aws.rs", "pub async fn")] {
        let whole = fs::read_to_string(root().join("src").join(file)).expect("readable");
        let first = whole.find("#[cfg(test)]").expect("an early #[cfg(test)]");
        assert!(whole[first..].contains(symbol), "the control: {symbol} is after {file}'s first #[cfg(test)]");
        assert!(read[file].contains(symbol), "the census does not read {file}'s {symbol}");
        assert!(!read[file].contains("mod tests {"), "{file}'s test module is still read");
    }
}

#[test]
fn every_place_dibs_opens_a_connection_is_on_the_list() {
    let openers: BTreeSet<String> = sources()
        .into_iter()
        .filter(|(file, code)| code_lines(code).any(|line| opens_a_connection(file, line)))
        .map(|(file, _)| file)
        .collect();
    // The control: Ask's service builds the transport, so a probe that finds nothing is not reading.
    assert!(openers.contains("ai/service.rs"), "the probe found no opener in ai/service.rs: {openers:?}");

    let listed: BTreeSet<&str> = socket_rows().flat_map(|c| c.opened_from.iter().copied()).collect();
    let unlisted: Vec<&String> = openers.iter().filter(|f| !listed.contains(f.as_str())).collect();
    assert!(
        unlisted.is_empty(),
        "these files open a connection and no row of privacy::network::NETWORK_CALLS names them — add a \
         row (or the file to its row's opened_from), and say what it sends: {unlisted:?}"
    );
    // A stale entry fails too: a file a row names either opens a connection, sends through the
    // adapter (`HttpTransport`), or is where the row's address is written.
    let code: std::collections::BTreeMap<String, String> = sources().into_iter().collect();
    for call in NETWORK_CALLS {
        for file in call.opened_from {
            assert!(root().join("src").join(file).is_file(), "{}: opened_from names {file}, which is not a file", call.id);
            let text = code_lines(&code[*file]).collect::<Vec<_>>().join("\n");
            let opens = text.lines().any(|line| opens_a_connection(file, line)) || text.contains("HttpTransport");
            let addressed = hosts_in(&text).iter().any(|h| call.hosts.contains(&h.as_str()));
            assert!(opens || addressed, "{}: {file} neither opens a connection nor names the row's hosts", call.id);
        }
        if call.connection != Connection::Socket {
            assert!(call.opened_from.is_empty(), "{}: not Dibs's own connection, yet it names a file that opens one", call.id);
        }
    }
}

/// Every `http://` or `https://` address in the code is a host of a `Socket` row or a named
/// non-destination — and the updater's endpoint, which is configuration, is the `updates` row's.
#[test]
fn every_address_in_the_code_is_on_the_list() {
    let allowed: BTreeSet<&str> = socket_rows()
        .flat_map(|c| c.hosts.iter().copied())
        .chain(NOT_DESTINATIONS.iter().map(|(host, _)| *host))
        .collect();
    let mut found: Vec<(String, String)> = Vec::new();
    for (file, code) in sources() {
        let text: String = code_lines(&code).collect::<Vec<_>>().join("\n");
        for host in hosts_in(&text) {
            found.push((file.clone(), host));
        }
    }
    // The controls: a plain literal, and one whose literal runs on over three lines.
    assert!(found.iter().any(|(f, h)| f == "ai/anthropic.rs" && h == "api.anthropic.com"), "{found:?}");
    assert!(found.iter().any(|(f, h)| f == "answers/weather.rs" && h == "api.open-meteo.com"), "{found:?}");

    let unlisted: Vec<&(String, String)> = found.iter().filter(|(_, h)| !allowed.contains(h.as_str())).collect();
    assert!(
        unlisted.is_empty(),
        "these addresses are in the code and on no row of privacy::network::NETWORK_CALLS — a missing row, \
         never a new allowance: {unlisted:?}"
    );

    let conf: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(root().join("tauri.conf.json")).expect("readable")).expect("JSON");
    let endpoints = conf["plugins"]["updater"]["endpoints"].as_array().expect("the updater's endpoints");
    let updates = NETWORK_CALLS.iter().find(|c| c.id == "updates").expect("the updates row");
    assert!(!endpoints.is_empty());
    for endpoint in endpoints {
        let endpoint = endpoint.as_str().expect("a string");
        for host in hosts_in(&format!("\"{endpoint}\"")) {
            assert!(updates.hosts.contains(&host.as_str()), "the updater asks {host}, which the updates row does not list");
        }
    }
}

#[test]
fn hosts_in_finds_a_host_and_ignores_comments_and_bare_schemes() {
    assert_eq!(hosts_in("let u = \"https://evil.test/x\";"), ["evil.test"]);
    assert_eq!(hosts_in("// https://doc.test"), Vec::<String>::new());
    assert_eq!(hosts_in("/// see <https://doc.test>"), Vec::<String>::new());
    assert_eq!(hosts_in("\"https://\""), Vec::<String>::new());
    assert_eq!(hosts_in("format!(\"https://bedrock.{region}.amazonaws.com\")"), ["bedrock.<region>.amazonaws.com"]);
    assert_eq!(hosts_in("\"http://localhost:11434/v1\""), ["localhost"]);
    // A host written as a pattern is still the host.
    assert_eq!(hosts_in(r#"r"(https://hooks\.slack\.com/services/)""#), ["hooks.slack.com"]);
}

/// A row's switch is a setting that exists, with the default the row says — the pane reads its
/// state from the schema, and a row naming a key nobody reads would draw a switch that does
/// nothing (AGENTS.md §1.1).
#[test]
fn every_switch_names_a_setting_that_exists_with_the_default_the_list_says() {
    let mut settings = 0;
    for call in NETWORK_CALLS {
        if let Switch::Setting { key, on_by_default } = call.switch {
            settings += 1;
            let def = SCHEMA.iter().find(|d| d.key == key).unwrap_or_else(|| panic!("{}: {key} is not a setting", call.id));
            assert_eq!(def.default, serde_json::json!(on_by_default), "{}: {key} ships {}", call.id, def.default);
        }
    }
    assert!(settings >= 3, "the update check, live answers and sync are each a setting");
}

/// The list is complete only if the code has no way to the network other than the two above: no
/// raw socket in Rust, and nothing of Apple's networking in the Swift bridge.
#[test]
fn no_other_way_to_the_network_is_in_the_code() {
    let sources = sources();
    assert!(sources.len() > 100, "found {} Rust files — wrong root?", sources.len());
    for (file, code) in &sources {
        for needle in ["std::net::", "TcpStream", "UdpSocket", "TcpListener"] {
            assert!(!code_lines(code).any(|l| l.contains(needle)), "{file} names {needle}: a connection no row lists");
        }
    }
    let mut swift = Vec::new();
    files_under(&root().join("swift"), "swift", &mut swift);
    assert!(!swift.is_empty(), "found no Swift sources — wrong root?");
    for file in swift {
        let text = fs::read_to_string(&file).expect("readable");
        for needle in ["URLSession", "NSURLConnection", "import Network"] {
            assert!(!text.contains(needle), "{} names {needle}", file.display());
        }
    }
}

/// The `window` row's claim, "Dibs's window loads nothing from the internet": the policy every
/// web view runs under lets it fetch only from the bundle and IPC. `tests/csp.rs` holds the rest.
#[test]
fn the_window_loads_nothing_from_the_internet() {
    let conf: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(root().join("tauri.conf.json")).expect("readable")).expect("JSON");
    let csp = conf["app"]["security"]["csp"].as_object().expect("a CSP object");
    assert_eq!(csp["connect-src"], "'self' ipc:");
    assert_eq!(csp["img-src"], "'self' data:");
    for (directive, sources) in csp {
        assert!(!sources.as_str().unwrap_or_default().contains("http"), "{directive} names {sources}");
    }
    assert!(NETWORK_CALLS.iter().any(|c| c.id == "window" && c.connection == Connection::OnThisMac));
}
