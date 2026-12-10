//! The runner: one process group, streamed, bounded, killable, and always reaped.
//!
//! Generic on purpose. `!cmd` is its first caller and the login-environment capture its second;
//! a later "script commands" feature runs saved scripts through the same [`run`] — a [`RunSpec`]
//! names the program (a shell string or an argv), the folder, the stdin, the exact environment and
//! the timeout (or none), and the caller gets [`Event`]s and a [`RunResult`]. Nothing here knows
//! about history, settings or the UI.
//!
//! ## The rules it keeps (safety rule 10)
//!
//! - **Its own process group** (`process_group(0)`), so a kill reaches the whole pipeline:
//!   `sleep 100 | cat` is three processes, and signalling only the shell would leave two.
//! - **⌃C escalates**: SIGINT to the group; SIGTERM two seconds later; SIGKILL three after that.
//!   A timeout does the same. A run may have none (`RunSpec::timeout` is `None`) — an Apple
//!   Shortcut waiting on a dialog waits as long as the person does — and then ⌃C, or the run
//!   being dropped, is the only stop.
//! - **Always drained.** Both pipes are read to the end whether or not anyone is looking, because
//!   a child blocked writing to a full pipe never exits. What is kept is bounded ([`HeadTail`]);
//!   what is read is not.
//! - **Always reaped.** `child.wait()` reaps the shell; its children die with the group and are
//!   reaped by launchd. A run that is dropped mid-way — the app quitting, a task aborted — kills
//!   the group in [`GroupGuard`]'s `Drop` and the child in `kill_on_drop`. Raycast's shell
//!   extension was reported leaving 9,994 zombies; `tests::a_killed_pipeline_leaves_no_process_behind`
//!   is the claim this one does not.
//! - **Leftovers are cleaned up.** A shell that exits while something it started in the
//!   background still holds the pipes (`sleep 30 & echo done`) would otherwise keep the run open
//!   forever; after a short grace the group gets SIGTERM, then SIGKILL.
//! - **The environment is exactly the spec's** (`env_clear` first), so nothing of Dibs's own
//!   process reaches a child.
//!
//! ## What the UI is sent
//!
//! [`Event::Output`] batches every ~16 ms, the first [`LIVE_HEAD`] bytes of each stream in full.
//! Past that the live view gets [`Event::Tail`] — the last [`LIVE_TAIL`] bytes — four times a
//! second, so a `yes` cannot flood the IPC channel; the [`RunResult`] still holds the head and
//! tail the spec asked for, which is what "Show all" reads.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, Notify};
use ts_rs::TS;

use super::output::{AnsiStripper, HeadTail, Utf8Carry};

/// Bytes of each stream sent to the live view in full.
pub const LIVE_HEAD: usize = 128 * 1024;
/// Bytes of each stream's end sent to the live view once the head is spent.
pub const LIVE_TAIL: usize = 16 * 1024;
/// How often output is sent to the UI.
pub const BATCH: Duration = Duration::from_millis(16);
/// How often the live tail is refreshed once the head is spent.
pub const TAIL_EVERY: Duration = Duration::from_millis(250);
/// SIGINT, then SIGTERM after this.
pub const INT_TO_TERM: Duration = Duration::from_secs(2);
/// SIGTERM, then SIGKILL after this.
pub const TERM_TO_KILL: Duration = Duration::from_secs(3);
/// How often a run whose shell has exited checks whether its process group is still alive.
pub const GROUP_POLL: Duration = Duration::from_millis(250);
/// How long the pipes may stay open once the group is empty — held by something that left it.
pub const ESCAPED_GRACE: Duration = Duration::from_secs(2);

/// What to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Program {
    /// `shell -c script dibs args…`, or `shell -i -c …` to load aliases from the rc files. The
    /// args are the script's `$1`, `$2`…: text that is data, never parsed as shell syntax — how a
    /// saved command's `{clipboard}` reaches it.
    Shell { shell: PathBuf, script: String, interactive: bool, args: Vec<String> },
    /// An exact argv, no shell in between.
    Argv(Vec<OsString>),
}

/// What the child reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stdin {
    /// `/dev/null` — the default, and what makes a prompt fail rather than wait (safety rule 5).
    Null,
    /// These bytes, then end of file.
    Bytes(Vec<u8>),
}

/// One run, fully specified.
#[derive(Debug, Clone)]
pub struct RunSpec {
    pub program: Program,
    pub cwd: PathBuf,
    pub stdin: Stdin,
    /// The child's whole environment: it is cleared and given exactly this.
    pub env: Vec<(OsString, OsString)>,
    /// How long the run may take before it is stopped the way ⌃C stops it, with `timed_out` set.
    /// `None` is no deadline: only ⌃C or dropping the run stops it. An Apple Shortcut can wait on
    /// a dialog for as long as the person takes to answer it, and a timer that fired first would
    /// cancel a run doing exactly what it should — so the person is the stop, not a clock.
    pub timeout: Option<Duration>,
    /// Bytes kept from the start of each stream.
    pub head_cap: usize,
    /// Bytes kept from the end of each stream.
    pub tail_cap: usize,
    /// Remove escape sequences and control characters — on for anything a person reads; off for a
    /// caller that parses the bytes (the environment capture's `env -0` is NUL-separated).
    pub strip: bool,
    /// A background job the shell leaves behind stays part of the run (a user's `cmd &`). Off for
    /// Dibs's own helpers — the environment capture, Spotlight — whose leftovers are stopped as
    /// soon as the shell exits, so an rc file that starts a daemon cannot hold the capture open.
    pub keep_background: bool,
}

/// Which pipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShellStream {
    Stdout,
    Stderr,
}

/// How a run ended. Crosses IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShellExit {
    /// The exit status, when it exited rather than being killed by a signal.
    pub code: Option<i32>,
    /// The signal that ended it.
    pub signal: Option<i32>,
    /// Wall time, milliseconds.
    #[ts(type = "number")]
    pub ms: u64,
    /// The timeout ended it.
    pub timed_out: bool,
    /// ⌃C (or Dibs quitting) ended it.
    pub killed: bool,
}

impl ShellExit {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// `0`, `3`, `SIGINT`, for a log line or an error.
    pub fn describe(&self) -> String {
        match (self.code, self.signal) {
            (Some(code), _) => format!("with status {code}"),
            (None, Some(sig)) => format!("on signal {sig}"),
            (None, None) => "without a status".to_owned(),
        }
    }
}

/// What a run tells its caller as it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Started { pid: u32 },
    /// The shell exited but its process group lives on — a background job. The run is still
    /// running until the group ends; ⌃C, the timeout and quitting stop it.
    LeaderExited { code: Option<i32>, signal: Option<i32> },
    /// Text in order, ANSI escapes removed.
    Output { stream: ShellStream, text: String },
    /// The live head is spent: here is the stream's latest end, replacing the last tail sent.
    Tail { stream: ShellStream, text: String, total: u64 },
    Exit(ShellExit),
}

/// How a caller stops a run or lets it run longer. Shared: the IPC layer holds one per live run.
#[derive(Debug, Default)]
pub struct Control {
    kill_requested: AtomicBool,
    kill: Notify,
    extend: Notify,
}

impl Control {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Stop the run: SIGINT to its group now, escalating ([`INT_TO_TERM`], [`TERM_TO_KILL`]).
    pub fn kill(&self) {
        self.kill_requested.store(true, Ordering::SeqCst);
        self.kill.notify_one();
    }

    pub fn kill_requested(&self) -> bool {
        self.kill_requested.load(Ordering::SeqCst)
    }

    /// "Keep running": the deadline moves one more timeout past now. A run with no timeout has no
    /// deadline to move, and this does nothing to it.
    pub fn keep_running(&self) {
        self.extend.notify_one();
    }
}

/// What a finished run produced.
#[derive(Debug, Clone)]
pub struct RunResult {
    pub pid: u32,
    pub exit: ShellExit,
    /// Escapes removed.
    pub stdout: HeadTail,
    pub stderr: HeadTail,
}

impl RunResult {
    /// What stdout kept, as bytes — exactly the bytes when nothing was omitted.
    pub fn stdout_bytes(&self) -> Vec<u8> {
        self.stdout.bytes()
    }
}

/// One stream's state in the run loop.
struct StreamState {
    which: ShellStream,
    kept: HeadTail,
    strip: Option<AnsiStripper>,
    utf8: Utf8Carry,
    live_sent: usize,
    pending: String,
    tail_dirty: bool,
}

impl StreamState {
    fn new(which: ShellStream, head: usize, tail: usize, strip: bool) -> Self {
        Self {
            which,
            kept: HeadTail::new(head, tail),
            strip: strip.then(AnsiStripper::default),
            utf8: Utf8Carry::default(),
            live_sent: 0,
            pending: String::new(),
            tail_dirty: false,
        }
    }

    fn take(&mut self, bytes: &[u8]) {
        let clean = match self.strip.as_mut() {
            Some(stripper) => stripper.feed(bytes),
            None => bytes.to_vec(),
        };
        self.kept.push(&clean);
        if self.live_sent < LIVE_HEAD {
            let n = clean.len().min(LIVE_HEAD - self.live_sent);
            self.live_sent += n;
            self.pending.push_str(&self.utf8.decode(&clean[..n]));
            if n < clean.len() {
                self.tail_dirty = true;
            }
        } else if !clean.is_empty() {
            self.tail_dirty = true;
        }
    }

    fn flush(&mut self, emit: &mut impl FnMut(Event)) {
        if !self.pending.is_empty() {
            emit(Event::Output { stream: self.which, text: std::mem::take(&mut self.pending) });
        }
    }

    fn flush_tail(&mut self, emit: &mut impl FnMut(Event)) {
        if self.tail_dirty {
            self.tail_dirty = false;
            emit(Event::Tail { stream: self.which, text: self.kept.last(LIVE_TAIL), total: self.kept.total() });
        }
    }

    fn finish(&mut self, emit: &mut impl FnMut(Event)) {
        if self.live_sent < LIVE_HEAD {
            let rest = self.utf8.finish();
            self.pending.push_str(&rest);
        }
        self.flush(emit);
        if self.live_sent >= LIVE_HEAD && self.kept.total() > LIVE_HEAD as u64 {
            self.tail_dirty = true;
        }
        self.flush_tail(emit);
    }
}

/// Kills the process group when a run is dropped before it has finished with it.
///
/// Armed only while the group provably still exists — the leader not yet reaped, or something
/// still holding its pipes — because a process group id is a pid, and once every member is gone
/// the number can be given to an unrelated process.
struct GroupGuard {
    pgid: i32,
    armed: bool,
}

impl GroupGuard {
    fn signal(&self, sig: i32) {
        if self.armed && self.pgid > 0 {
            // SAFETY: `killpg` takes plain integers; a group that has gone answers ESRCH.
            unsafe {
                libc::killpg(self.pgid, sig);
            }
        }
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        self.signal(libc::SIGKILL);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stopping {
    No,
    Interrupted(Instant),
    Terminated(Instant),
    Killed,
}

/// Run `spec`, calling `emit` with each [`Event`] as it happens, and return what it produced.
///
/// `Err` only when the process could not be started — a missing program, a folder that is not
/// there. Everything after that, a timeout and a kill included, is an `Ok` whose [`ShellExit`]
/// says how it ended.
pub async fn run(spec: RunSpec, control: Arc<Control>, mut emit: impl FnMut(Event) + Send) -> std::io::Result<RunResult> {
    let mut cmd = match &spec.program {
        Program::Shell { shell, script, interactive, args } => {
            let mut cmd = tokio::process::Command::new(shell);
            if *interactive {
                cmd.arg("-i");
            }
            cmd.arg("-c").arg(script);
            if !args.is_empty() {
                // `$0`, then the positional arguments.
                cmd.arg("dibs").args(args);
            }
            cmd
        }
        Program::Argv(argv) => {
            let Some((program, args)) = argv.split_first() else {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "nothing to run"));
            };
            let mut cmd = tokio::process::Command::new(program);
            cmd.args(args);
            cmd
        }
    };
    cmd.env_clear()
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .current_dir(&spec.cwd)
        .stdin(match spec.stdin {
            Stdin::Null => Stdio::null(),
            Stdin::Bytes(_) => Stdio::piped(),
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);

    let started = Instant::now();
    let mut child = cmd.spawn()?;
    let pid = child.id().unwrap_or(0);
    let mut group = GroupGuard { pgid: i32::try_from(pid).unwrap_or(0), armed: true };
    emit(Event::Started { pid });

    if let (Stdin::Bytes(bytes), Some(mut writer)) = (spec.stdin, child.stdin.take()) {
        // Its own task: a child that never reads its stdin must not stop the output being read.
        // A child that exits first closes the pipe; the write's EPIPE is ordinary.
        tokio::spawn(async move {
            let _ = writer.write_all(&bytes).await;
            let _ = writer.shutdown().await;
        });
    }

    let (tx, mut rx) = mpsc::channel::<(ShellStream, Vec<u8>)>(64);
    let mut readers = Vec::new();
    if let Some(out) = child.stdout.take() {
        readers.push(tokio::spawn(read_all(out, ShellStream::Stdout, tx.clone())));
    }
    if let Some(err) = child.stderr.take() {
        readers.push(tokio::spawn(read_all(err, ShellStream::Stderr, tx.clone())));
    }
    drop(tx);

    let mut out = StreamState::new(ShellStream::Stdout, spec.head_cap, spec.tail_cap, spec.strip);
    let mut err = StreamState::new(ShellStream::Stderr, spec.head_cap, spec.tail_cap, spec.strip);
    // When the next batch goes out — only while there is something to send, so an idle run (a
    // `sleep`, a quiet build) does not wake sixty times a second for an hour.
    let mut flush_at: Option<Instant> = None;
    let mut last_tail = Instant::now();
    // ⌃C reached the group — not merely asked for after the run had already ended.
    let mut user_killed = false;
    // `None` when the spec has no timeout: the arm that would fire on it never does, and "keep
    // running" has nothing to move. Not `now + Duration::MAX` as a stand-in for never: that
    // overflows `Instant` and panics, and a far-future deadline would be a lie besides.
    let mut deadline = spec.timeout.map(|timeout| Instant::now() + timeout);
    let mut stopping = Stopping::No;
    let mut timed_out = false;
    let mut status: Option<std::process::ExitStatus> = None;
    let mut pipes_open = true;
    // After the leader exits, whether anything is left in its group: a background job (`&`) is
    // part of the run until it ends, is stopped by ⌃C or the timeout, and is killed on quit.
    let mut group_alive = true;
    // The group is empty but something outside it (it called `setsid`) still holds the pipes.
    let mut escaped_since: Option<Instant> = None;

    loop {
        let leader_alive = status.is_none();
        // The run lives while the leader does, while its group does, and while its pipes are open.
        if !leader_alive && !pipes_open && !group_alive {
            break;
        }
        let tracking = !leader_alive && group_alive;
        let escalate_at = match stopping {
            Stopping::Interrupted(at) if leader_alive || tracking => Some(at + INT_TO_TERM),
            Stopping::Terminated(at) if leader_alive || tracking => Some(at + TERM_TO_KILL),
            _ => None,
        };
        // Once the leader is reaped, the group is checked four times a second.
        let poll_at = (!leader_alive && (group_alive || pipes_open)).then(|| Instant::now() + GROUP_POLL);
        let wake = [escalate_at, poll_at].into_iter().flatten().min();

        tokio::select! {
            biased;
            got = rx.recv(), if pipes_open => match got {
                Some((ShellStream::Stdout, bytes)) => {
                    out.take(&bytes);
                    flush_at = sooner(flush_at, next_flush(&out, &err, last_tail));
                }
                Some((ShellStream::Stderr, bytes)) => {
                    err.take(&bytes);
                    flush_at = sooner(flush_at, next_flush(&out, &err, last_tail));
                }
                None => pipes_open = false,
            },
            exit = child.wait(), if leader_alive => {
                match exit {
                    Ok(s) => status = Some(s),
                    // Waiting itself failed — nothing left to wait on. Treat it as gone.
                    Err(e) => {
                        tracing::warn!("shell: waiting on pid {pid} failed: {e}");
                        status = Some(std::os::unix::process::ExitStatusExt::from_raw(0));
                    }
                }
                group_alive = group_exists(group.pgid);
                if group_alive && !spec.keep_background && stopping == Stopping::No {
                    group.signal(libc::SIGTERM);
                    stopping = Stopping::Terminated(Instant::now());
                } else if group_alive || pipes_open {
                    if let Some(s) = status {
                        emit(Event::LeaderExited {
                            code: s.code(),
                            signal: std::os::unix::process::ExitStatusExt::signal(&s),
                        });
                    }
                }
            },
            _ = control.kill.notified(), if stopping == Stopping::No && (leader_alive || group_alive) => {
                group.signal(libc::SIGINT);
                user_killed = true;
                stopping = Stopping::Interrupted(Instant::now());
            },
            _ = control.extend.notified() => {
                if let (Some(at), Some(timeout)) = (deadline, spec.timeout) {
                    deadline = Some(at.max(Instant::now()) + timeout);
                }
            },
            _ = sleep_until_std(deadline), if deadline.is_some() && stopping == Stopping::No && (leader_alive || group_alive) => {
                timed_out = true;
                group.signal(libc::SIGINT);
                stopping = Stopping::Interrupted(Instant::now());
            },
            _ = sleep_until_std(wake), if wake.is_some() => {
                let now = Instant::now();
                if !leader_alive {
                    group_alive = group_exists(group.pgid);
                    if !group_alive {
                        // Every member is gone, so the number may be reused: never signal it again.
                        group.armed = false;
                        if pipes_open {
                            // Something that left the group holds the pipes; stop reading after a
                            // moment rather than wait on a process that is not ours.
                            let since = *escaped_since.get_or_insert(now);
                            if now >= since + ESCAPED_GRACE {
                                tracing::warn!("shell: pid {pid}'s pipes stayed open after its group had ended");
                                while let Ok((which, bytes)) = rx.try_recv() {
                                    match which {
                                        ShellStream::Stdout => out.take(&bytes),
                                        ShellStream::Stderr => err.take(&bytes),
                                    }
                                }
                                pipes_open = false;
                            }
                        }
                    }
                }
                if leader_alive || group_alive {
                    match stopping {
                        Stopping::Interrupted(at) if now >= at + INT_TO_TERM => {
                            group.signal(libc::SIGTERM);
                            stopping = Stopping::Terminated(now);
                        }
                        Stopping::Terminated(at) if now >= at + TERM_TO_KILL => {
                            group.signal(libc::SIGKILL);
                            stopping = Stopping::Killed;
                        }
                        _ => {}
                    }
                }
            },
            _ = sleep_until_std(flush_at), if flush_at.is_some() => {
                out.flush(&mut emit);
                err.flush(&mut emit);
                if last_tail.elapsed() >= TAIL_EVERY {
                    out.flush_tail(&mut emit);
                    err.flush_tail(&mut emit);
                    last_tail = Instant::now();
                }
                flush_at = next_flush(&out, &err, last_tail);
            },
        }
        // A kill requested before this run's loop first polled the notification is still a kill.
        if stopping == Stopping::No && (status.is_none() || group_alive) && control.kill_requested() {
            group.signal(libc::SIGINT);
            user_killed = true;
            stopping = Stopping::Interrupted(Instant::now());
        }
    }
    // The leader is reaped, its group is empty and nothing holds the pipes: the number may be
    // reused from here on.
    group.armed = false;
    for reader in readers {
        reader.abort();
    }
    out.finish(&mut emit);
    err.finish(&mut emit);

    let status = status.unwrap_or_else(|| std::os::unix::process::ExitStatusExt::from_raw(0));
    let exit = ShellExit {
        code: status.code(),
        signal: std::os::unix::process::ExitStatusExt::signal(&status),
        ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        timed_out,
        killed: user_killed,
    };
    emit(Event::Exit(exit));
    Ok(RunResult { pid, exit, stdout: out.kept, stderr: err.kept })
}

/// Whether any process — alive or a zombie — is left in group `pgid`. `kill(2)` with signal 0
/// checks without sending; a group id stays reserved while any member exists, so the answer is
/// about this run's group and no other.
fn group_exists(pgid: i32) -> bool {
    // SAFETY: plain integers; signal 0 sends nothing.
    pgid > 0 && unsafe { libc::kill(-pgid, 0) } == 0
}

/// When the next batch is due: a batch's worth from now while text is waiting, else the next
/// tail refresh while a tail is stale, else never.
fn next_flush(out: &StreamState, err: &StreamState, last_tail: Instant) -> Option<Instant> {
    let now = Instant::now();
    if !out.pending.is_empty() || !err.pending.is_empty() {
        Some(now + BATCH)
    } else if out.tail_dirty || err.tail_dirty {
        Some((last_tail + TAIL_EVERY).max(now + BATCH))
    } else {
        None
    }
}

/// The earlier of two deadlines: new text must not wait behind a tail refresh scheduled for later.
fn sooner(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

async fn sleep_until_std(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
        None => std::future::pending().await,
    }
}

/// Read a pipe to its end, handing each read to the run loop. Stops early only when the loop has
/// gone, which closes the pipe and lets a writer see EPIPE.
async fn read_all(mut pipe: impl tokio::io::AsyncRead + Unpin, which: ShellStream, tx: mpsc::Sender<(ShellStream, Vec<u8>)>) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match pipe.read(&mut buf).await {
            Ok(0) => return,
            Ok(n) => {
                if tx.send((which, buf[..n].to_vec())).await.is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn sh(script: &str) -> RunSpec {
        RunSpec {
            program: Program::Shell { shell: PathBuf::from("/bin/sh"), script: script.into(), interactive: false, args: Vec::new() },
            cwd: std::env::temp_dir(),
            stdin: Stdin::Null,
            env: vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin:/usr/sbin:/sbin"))],
            timeout: Some(Duration::from_secs(20)),
            head_cap: 1024 * 1024,
            tail_cap: 1024 * 1024,
            strip: true,
            keep_background: true,
        }
    }

    async fn collect(spec: RunSpec, control: Arc<Control>) -> (Vec<Event>, RunResult) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let result = run(spec, control, move |e| sink.lock().unwrap().push(e)).await.expect("the run started");
        let events = events.lock().unwrap().clone();
        (events, result)
    }

    fn stdout_of(events: &[Event]) -> String {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Output { stream: ShellStream::Stdout, text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Whether any process is left in group `pgid` — alive or a zombie, since `kill(2)` reaches both.
    fn group_exists(pgid: u32) -> bool {
        // SAFETY: signal 0 checks for existence and sends nothing.
        unsafe { libc::kill(-(pgid as i32), 0) == 0 }
    }

    async fn wait_for_group_to_go(pgid: u32) -> bool {
        for _ in 0..60 {
            if !group_exists(pgid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn output_arrives_in_order_between_started_and_exit() {
        let (events, result) = collect(sh("for i in 1 2 3 4 5; do echo line $i; done"), Control::new()).await;
        assert!(matches!(events.first(), Some(Event::Started { .. })), "{events:?}");
        assert!(matches!(events.last(), Some(Event::Exit(_))), "{events:?}");
        assert_eq!(stdout_of(&events), "line 1\nline 2\nline 3\nline 4\nline 5\n");
        assert_eq!(result.stdout.text(), "line 1\nline 2\nline 3\nline 4\nline 5\n");
        assert!(result.exit.success());
    }

    #[tokio::test]
    async fn arguments_reach_the_script_as_data_and_are_never_parsed() {
        let mut spec = sh(r#"printf '%s|' "$1" "$2"; echo "$#""#);
        let Program::Shell { args, .. } = &mut spec.program else { unreachable!() };
        *args = vec!["it's $(echo pwned) `id`".into(), "a\nb; echo injected".into()];
        let (_, result) = collect(spec, Control::new()).await;
        assert_eq!(result.stdout.text(), "it's $(echo pwned) `id`|a\nb; echo injected|2\n");
    }

    #[tokio::test]
    async fn stdout_and_stderr_are_kept_apart_and_each_in_order() {
        let (_, result) = collect(sh("echo a; echo x >&2; echo b; echo y >&2"), Control::new()).await;
        assert_eq!(result.stdout.text(), "a\nb\n");
        assert_eq!(result.stderr.text(), "x\ny\n");
    }

    #[tokio::test]
    async fn exit_codes_and_signals_are_reported_as_they_happened() {
        let (_, three) = collect(sh("exit 3"), Control::new()).await;
        assert_eq!(three.exit.code, Some(3));
        assert!(!three.exit.success());
        let (_, signalled) = collect(sh("kill -TERM $$"), Control::new()).await;
        assert_eq!(signalled.exit.code, None);
        assert_eq!(signalled.exit.signal, Some(libc::SIGTERM));
    }

    #[tokio::test]
    async fn a_killed_pipeline_leaves_no_process_behind() {
        // The regression this runner exists to prevent: a ⌃C that signalled the shell alone left
        // `sleep` and `cat` running, reparented to launchd. Group gone means no live process *and*
        // no zombie: kill(2) finds both.
        let control = Control::new();
        let pid = Arc::new(Mutex::new(0u32));
        let seen = pid.clone();
        let killer = control.clone();
        let task = tokio::spawn(async move {
            run(sh("sleep 100 | cat"), killer, move |e| {
                if let Event::Started { pid } = e {
                    *seen.lock().unwrap() = pid;
                }
            })
            .await
            .unwrap()
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let pgid = *pid.lock().unwrap();
        assert!(pgid > 0);
        assert!(group_exists(pgid), "the pipeline was not running to be killed");
        control.kill();
        let result = tokio::time::timeout(Duration::from_secs(10), task).await.expect("the kill finished").unwrap();
        assert!(result.exit.killed);
        assert!(result.exit.ms < 6_000, "{}", result.exit.ms);
        assert!(wait_for_group_to_go(pgid).await, "a process of the killed group was left behind");
    }

    #[tokio::test]
    async fn a_quiet_run_still_ends_and_its_late_output_still_arrives() {
        // Batches are scheduled only when there is text; the first text after a long silence
        // must still go out.
        let (events, _) = collect(sh("sleep 0.3; echo late"), Control::new()).await;
        assert_eq!(stdout_of(&events), "late\n");
    }

    #[tokio::test]
    async fn a_group_that_ignores_sigint_is_escalated_to_sigterm() {
        let control = Control::new();
        let killer = control.clone();
        let task = tokio::spawn(async move { run(sh("trap '' INT; sleep 100"), killer, |_| {}).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(300)).await;
        control.kill();
        let result = tokio::time::timeout(Duration::from_secs(10), task).await.expect("escalated").unwrap();
        assert!(result.exit.killed);
        assert!(result.exit.ms >= INT_TO_TERM.as_millis() as u64, "{}", result.exit.ms);
    }

    #[tokio::test]
    async fn the_timeout_stops_a_run_and_says_so() {
        let mut spec = sh("sleep 30");
        spec.timeout = Some(Duration::from_millis(300));
        let (_, result) = collect(spec, Control::new()).await;
        assert!(result.exit.timed_out);
        assert!(!result.exit.killed, "a timeout is not the user's ⌃C");
        assert!(result.exit.ms < 5_000, "{}", result.exit.ms);
    }

    #[tokio::test]
    async fn keep_running_moves_the_deadline_past_now() {
        // A 1 s timeout, extended once at 0.2 s to 2 s, against a 1.3 s command. The first
        // version (0.5 s, 0.8 s, deadline 1 s) left 0.2 s for the shell to start, and on a Mac's
        // efficiency cores under background QoS the run took 1,008 ms and timed out.
        let mut spec = sh("sleep 1.3; echo finished");
        spec.timeout = Some(Duration::from_millis(1_000));
        let control = Control::new();
        let extender = control.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            extender.keep_running();
        });
        let (_, result) = collect(spec, control).await;
        assert!(!result.exit.timed_out, "{:?}", result.exit);
        assert_eq!(result.stdout.text(), "finished\n");
    }

    #[tokio::test]
    async fn a_run_with_no_deadline_is_never_timed_out_and_is_still_cancellable() {
        // A Shortcut waiting on a dialog waits as long as the person does, so its run has no
        // deadline. `sleep 30` outlives the 300 ms `the_timeout_stops_a_run_and_says_so` allows;
        // "keep running" has no deadline to move and must not invent one (a zero one would stop the
        // run, a panic would end the task); ⌃C is still the stop, and takes the group with it.
        let mut spec = sh("sleep 30");
        spec.timeout = None;
        let control = Control::new();
        let pid = Arc::new(Mutex::new(0u32));
        let seen = pid.clone();
        let runner = control.clone();
        let task = tokio::spawn(async move {
            run(spec, runner, move |e| {
                if let Event::Started { pid } = e {
                    *seen.lock().unwrap() = pid;
                }
            })
            .await
            .unwrap()
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        control.keep_running();
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(!task.is_finished(), "a run with no deadline ended without being stopped");
        let pgid = *pid.lock().unwrap();
        assert!(pgid > 0 && group_exists(pgid), "the sleep was not running to be cancelled");
        control.kill();
        let result = tokio::time::timeout(Duration::from_secs(10), task).await.expect("the kill finished").unwrap();
        assert!(result.exit.killed, "{:?}", result.exit);
        assert!(!result.exit.timed_out, "no deadline, so nothing to time out: {:?}", result.exit);
        assert!(wait_for_group_to_go(pgid).await, "a process of the cancelled run was left behind");
    }

    #[tokio::test]
    async fn a_run_with_no_deadline_ends_when_its_command_does() {
        // No deadline is not "never ends": the run finishes the moment its command does, with the
        // command's own status and output. The outer timeout only turns a hang into a failure.
        let mut spec = sh("echo done; exit 4");
        spec.timeout = None;
        let (_, result) = tokio::time::timeout(Duration::from_secs(10), collect(spec, Control::new()))
            .await
            .expect("the run ended with its command");
        assert_eq!(result.stdout.text(), "done\n");
        assert_eq!(result.exit.code, Some(4));
        assert!(!result.exit.timed_out && !result.exit.killed, "{:?}", result.exit);
    }

    #[tokio::test]
    async fn stdin_bytes_reach_the_child_and_then_end_of_file() {
        let mut spec = sh("cat; echo end");
        spec.stdin = Stdin::Bytes(b"piped in\nsecond\n".to_vec());
        let (_, result) = collect(spec, Control::new()).await;
        assert_eq!(result.stdout.text(), "piped in\nsecond\nend\n");
    }

    #[tokio::test]
    async fn without_stdin_a_prompt_reads_end_of_file_instead_of_waiting() {
        // Safety rule 5: stdin is /dev/null, so `read` returns at once rather than hanging.
        let (_, result) = collect(sh("read answer; echo \"got [$answer]\""), Control::new()).await;
        assert_eq!(result.stdout.text(), "got []\n");
    }

    #[tokio::test]
    async fn a_child_sees_none_of_this_processs_environment() {
        // Safety rule 7. Set here, in Dibs's own process, the way a provider key or an AWS
        // profile could be; the child's `env` must not show any of it.
        // Edition 2021, so `set_var` is safe to call; the names are unique to this test.
        std::env::set_var("DIBS_SHELL_TEST_LEAK", "leaked");
        std::env::set_var("AWS_SECRET_ACCESS_KEY_SHELL_TEST", "leaked-aws");
        let (_, result) = collect(sh("/usr/bin/env"), Control::new()).await;
        let env = result.stdout.text();
        assert!(!env.contains("leaked"), "{env}");
        assert!(!env.contains("AWS_"), "{env}");
        assert!(env.contains("PATH=/usr/bin:/bin:/usr/sbin:/sbin"), "{env}");
    }

    #[tokio::test]
    async fn a_long_stream_is_kept_as_head_and_tail_and_the_live_view_gets_tails() {
        let mut spec = sh("yes | head -c 3000000");
        spec.head_cap = 4096;
        spec.tail_cap = 4096;
        let (events, result) = collect(spec, Control::new()).await;
        assert_eq!(result.stdout.total(), 3_000_000);
        assert!(!result.stdout.is_whole());
        let live: usize = stdout_of(&events).len();
        assert_eq!(live, LIVE_HEAD, "the live view got more than its head");
        assert!(events.iter().any(|e| matches!(e, Event::Tail { stream: ShellStream::Stdout, total: 3_000_000, .. })));
    }

    #[tokio::test]
    async fn a_background_job_keeps_the_run_running_until_it_is_stopped_and_then_leaves_nothing() {
        // `sleep 30 &` outlives the shell. It is part of the run — shown as still running, said
        // to have outlived its shell — until ⌃C stops the group; nothing of it survives that.
        let control = Control::new();
        let stopper = control.clone();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let task = tokio::spawn(async move {
            run(sh("sleep 30 & echo started"), stopper, move |e| sink.lock().unwrap().push(e)).await.unwrap()
        });
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert!(!task.is_finished(), "the run ended while its background job was still running");
        assert!(events.lock().unwrap().iter().any(|e| matches!(e, Event::LeaderExited { code: Some(0), .. })));
        control.kill();
        let result = tokio::time::timeout(Duration::from_secs(10), task).await.expect("stopped").unwrap();
        assert!(result.exit.killed);
        assert_eq!(result.exit.code, Some(0), "the shell's own status is kept");
        assert!(wait_for_group_to_go(result.pid).await, "the background sleep outlived the run");
    }

    #[tokio::test]
    async fn a_background_job_that_closes_its_pipes_is_still_tracked() {
        // `nohup … >/dev/null &` leaves no pipe open, so only the group says it is there.
        let control = Control::new();
        let stopper = control.clone();
        let task = tokio::spawn(async move {
            run(sh("sleep 30 >/dev/null 2>&1 & echo started"), stopper, |_| {}).await.unwrap()
        });
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert!(!task.is_finished());
        control.kill();
        let result = tokio::time::timeout(Duration::from_secs(10), task).await.unwrap().unwrap();
        assert!(wait_for_group_to_go(result.pid).await);
    }

    #[tokio::test]
    async fn a_helper_run_stops_what_its_shell_left_behind() {
        // The environment capture must not wait ten seconds on a daemon a `.zshrc` started.
        let mut spec = sh("sleep 30 & echo env");
        spec.keep_background = false;
        let (_, result) = collect(spec, Control::new()).await;
        assert!(result.exit.ms < 5_000, "{}", result.exit.ms);
        assert!(!result.exit.killed, "stopping a helper's leftovers is not the user's ⌃C");
        assert!(wait_for_group_to_go(result.pid).await);
    }

    #[tokio::test]
    async fn the_timeout_stops_a_background_job_too() {
        let mut spec = sh("sleep 30 & echo started");
        spec.timeout = Some(Duration::from_millis(400));
        let (_, result) = collect(spec, Control::new()).await;
        assert!(result.exit.timed_out);
        assert!(wait_for_group_to_go(result.pid).await);
    }

    #[tokio::test]
    async fn colour_is_stripped_from_what_is_sent_and_kept() {
        let (events, result) = collect(sh("printf '\\033[31mred\\033[0m\\n'"), Control::new()).await;
        assert_eq!(stdout_of(&events), "red\n");
        assert_eq!(result.stdout.text(), "red\n");
    }

    #[tokio::test]
    async fn a_folder_that_is_not_there_is_an_error_before_anything_runs() {
        let mut spec = sh("echo hi");
        spec.cwd = PathBuf::from("/nonexistent/folder/for/dibs");
        assert!(run(spec, Control::new(), |_| {}).await.is_err());
    }

    #[tokio::test]
    async fn an_exact_argv_runs_without_a_shell() {
        let spec = RunSpec {
            program: Program::Argv(vec![OsString::from("/bin/echo"), OsString::from("a b;c")]),
            ..sh("")
        };
        let (_, result) = collect(spec, Control::new()).await;
        assert_eq!(result.stdout.text(), "a b;c\n", "the argument was split or interpreted");
    }

    #[tokio::test]
    async fn dropping_a_run_kills_its_group() {
        // Dibs quitting mid-run drops the future: `GroupGuard` and `kill_on_drop` take the group
        // with it.
        let pid = Arc::new(Mutex::new(0u32));
        let seen = pid.clone();
        let task = tokio::spawn(async move {
            let _ = run(sh("sleep 100 | cat"), Control::new(), move |e| {
                if let Event::Started { pid } = e {
                    *seen.lock().unwrap() = pid;
                }
            })
            .await;
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let pgid = *pid.lock().unwrap();
        assert!(group_exists(pgid));
        task.abort();
        let _ = task.await;
        assert!(wait_for_group_to_go(pgid).await, "the dropped run's group survived");
    }
}
