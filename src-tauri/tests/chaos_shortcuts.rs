//! Chaos for Apple Shortcuts: the real runner (`shell::run`) against fake `shortcuts` binaries
//! that hang, flood, fail, lie and print garbage — on any Unix, no Shortcuts app needed.
//!
//! Each fake is a `/bin/sh` script standing where `/usr/bin/shortcuts` would (`Cli::binary`),
//! so everything between Dibs and the tool — the argv, the environment, the input file, the
//! process group, the bounds — is the production code. The claims are counts and states, never
//! wall-clock bounds: a hang is stopped by its timeout or by a cancel, and the test asserts that it
//! was, not how fast.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dibs_lib::shell::run::Control;
use dibs_lib::shortcuts::catalog::{Catalog, Monotonic};
use dibs_lib::shortcuts::list::MAX_SHORTCUTS;
use dibs_lib::shortcuts::run::{Cli, CliError, OUTPUT_CAP};
use dibs_lib::shortcuts::{ShortcutEvent, ShortcutInput, ShortcutRunRequest, ShortcutRunState, Shortcuts};

const ID: &str = "6BD27B46-3F85-4A42-B8B1-04781446C6A7";

/// A fake `shortcuts`: `script` is the body of a `/bin/sh` script, `$1` the subcommand.
///
/// **Not written as an executable per test.** Writing a file and then executing it races every
/// other test thread's `fork`: a child forked while the file is open for writing holds that
/// descriptor until it execs, and executing the file meanwhile fails with `ETXTBSY` ("Text file
/// busy") — measured on the EC2 builder, four tests at once. So one wrapper is written, once, before
/// any test here can start a process ([`wrapper`]), each test's `shortcuts` is a hard link to it —
/// a link opens nothing — and the wrapper `exec`s `/bin/sh` on the test's own `script.sh`, which is
/// only ever read. `exec` keeps the pid, so `$$` in a script is the process the runner started.
fn fake(dir: &Path, script: &str) -> PathBuf {
    std::fs::write(dir.join("script.sh"), format!("{script}\n")).unwrap();
    let path = dir.join("shortcuts");
    std::fs::hard_link(wrapper(), &path).unwrap();
    path
}

fn wrapper() -> &'static Path {
    static WRAPPER: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    WRAPPER.get_or_init(|| {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("dibs-chaos-shortcuts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wrapper");
        std::fs::write(&path, "#!/bin/sh\nexec /bin/sh \"${0%/*}/script.sh\" \"$@\"\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    })
}

/// A `Cli` over a fake, with the real ten-second listing timeout: a listing that is meant to work
/// must not fail because this machine was slow to start a process. Measured on the Mac on
/// 2026-10-28 (load average 16, an endpoint scanner reading each new script): an `echo` listing
/// took longer than 800 ms, which is why only the tests *about* a timeout shorten it.
fn cli(dir: &Path, script: &str) -> Cli {
    let scratch = dir.join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    Cli { binary: fake(dir, script), scratch_root: scratch, ..Cli::system() }
}

/// [`cli`], with a listing timeout short enough for a test that waits for one to fire.
fn cli_timing_out(dir: &Path, script: &str, timeout: Duration) -> Cli {
    Cli { list_timeout: timeout, ..cli(dir, script) }
}

/// Whether any process of group `pgid` is left. `kill(2)` with 0 sends nothing.
fn group_alive(pgid: i32) -> bool {
    unsafe { libc::kill(-pgid, 0) == 0 }
}

/// Wait (bounded, by count) for the pid a fake wrote, and for its group to be gone.
async fn pid_from(file: &Path) -> i32 {
    for _ in 0..2_000 {
        if let Some(pid) = std::fs::read_to_string(file).ok().and_then(|t| t.trim().parse().ok()) {
            return pid;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the fake never wrote its pid");
}

async fn gone(pgid: i32) -> bool {
    for _ in 0..2_000 {
        if !group_alive(pgid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    false
}

/// Whether `pid` is a live process — not gone, and not a zombie waiting to be reaped.
fn running(pid: i32) -> bool {
    let out = std::process::Command::new("/bin/ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    let stat = stat.trim();
    !stat.is_empty() && !stat.starts_with('Z')
}

fn empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).map(|mut d| d.next().is_none()).unwrap_or(true)
}

#[tokio::test]
async fn a_listing_that_hangs_is_given_up_at_its_timeout_and_leaves_no_process() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    // Five seconds, not less: the fake has to have started — and written its pid — before the
    // timeout fires for "no process left" to mean anything, and on the Mac a new script waits on
    // the endpoint scanner first (800 ms was measured to be too short there, 2026-10-28).
    let cli = cli_timing_out(dir.path(), &format!("echo $$ > {}; sleep 600", pidfile.display()), Duration::from_secs(5));
    let listed = tokio::spawn(async move { cli.list().await });
    let pid = pid_from(&pidfile).await;
    assert!(matches!(listed.await.unwrap(), Err(CliError::ListTimedOut(_))), "a hung listing was not given up");
    assert!(gone(pid).await, "the hung listing's process outlived its timeout");
}

#[tokio::test]
async fn a_catalogue_whose_listing_hangs_keeps_the_library_it_had_and_runs_one_listing_at_a_time() {
    // The first listing works; the second hangs until the test ends it. Fifty panel opens during
    // it start nothing.
    //
    // Ended by the test, not by the listing's timeout. One timeout had to be short enough to end
    // the hang and long enough for the first listing to start, which is a wall-clock bound: on the
    // Mac under background QoS, with the endpoint scanner reading each new script, the first
    // listing outran 5 s and the library was empty (2026-10-29). The timeout is now only a bound on
    // a broken test; nothing waits for it.
    let dir = tempfile::tempdir().unwrap();
    let flag = dir.path().join("listed-once");
    let pidfile = dir.path().join("hung-pid");
    let script = format!(
        "if [ -e {flag} ]; then echo $$ > {pid}; exec sleep 600; fi; touch {flag}; echo 'Take a Break ({ID})'",
        flag = flag.display(),
        pid = pidfile.display()
    );
    let cli = Arc::new(cli_timing_out(dir.path(), &script, Duration::from_secs(300)));
    let clock = Arc::new(Ticks::default());
    let catalog = Arc::new(Catalog::new(cli.clone(), clock.clone(), Arc::new(|| true)));
    catalog.refresh_if_stale().unwrap().await.unwrap();
    assert_eq!(catalog.library().len(), 1);

    clock.advance(Duration::from_secs(3_600));
    let hung = catalog.refresh_if_stale().expect("a stale library is listed again");
    for _ in 0..50 {
        assert!(catalog.refresh_if_stale().is_none(), "a second listing started behind a hung one");
    }
    // The hang is real — the fake is running, and the listing still out — and then it is ended.
    // A count, not a time: up to a minute for a new process to start on a loaded Mac.
    let mut pid = None;
    for _ in 0..12_000 {
        pid = std::fs::read_to_string(&pidfile).ok().and_then(|t| t.trim().parse::<i32>().ok());
        if pid.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let pid = pid.expect("the second listing never started");
    assert!(catalog.status().refreshing, "the hung listing was not still running");
    for _ in 0..50 {
        assert!(catalog.refresh_if_stale().is_none(), "a second listing started behind a hung one");
    }
    // SAFETY: a plain signal to the fake's own process, which `exec` made the `sleep`.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    hung.await.unwrap();
    assert_eq!(catalog.listings(), 2);
    assert_eq!(catalog.library().len(), 1, "a hung listing emptied the library");
    assert!(catalog.status().error.is_some(), "a hung listing was not said");
}

#[tokio::test]
async fn a_listing_of_tens_of_megabytes_is_read_to_its_bound_and_no_further() {
    let dir = tempfile::tempdir().unwrap();
    // 400,000 lines of a valid shortcut each, ~21 MB: ten times the byte bound. `yes`, because a
    // shell loop writing them is slower than the listing's own timeout, which is a different test.
    let cli = cli(dir.path(), "yes 'Shortcut (6BD27B46-3F85-4A42-B8B1-04781446C6A7)' | head -n 400000");
    let listing = cli.list().await.unwrap();
    assert!(listing.shortcuts.len() <= MAX_SHORTCUTS);
    assert_eq!(listing.shortcuts.len(), 1, "one identifier, repeated, is one shortcut");
    assert!(listing.unread > 0);
}

#[tokio::test]
async fn a_listing_of_garbage_is_counted_and_never_trusted() {
    let dir = tempfile::tempdir().unwrap();
    let cli = cli(dir.path(), "head -c 200000 /dev/urandom; printf '\\nReal ({ID})\\n'".replace("{ID}", ID).as_str());
    let listing = cli.list().await.unwrap();
    assert!(listing.shortcuts.iter().any(|s| s.name == "Real"));
    for shortcut in &listing.shortcuts {
        assert!(dibs_lib::shortcuts::list::is_identifier(&shortcut.id));
        assert!(!shortcut.name.chars().any(char::is_control));
    }
}

#[tokio::test]
async fn a_listing_that_fails_says_the_tools_words() {
    let dir = tempfile::tempdir().unwrap();
    let cli = cli(dir.path(), "echo 'Error: Shortcuts is not available' >&2; exit 1");
    match cli.list().await {
        Err(CliError::ListFailed(why)) => assert!(why.contains("Shortcuts is not available"), "{why}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_tool_that_is_not_there_is_an_error_and_not_a_hang() {
    let _ = wrapper();
    let cli = Cli { binary: PathBuf::from("/nonexistent/shortcuts"), ..Cli::system() };
    assert!(matches!(cli.list().await, Err(CliError::Start(_))));
    assert!(matches!(cli.run(ID, None, Control::new(), None).await, Err(CliError::Start(_))));
}

#[tokio::test]
async fn the_tool_gets_argv_only_by_identifier_and_a_minimal_environment() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let cli = cli(
        dir.path(),
        &format!("for a in \"$@\"; do echo \"arg:$a\"; done > {log}; /usr/bin/env >> {log}", log = log.display()),
    );
    let ran = cli.run(ID, None, Control::new(), None).await.unwrap();
    assert!(ran.exit.success());
    let seen = std::fs::read_to_string(&log).unwrap();
    let args: Vec<&str> = seen.lines().filter_map(|l| l.strip_prefix("arg:")).collect();
    assert_eq!(args, ["run", ID, "--output-type", "public.utf8-plain-text"], "{seen}");
    let names: Vec<&str> = seen.lines().filter(|l| !l.starts_with("arg:")).filter_map(|l| l.split('=').next()).collect();
    for name in &names {
        assert!(["PATH", "HOME", "USER", "LOGNAME", "TMPDIR", "LANG", "PWD", "SHLVL", "_", "OLDPWD"].contains(name), "{name} reached the tool: {seen}");
    }
}

#[tokio::test]
async fn the_input_is_a_file_only_the_user_can_read_and_it_is_gone_after_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let cli = cli(
        dir.path(),
        &format!(
            "while [ $# -gt 0 ]; do if [ \"$1\" = --input-path ]; then f=\"$2\"; fi; shift; done; \
             ls -ln \"$f\" | cut -c1-10 > {log}; ls -lnd \"$(dirname \"$f\")\" | cut -c1-10 >> {log}; cat \"$f\"",
            log = log.display()
        ),
    );
    let scratch = cli.scratch_root.clone();
    let ran = cli.run(ID, Some("bonjour"), Control::new(), None).await.unwrap();
    assert_eq!(ran.text, "bonjour", "the input did not reach the tool");
    let modes = std::fs::read_to_string(&log).unwrap();
    let modes: Vec<&str> = modes.lines().collect();
    assert_eq!(modes, ["-rw-------", "drwx------"], "the input or its folder was readable by others");
    assert!(empty(&scratch), "the run's folder outlived it: {:?}", std::fs::read_dir(&scratch).unwrap().collect::<Vec<_>>());
}

#[tokio::test]
async fn an_output_of_tens_of_megabytes_is_kept_to_its_bound_and_counted() {
    let dir = tempfile::tempdir().unwrap();
    let cli = cli(dir.path(), "yes dibs | head -c 30000000");
    let ran = cli.run(ID, None, Control::new(), None).await.unwrap();
    assert!(ran.text.len() <= OUTPUT_CAP);
    assert_eq!(ran.total, 30_000_000);
    assert!(ran.truncated());
}

#[tokio::test]
async fn a_shortcut_that_waits_forever_has_no_deadline_and_stops_when_cancelled_leaving_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let cli = cli(dir.path(), &format!("echo $$ > {}; sleep 600", pidfile.display()));
    let scratch = cli.scratch_root.clone();
    let control = Control::new();
    let stopper = control.clone();
    let run = tokio::spawn(async move { cli.run(ID, Some("input"), stopper, None).await });
    let pid = pid_from(&pidfile).await;
    // No deadline: still running after its listing timeout would long have fired.
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(!run.is_finished(), "a run with no deadline ended by itself");
    control.kill();
    let ran = run.await.unwrap().unwrap();
    assert!(ran.exit.killed);
    assert!(!ran.exit.timed_out);
    assert!(gone(pid).await, "a cancelled shortcut left its process behind");
    assert!(empty(&scratch), "a cancelled run's input outlived it");
}

#[tokio::test]
async fn a_failed_run_says_the_tools_words() {
    let dir = tempfile::tempdir().unwrap();
    let cli = cli(dir.path(), "echo 'Error: The operation couldn’t be completed. Couldn’t find shortcut' >&2; exit 1");
    let ran = cli.run(ID, None, Control::new(), None).await.unwrap();
    assert_eq!(ran.exit.code, Some(1));
    assert_eq!(ran.error, "Error: The operation couldn’t be completed. Couldn’t find shortcut");
}

#[tokio::test]
async fn pressing_return_a_hundred_times_on_a_hung_shortcut_starts_four_and_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let count = dir.path().join("count");
    let script = format!(
        "case \"$1\" in list) echo 'Hang ({ID})';; run) echo x >> {count}; sleep 600;; esac",
        count = count.display()
    );
    let cli = Arc::new(cli(dir.path(), &script));
    let catalog = Arc::new(Catalog::new(cli.clone(), Arc::new(Monotonic::default()), Arc::new(|| true)));
    catalog.refresh_if_stale().unwrap().await.unwrap();
    let shortcuts = Arc::new(Shortcuts::new(catalog, cli.clone(), Arc::new(dibs_lib::agenda::NoPromptHost)));
    let finished = Arc::new(AtomicUsize::new(0));
    let mut started = Vec::new();
    for _ in 0..100 {
        let done = finished.clone();
        let sink: dibs_lib::shortcuts::Sink = Arc::new(move |e| {
            if matches!(e, ShortcutEvent::Finished { .. }) {
                done.fetch_add(1, Ordering::SeqCst);
            }
        });
        if let Ok(run) = shortcuts.start(ShortcutRunRequest { shortcut_id: ID.into(), input: ShortcutInput::None }, sink).await {
            started.push(run.run_id);
        }
    }
    assert_eq!(started.len(), dibs_lib::shortcuts::MAX_LIVE);
    for id in &started {
        shortcuts.cancel(id).unwrap();
    }
    for _ in 0..4_000 {
        if finished.load(Ordering::SeqCst) == started.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(finished.load(Ordering::SeqCst), started.len(), "a cancelled run never said it ended");
    assert_eq!(shortcuts.live(), 0);
    let ran = std::fs::read_to_string(&count).unwrap_or_default().lines().count();
    assert!(ran <= dibs_lib::shortcuts::MAX_LIVE, "{ran} processes for {} runs", started.len());
}

#[tokio::test]
async fn a_cancelled_field_run_is_reported_as_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let script = format!("case \"$1\" in list) echo 'Wait ({ID})';; run) sleep 600;; esac");
    let cli = Arc::new(cli(dir.path(), &script));
    let catalog = Arc::new(Catalog::new(cli.clone(), Arc::new(Monotonic::default()), Arc::new(|| true)));
    catalog.refresh_if_stale().unwrap().await.unwrap();
    let shortcuts = Arc::new(Shortcuts::new(catalog, cli.clone(), Arc::new(dibs_lib::agenda::NoPromptHost)));
    let state = Arc::new(std::sync::Mutex::new(None));
    let seen = state.clone();
    let sink: dibs_lib::shortcuts::Sink = Arc::new(move |e| {
        let ShortcutEvent::Finished { outcome } = e;
        *seen.lock().unwrap() = Some(outcome.state);
    });
    let run = shortcuts.start(ShortcutRunRequest { shortcut_id: ID.into(), input: ShortcutInput::None }, sink).await.unwrap();
    shortcuts.cancel(&run.run_id).unwrap();
    for _ in 0..4_000 {
        if state.lock().unwrap().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(*state.lock().unwrap(), Some(ShortcutRunState::Stopped));
}

#[tokio::test]
async fn quitting_kills_every_running_shortcut_and_leaves_no_input_behind() {
    // `on_exit` calls this with the runtime on its way out: nothing async gets to run after it, so
    // the processes have to be gone, and the input with them, when it returns.
    let dir = tempfile::tempdir().unwrap();
    let pids = dir.path().join("pids");
    // ⌃C and SIGTERM ignored — kept through the `exec` — so only the SIGKILL `kill_all_now` sends
    // ends it: a ⌃C escalating on the runtime's timers, as a cancel does, is not what is measured.
    let script = format!(
        "case \"$1\" in list) echo 'Wait ({ID})';; run) trap '' INT TERM; echo $$ >> {pids}; exec sleep 600;; esac",
        pids = pids.display()
    );
    let cli = Arc::new(cli(dir.path(), &script));
    let scratch = cli.scratch_root.clone();
    let catalog = Arc::new(Catalog::new(cli.clone(), Arc::new(Monotonic::default()), Arc::new(|| true)));
    catalog.refresh_if_stale().unwrap().await.unwrap();
    let shortcuts = Arc::new(Shortcuts::new(catalog, cli.clone(), Arc::new(dibs_lib::agenda::NoPromptHost)));
    let sink: dibs_lib::shortcuts::Sink = Arc::new(|_| {});
    for text in ["the first clip's whole text", "the second's"] {
        let input = ShortcutInput::Text { text: text.into() };
        shortcuts.start(ShortcutRunRequest { shortcut_id: ID.into(), input }, sink.clone()).await.unwrap();
    }
    let mut started = Vec::new();
    for _ in 0..12_000 {
        started = std::fs::read_to_string(&pids).unwrap_or_default().lines().filter_map(|l| l.trim().parse::<i32>().ok()).collect();
        if started.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(started.len(), 2, "both runs did not start");
    assert!(!empty(&scratch), "the runs' input was not where the test looks");
    shortcuts.kill_all_now();
    // Dead — a zombie at most, which the process that started it reaps, or launchd once Dibs has
    // exited — with nothing of the runtime's run after `kill_all_now`: the wait is a blocking sleep
    // on this current-thread runtime, so no task gets to escalate anything, and whatever ends them
    // is what `kill_all_now` already sent. Not asserted at the very instant it returns: a SIGKILLed
    // process dies once the kernel next schedules it, and under the whole suite's load in the
    // container release gate (2026-12-07) `ps` ran first. It passed alone every time.
    for pid in &started {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while running(*pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!running(*pid), "a shortcut outlived Dibs quitting");
    }
    assert!(empty(&scratch), "a run's input outlived Dibs: {:?}", std::fs::read_dir(&scratch).unwrap().collect::<Vec<_>>());
    // And nothing starts after it.
    assert!(shortcuts.start(ShortcutRunRequest { shortcut_id: ID.into(), input: ShortcutInput::None }, sink).await.is_err());
}

#[tokio::test]
async fn a_launch_sweeps_the_input_a_crash_left_and_spares_a_live_runs() {
    let dir = tempfile::tempdir().unwrap();
    let cli = Arc::new(cli(dir.path(), "exit 0"));
    let scratch = cli.scratch_root.clone();
    // A crash's leftover, and a live run's folder from another copy of Dibs, still locked.
    let left = scratch.join(format!("dibs-shortcut-{}", "0123456789abcdef0123456789abcdef"));
    std::fs::create_dir(&left).unwrap();
    std::fs::write(left.join("input.txt"), "a clip's whole text").unwrap();
    let live = dibs_lib::shortcuts::run::Scratch::new(&scratch).unwrap();
    live.write_input("still being read").unwrap();
    let catalog = Arc::new(Catalog::new(cli.clone(), Arc::new(Monotonic::default()), Arc::new(|| true)));
    let _shortcuts = Shortcuts::new(catalog, cli.clone(), Arc::new(dibs_lib::agenda::NoPromptHost));
    assert!(!left.exists(), "a crash's input outlived the next launch");
    assert!(live.dir().join("input.txt").exists(), "the launch took a live run's input");
}

/// A clock the test moves.
#[derive(Default)]
struct Ticks(std::sync::Mutex<Duration>);

impl Ticks {
    fn advance(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }
}

impl dibs_lib::shortcuts::catalog::Ticks for Ticks {
    fn now(&self) -> Duration {
        *self.0.lock().unwrap()
    }
}

// ─── The real tool, on a Mac, on purpose ────────────────────────────────────────────────────────
//
// `#[ignore]`d: they need this Mac's own `/usr/bin/shortcuts` and its library, and the last one puts
// a shortcut's question on the screen. Run with `cargo test --test chaos_shortcuts -- --ignored
// --nocapture`; each prints what it saw, for the stream's evidence.

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "this Mac's own /usr/bin/shortcuts; run on purpose with --ignored"]
async fn the_real_tool_lists_this_macs_library_by_identifier() {
    let listing = Cli::system().list().await.expect("the real tool did not list");
    for shortcut in &listing.shortcuts {
        println!("listed: {} ({})", shortcut.name, shortcut.id);
    }
    println!("listed {} shortcut(s), {} line(s) unread", listing.shortcuts.len(), listing.unread);
    assert_eq!(listing.unread, 0, "a line of the real listing was not read");
    assert!(listing.shortcuts.iter().all(|s| dibs_lib::shortcuts::list::is_identifier(&s.id)));
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "this Mac's own /usr/bin/shortcuts; run on purpose with --ignored"]
async fn the_real_tool_says_why_when_an_identifier_is_not_in_the_library() {
    let ran = Cli::system().run("00000000-0000-4000-8000-000000000000", Some("input"), Control::new(), None).await.expect("the real tool did not start");
    println!("exit {:?}, error {:?}, output {:?}", ran.exit.code, ran.error, ran.text);
    assert_eq!(ran.exit.code, Some(1));
    assert!(ran.error.contains("find shortcut"), "{:?}", ran.error);
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "runs a real shortcut named by DIBS_REAL_SHORTCUT_ID; it may ask a question on screen"]
async fn a_real_shortcut_runs_with_no_deadline_and_a_cancel_stops_it() {
    let Ok(id) = std::env::var("DIBS_REAL_SHORTCUT_ID") else {
        println!("DIBS_REAL_SHORTCUT_ID is not set; nothing run");
        return;
    };
    let wait_ms: u64 = std::env::var("DIBS_REAL_SHORTCUT_WAIT_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(4_000);
    let control = Control::new();
    let stopper = control.clone();
    let run = tokio::spawn(async move { Cli::system().run(&id, Some("hello from Dibs"), stopper, None).await });
    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
    if run.is_finished() {
        let ran = run.await.unwrap().unwrap();
        println!("finished by itself: exit {:?}, output {:?}, error {:?}, {} bytes", ran.exit.code, ran.text, ran.error, ran.total);
        return;
    }
    control.kill();
    let ran = run.await.unwrap().unwrap();
    println!("cancelled: exit {:?} signal {:?} killed {} timed_out {} after {} ms", ran.exit.code, ran.exit.signal, ran.exit.killed, ran.exit.timed_out, ran.exit.ms);
    assert!(ran.exit.killed && !ran.exit.timed_out);
}
