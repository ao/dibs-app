//! `seed_history` — fills an empty Dibs history with a realistic 100,000 clips, for the whole-app
//! numbers (`docs/numbers.md`, `scripts/measure-app.mjs`).
//!
//! Every clip goes **through the capture pipeline** (`capture::capture_once` over a
//! `FakeClipboard`), so the rows, flavours, blob files and search index are the ones a real copy
//! makes — not a second opinion about what a clip is. Then its copy time is moved back, so the
//! spans the last two years, oldest first.
//!
//! # The mix (`seed_history v1`)
//!
//! - **Text:** lengths from `depth_probe`'s `text_len` (the shape of the 999 fixture clips), words
//!   from its `synth_text` (`support/mix.rs`), each ending in the clip's number in base 36 so no
//!   two are alike — the pipeline dedupes, and a short text drawn from 25 words repeats often.
//! - **Images:** one clip in `--image-every` (100) is a 640×480 PNG of seeded noise, about 1.2 MB,
//!   stored as the PNG alone. Noise, because it does not compress: the pessimistic size.
//! - **Pins:** one in `--pin-every` (166, the fixture's rate).
//! - **Apps:** eight in rotation (Safari, Notes, Terminal, Xcode, Slack, Mail, Messages, Finder).
//! - **Times:** evenly over the `--days` (730) before seeding.
//!
//! It stays **inside the shipped defaults**: settings are the schema's, read from an empty folder,
//! and the run fails unless the history ends under `clipboard.maxTotalBytes` with every clip kept,
//! so the app evicts nothing when it opens it. `depth_probe`'s "real" mix (1,000 images of 7.6 MB)
//! is about 15 GB at 100,000 and is not a state a default install can reach.
//!
//! # What it refuses (`dibs_lib::measure::seed_target`)
//!
//! Anything but the folder Dibs opens on this account, Tauri's for the bundle id (`data_dir::current`);
//! a symbolic link; a history with a clip, a note or a snippet in it; any moment a copy of Dibs is
//! running under this account; and a seeder built where git could not name its commit (a source
//! archive), whose seed the harness would refuse to measure. Each is refused before anything is
//! written. It is for a spare macOS account, never the owner's.
//!
//! ```text
//! cd src-tauri
//! cargo run --release --example seed_history -j 2 -- \
//!     --into "$HOME/Library/Application Support/com.ataiva.dibs" --clips 100000
//! ```
//!
//! It writes `<folder>/.seeded.json` last — counts, version, the commit it was built from and the
//! schema it wrote — which `scripts/measure-app.mjs` requires before it measures a seeded history,
//! and holds to the measured build: **build it in a git checkout of the candidate's own commit.**

#[path = "support/mix.rs"]
mod mix;

use dibs_lib::capture::{capture_once, CaptureOutcome};
use dibs_lib::measure::{history_counts, seed_target, SeedRefusal};
use dibs_lib::platform::fake::{FakeClipboard, FakeFocusedApp};
use dibs_lib::settings::Settings;
use dibs_lib::store::{clips, migrations, Store};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The mix's name in `.seeded.json`. A change to what is seeded is a new name.
const MIX: &str = "seed_history v1";

/// The commit this seeder was built from (`build.rs`), empty where git could not name it: the
/// harness holds the seeded history to the measured build by it, so without one nothing is seeded.
const COMMIT: &str = env!("DIBS_BUILD_COMMIT");

const APPS: [(&str, &str); 8] = [
    ("com.apple.Safari", "Safari"),
    ("com.apple.Notes", "Notes"),
    ("com.apple.Terminal", "Terminal"),
    ("com.apple.dt.Xcode", "Xcode"),
    ("com.tinyspeck.slackmacgap", "Slack"),
    ("com.apple.mail", "Mail"),
    ("com.apple.MobileSMS", "Messages"),
    ("com.apple.finder", "Finder"),
];

const IMAGE_WIDTH: u32 = 640;
const IMAGE_HEIGHT: u32 = 480;

struct Args {
    into: PathBuf,
    clips: u64,
    image_every: u64,
    pin_every: u64,
    days: u64,
}

const USAGE: &str = "usage: seed_history --into <Dibs's data folder> --clips N \
[--image-every 100] [--pin-every 166] [--days 730]

For a spare macOS account only: it refuses any history that is not empty, and any moment Dibs runs.";

fn main() {
    if let Err(err) = run() {
        eprintln!("seed_history: {err}");
        std::process::exit(1);
    }
}

fn parse() -> Result<Args, String> {
    let mut into = None;
    let mut clips = None;
    let (mut image_every, mut pin_every, mut days) = (100, 166, 730);
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{flag} needs a value\n\n{USAGE}"));
        let number = |text: String| text.parse::<u64>().map_err(|_| format!("{flag}: {text:?} is not a whole number"));
        match flag.as_str() {
            "--into" => into = Some(PathBuf::from(value()?)),
            "--clips" => clips = Some(number(value()?)?),
            "--image-every" => image_every = number(value()?)?,
            "--pin-every" => pin_every = number(value()?)?,
            "--days" => days = number(value()?)?,
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other:?}\n\n{USAGE}")),
        }
    }
    let (Some(into), Some(clips)) = (into, clips) else { return Err(USAGE.into()) };
    if clips == 0 || image_every == 0 || pin_every == 0 || days == 0 {
        return Err("--clips, --image-every, --pin-every and --days must each be at least 1".into());
    }
    Ok(Args { into, clips, image_every, pin_every, days })
}

fn explain(refusal: SeedRefusal) -> String {
    match refusal {
        SeedRefusal::NotAbsolute => "--into must be an absolute path".into(),
        SeedRefusal::Symlink => "--into is a symbolic link; name the folder itself".into(),
        SeedRefusal::NotWhatDibsOpens { opens } => format!(
            "Dibs on this account opens {} rather than this folder, so it would never see the seeded \
             history",
            opens.display()
        ),
        SeedRefusal::Running => "a copy of Dibs is running under this account: quit it (menu bar › Quit Dibs) first".into(),
        SeedRefusal::NotEmpty { clips, notes, snippets } => format!(
            "this history is not empty ({clips} clips, {notes} notes, {snippets} snippets): the seeder only \
             fills the empty history a first launch leaves, on a spare account"
        ),
        SeedRefusal::NoCommit => "this seeder was built where git could not name its commit (a source archive?), \
            and the harness measures a seeded history only with the build that seeded it: build seed_history in \
            a git checkout of the candidate's commit. Nothing was written."
            .into(),
    }
}

/// Whether a copy of Dibs (its binary is `Dibs` in `Dibs.app/Contents/MacOS/`, and `dibs` as cargo
/// builds it, hence `-i`) runs under this account. An answer `pgrep` could not give is a refusal,
/// not a "no".
fn dibs_running() -> Result<bool, String> {
    // SAFETY: getuid cannot fail and touches no memory.
    let uid = unsafe { libc::getuid() };
    let status = std::process::Command::new("pgrep")
        .args(["-U", &uid.to_string(), "-i", "-x", "dibs"])
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("could not run pgrep to check that Dibs is not running: {e}"))?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(format!("pgrep could not say whether Dibs is running ({status})")),
    }
}

/// Clip `i`'s text: `len` bytes of the corpus, ending in `i` in base 36 so it is unique.
fn unique_text(i: u64, len: usize) -> String {
    let tag = base36(i);
    let body = mix::synth_text(i, len.saturating_sub(tag.len() + 1), None);
    format!("{} {tag}", body.trim_end())
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    while out.len() < 4 {
        out.push(b'0');
    }
    out.reverse();
    String::from_utf8(out).expect("ASCII digits")
}

/// A 640×480 PNG of noise drawn by `seed`: decodable, distinct, and incompressible.
fn noise_png(seed: u64) -> Result<Vec<u8>, String> {
    let mut pixels = Vec::with_capacity((IMAGE_WIDTH * IMAGE_HEIGHT * 4) as usize);
    let mut r = mix::mix64(seed ^ 0x1A6E_5EED);
    while pixels.len() < pixels.capacity() {
        r = mix::mix64(r);
        pixels.extend_from_slice(&r.to_le_bytes());
    }
    pixels.truncate((IMAGE_WIDTH * IMAGE_HEIGHT * 4) as usize);
    let image = image::RgbaImage::from_raw(IMAGE_WIDTH, IMAGE_HEIGHT, pixels).ok_or("the noise buffer is the wrong size")?;
    let mut png = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| format!("could not encode a PNG: {e}"))?;
    Ok(png.into_inner())
}

fn run() -> Result<(), String> {
    let args = parse()?;

    // The checks on the folder as named, then as resolved (`/var` is `/private/var` on macOS).
    let lstat = std::fs::symlink_metadata(&args.into);
    if let Ok(meta) = &lstat {
        if !meta.file_type().is_symlink() && !meta.is_dir() {
            return Err(format!("{} is not a folder", args.into.display()));
        }
    } else {
        return Err(format!(
            "{} does not exist: launch Dibs once on this account, finish the first run, and quit it",
            args.into.display()
        ));
    }
    let running = dibs_running()?;
    seed_target(&args.into, (0, 0, 0), running, COMMIT).map_err(explain)?;
    let dir = args
        .into
        .canonicalize()
        .map_err(|e| format!("could not resolve {}: {e}", args.into.display()))?;

    // Counted read-only, and judged, before anything opens it to write: `Store::open` sets WAL and runs
    // migrations, which is a write into a history this may be about to refuse (review M6).
    let db = dir.join(dibs_lib::store::HISTORY_FILE);
    seed_target(&dir, history_counts(&db)?, running, COMMIT).map_err(explain)?;
    let store = Store::open(&db).map_err(|e| format!("could not open the history: {e}"))?;

    // The schema's defaults, from a folder with no settings.json: what a new install captures with.
    let defaults = tempfile::tempdir().map_err(|e| format!("could not make a folder for default settings: {e}"))?;
    let settings = Settings::load(defaults.path());
    let budget = settings
        .get_i64("clipboard.maxTotalBytes")
        .ok_or("the schema has no clipboard.maxTotalBytes")? as u64;

    let board = FakeClipboard::new();
    let app = FakeFocusedApp::new();
    let now = SystemTime::now();
    let span = Duration::from_secs(args.days * 86_400);
    let start = now.checked_sub(span).ok_or("--days reaches before 1970")?;
    let step = span / u32::try_from(args.clips).map_err(|_| "--clips is too large")?;

    let began = Instant::now();
    let (mut images, mut pins) = (0u64, 0u64);
    for i in 0..args.clips {
        let (bundle, name) = APPS[(i % APPS.len() as u64) as usize];
        app.set_frontmost(bundle, name);
        let is_image = i % args.image_every == args.image_every - 1;
        if is_image {
            board.set_contents(&[("public.png", noise_png(i)?)]);
        } else {
            board.set_text(&unique_text(i, mix::text_len(mix::mix64(i))));
        }
        let outcome = capture_once(&board, &app, &store, &settings, &dir).map_err(|e| format!("clip {i}: {e}"))?;
        let clip = match outcome {
            Some(CaptureOutcome::Inserted { clip, evicted, .. }) => {
                if !evicted.is_empty() {
                    return Err(format!(
                        "clip {i}: capture evicted {} clips — the seed has left the shipped defaults",
                        evicted.len()
                    ));
                }
                clip
            }
            Some(CaptureOutcome::Deduped { .. }) => return Err(format!("clip {i} was a duplicate of an earlier one")),
            Some(CaptureOutcome::Refused { .. }) => return Err(format!("clip {i} was refused as too large")),
            None => return Err(format!("clip {i} was not recorded (the privacy gate or a filter declined it)")),
        };
        let at = clips::iso8601(start + step * u32::try_from(i).map_err(|_| "--clips is too large")?);
        store
            .conn()
            .execute(
                "UPDATE clips SET first_copied_at = ?2, last_copied_at = ?2 WHERE id = ?1",
                rusqlite::params![clip.id, at],
            )
            .map_err(|e| format!("clip {i}: could not date it: {e}"))?;
        if i % args.pin_every == args.pin_every - 1 {
            clips::set_pinned(&store, &clip.id, true).map_err(|e| format!("clip {i}: could not pin it: {e}"))?;
            pins += 1;
        }
        if is_image {
            images += 1;
        }
        if (i + 1) % 10_000 == 0 {
            println!("{} clips, {:.0} s", i + 1, began.elapsed().as_secs_f64());
        }
    }

    let count = clips::count(&store).map_err(|e| format!("could not count the clips: {e}"))?;
    let total = clips::total_bytes(&store).map_err(|e| format!("could not size the history: {e}"))?;
    if count != args.clips {
        return Err(format!("the history holds {count} clips, not {}: something merged or evicted", args.clips));
    }
    if total >= budget {
        return Err(format!(
            "the history is {total} bytes, not under clipboard.maxTotalBytes ({budget}): Dibs would evict at launch"
        ));
    }

    let seeded_at = now.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let marker = serde_json::json!({
        "clips": count,
        "images": images,
        "pins": pins,
        "totalBytes": total,
        "seededAt": clips::iso8601(UNIX_EPOCH + Duration::from_secs(seeded_at)),
        "version": env!("CARGO_PKG_VERSION"),
        // Which build seeded it, so the harness can refuse to measure it with another: a seeder from a
        // newer commit can leave a schema the candidate refuses (review M9).
        "commit": COMMIT.trim(),
        "tree": env!("DIBS_BUILD_DIRTY").trim(),
        "schema": migrations::LATEST_VERSION,
        "mix": MIX,
    });
    write_marker(&dir.join(".seeded.json"), &marker.to_string())?;
    println!("{marker}");
    Ok(())
}

/// `.seeded.json`, `0600` like the rest of the folder, never through a link.
fn write_marker(path: &Path, text: &str) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| format!("could not write {}: {e}", path.display()))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .map_err(|e| format!("could not write {}: {e}", path.display()))
}
