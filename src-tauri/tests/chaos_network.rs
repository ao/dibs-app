//! Chaos for Ask's network: a scripted HTTP server on 127.0.0.1 that misbehaves every way a
//! provider, a proxy or a broken local model server can — silent after accepting, a reset, a
//! truncated or endless body, frames that are not JSON, a redirect to itself, a 429 or a 500 with
//! a strange body, a body that trickles a byte at a time — driven through the real client
//! (`ai::transport::ReqwestTransport`) and the real OpenAI-compatible provider, as Ask uses them.
//!
//! The promise is the one Ask's surface depends on: **every turn ends** — with an answer, or with
//! an error that says what happened — within a bounded time, and the connection is let go. A turn
//! that never ends is a spinner with nothing to retry, which is the bug "seems to just blink but
//! nothing happens" was (`ai::transport`).
//!
//! The server binds 127.0.0.1 only, on a port the OS picks, and lives for one test.

mod chaos;

use dibs_lib::ai::provider::Message;
use dibs_lib::ai::service::{AiEventSink, AiService, CancelToken, Turn, TurnOutcome};
use dibs_lib::ai::transport::ReqwestTransport;
use dibs_lib::secrets::Secrets;
use dibs_lib::settings::Settings;
use serde_json::json;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The client's deadline for silence, shortened from the shipped minute so a silent socket costs
/// the test half a second. Everything else about the client is the shipped one.
const READ_TIMEOUT: Duration = Duration::from_millis(500);

/// How long any turn may take here before the test calls it hung. Generous against
/// `READ_TIMEOUT`, the one busy-retry (600 ms) and a slow builder.
const TURN_BUDGET: Duration = Duration::from_secs(15);

/// One misbehaving server, its connections counted and their ends observed.
struct Server {
    addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
    /// Connections whose peer — Dibs — has hung up, seen as a read of zero or a failed write.
    released: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

/// Serve `behaviour` to every connection, on its own thread, after reading the request.
fn serve(behaviour: impl Fn(&mut TcpStream, &Shared) + Send + Sync + 'static) -> Server {
    // Loopback only: this listener exists for one test and nothing beyond this machine — or this
    // process — has any business reaching it.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(addr.ip().is_loopback());
    let shared = Shared {
        accepted: Arc::new(AtomicUsize::new(0)),
        released: Arc::new(AtomicUsize::new(0)),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let server = Server {
        addr,
        accepted: shared.accepted.clone(),
        released: shared.released.clone(),
        stop: stop.clone(),
    };
    let behaviour = Arc::new(behaviour);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let Ok(mut stream) = stream else { continue };
            shared.accepted.fetch_add(1, Ordering::SeqCst);
            let behaviour = behaviour.clone();
            let shared = shared.clone();
            std::thread::spawn(move || {
                read_request(&mut stream);
                behaviour(&mut stream, &shared);
            });
        }
    });
    server
}

#[derive(Clone)]
struct Shared {
    accepted: Arc<AtomicUsize>,
    released: Arc<AtomicUsize>,
}

impl Shared {
    /// Write until the peer goes away or `limit` passes, and record which it was. The test's
    /// stand-in for "the request was aborted and its socket let go".
    fn write_until_released(&self, stream: &mut TcpStream, chunk: &[u8], pause: Duration, limit: Duration) {
        let started = Instant::now();
        while started.elapsed() < limit {
            if stream.write_all(chunk).and_then(|()| stream.flush()).is_err() {
                self.released.fetch_add(1, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(pause);
        }
    }

    /// Wait for the peer to hang up without sending anything — the silent server's half.
    fn wait_for_release(&self, stream: &mut TcpStream, limit: Duration) {
        let _ = stream.set_read_timeout(Some(limit));
        let mut buf = [0u8; 64];
        if matches!(stream.read(&mut buf), Ok(0) | Err(_)) {
            self.released.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Read the request line, headers and a `Content-Length` body, so the client is not reset for
/// writing into a socket nobody reads.
fn read_request(stream: &mut TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut seen = Vec::new();
    let mut byte = [0u8; 1];
    while !seen.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => seen.push(byte[0]),
            _ => return,
        }
    }
    let head = String::from_utf8_lossy(&seen).to_ascii_lowercase();
    let length: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; length];
    let _ = stream.read_exact(&mut body);
    let _ = stream.set_read_timeout(None);
}

const SSE_HEAD: &[u8] = b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\n\r\n";

fn delta(text: &str) -> Vec<u8> {
    format!("data: {}\n\n", json!({"choices": [{"delta": {"content": text}}]})).into_bytes()
}

/// A sink that records the turn's end, once.
#[derive(Default)]
struct Recorder {
    deltas: Mutex<usize>,
    finished: Mutex<Vec<TurnOutcome>>,
}

impl AiEventSink for Recorder {
    fn delta(&self, _: &str, _: &str) {
        *self.deltas.lock().unwrap() += 1;
    }
    fn finished(&self, _: &str, outcome: TurnOutcome) {
        self.finished.lock().unwrap().push(outcome);
    }
}

/// Ask, wired as the app wires it, at `server` through the OpenAI-compatible provider.
fn service(server: &Server) -> Arc<AiService> {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings::load(dir.path());
    for (key, value) in [
        ("ai.enabled", json!(true)),
        ("ai.defaultProvider", json!("compatible")),
        ("ai.compatibleBaseUrl", json!(format!("http://{}/v1", server.addr))),
        ("ai.defaultModel", json!("chaos-model")),
    ] {
        settings.set(key, value).unwrap();
    }
    std::mem::forget(dir);
    let transport = ReqwestTransport::with_timeouts(Duration::from_secs(2), READ_TIMEOUT).unwrap();
    Arc::new(AiService::with_parts(Arc::new(transport), Arc::new(Secrets::in_memory()), Arc::new(settings)))
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
}

/// Run one turn against `server`, cancelling it after `cancel_after` if given, and return how it
/// ended and how long that took. Fails the test if the turn outlives [`TURN_BUDGET`] or tells the
/// sink anything other than exactly one ending.
fn ask(server: &Server, cancel_after: Option<Duration>) -> (TurnOutcome, Duration) {
    let rt = runtime();
    let service = service(server);
    let selection = service.resolve(None, None).unwrap();
    let turn = Turn::new("chaos-conversation", &selection, vec![Message::user("hello?")]);
    let sink = Arc::new(Recorder::default());
    let cancel = CancelToken::new();
    if let Some(after) = cancel_after {
        let cancel = cancel.clone();
        rt.spawn(async move {
            tokio::time::sleep(after).await;
            cancel.cancel();
        });
    }
    let started = Instant::now();
    let outcome = rt
        .block_on(async { tokio::time::timeout(TURN_BUDGET, service.stream(turn, sink.clone(), cancel)).await })
        .unwrap_or_else(|_| panic!("the turn did not end within {TURN_BUDGET:?}"))
        .expect("the turn was refused before it was sent");
    let took = started.elapsed();
    let finished = sink.finished.lock().unwrap();
    assert_eq!(finished.len(), 1, "the sink was told {} endings", finished.len());
    assert_eq!(finished[0], outcome);
    (outcome, took)
}

/// A failure the user can read: present, short enough for the panel, and free of control bytes
/// a hostile body could have put there.
fn assert_readable_failure(outcome: &TurnOutcome, case: &str) -> String {
    let TurnOutcome::Failed { message, .. } = outcome else {
        panic!("{case}: expected a failure, got {outcome:?}");
    };
    assert!(!message.trim().is_empty(), "{case}: the failure says nothing");
    assert!(message.chars().count() <= 600, "{case}: a {}-character error: {message:?}", message.chars().count());
    assert!(!message.chars().any(|c| c.is_control() && c != '\n'), "{case}: control characters reached the panel: {message:?}");
    message.clone()
}

fn wait_released(server: &Server, n: usize, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if server.released.load(Ordering::SeqCst) >= n {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

// ── Before the answer ──────────────────────────────────────────────────────────────────────────

/// Accepted, and then nothing: the shape of the reported "blink and nothing" bug. The read
/// deadline ends it, and the socket is let go.
#[test]
fn a_server_that_accepts_and_never_answers_ends_in_an_error() {
    let server = serve(|stream, shared| shared.wait_for_release(stream, Duration::from_secs(10)));
    let (outcome, took) = ask(&server, None);
    assert_readable_failure(&outcome, "silent");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(wait_released(&server, 1, Duration::from_secs(3)), "the silent connection was never let go");
}

/// The status line and then silence, halfway through the headers.
#[test]
fn a_server_that_stalls_inside_its_headers_ends_in_an_error() {
    let server = serve(|stream, shared| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-");
        shared.wait_for_release(stream, Duration::from_secs(10));
    });
    let (outcome, _) = ask(&server, None);
    assert_readable_failure(&outcome, "stalled headers");
}

/// Reset the moment the request arrives, and closed without a word.
#[test]
fn a_connection_reset_or_closed_before_any_answer_ends_in_an_error() {
    for reset in [true, false] {
        let server = serve(move |stream, _| {
            if reset {
                // SO_LINGER 0, so the close is an RST rather than a FIN.
                let _ = socket_linger_zero(stream);
            }
            let _ = stream.shutdown(std::net::Shutdown::Both);
        });
        let (outcome, _) = ask(&server, None);
        assert_readable_failure(&outcome, if reset { "reset" } else { "closed" });
    }
}

#[cfg(unix)]
fn socket_linger_zero(stream: &TcpStream) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let linger = libc::linger { l_onoff: 1, l_linger: 0 };
    let r = unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_LINGER,
            &linger as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::linger>() as libc::socklen_t,
        )
    };
    if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// A redirect to itself. The client refuses redirects — a provider key would follow one — so this
/// is one request and a failure that names the status, never a loop.
#[test]
fn a_redirect_to_itself_is_one_request_and_an_error() {
    let server = serve(|stream, _| {
        let _ = stream.write_all(b"HTTP/1.1 302 Found\r\nlocation: /v1/chat/completions\r\nconnection: close\r\ncontent-length: 0\r\n\r\n");
    });
    let (outcome, _) = ask(&server, None);
    assert_readable_failure(&outcome, "redirect");
    assert_eq!(server.accepted.load(Ordering::SeqCst), 1, "the redirect was followed");
}

/// 429 and 500 with bodies a provider would never send — binary, a 10 MB page, HTML — are
/// retried once (`provider::is_retryable`) and end in a short, printable failure that carries
/// the status.
#[test]
fn a_busy_or_failing_server_with_a_strange_body_ends_in_a_short_readable_error() {
    let bodies: Vec<(&str, Vec<u8>)> = vec![
        ("binary", chaos::Rng::new(5).bytes(2_000)),
        ("huge", vec![b'a'; 10 * 1024 * 1024]),
        ("html", b"<html><body><h1>502 Bad Gateway</h1>\x1b[31m\x07</body></html>".to_vec()),
        ("json with no message", br#"{"error": {"code": 42}}"#.to_vec()),
    ];
    for status in [429u16, 500] {
        for (what, body) in &bodies {
            let body = body.clone();
            let server = serve(move |stream, _| {
                let head = format!("HTTP/1.1 {status} Nope\r\nconnection: close\r\ncontent-length: {}\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
            let (outcome, _) = ask(&server, None);
            let case = format!("{status} with a {what} body");
            assert_readable_failure(&outcome, &case);
            assert!(matches!(outcome, TurnOutcome::Failed { status: Some(s), .. } if s == status), "{case}: {outcome:?}");
            assert_eq!(server.accepted.load(Ordering::SeqCst), 2, "{case}: retried other than once");
        }
    }
}

/// An error body that trickles in a byte at a time, each byte inside the read deadline, never
/// finishing: the read deadline cannot end it, so something else must, or the user waits forever
/// to be told the request failed.
#[test]
fn an_error_body_that_trickles_forever_still_ends_the_turn() {
    let server = serve(|stream, shared| {
        let _ = stream.write_all(b"HTTP/1.1 500 Internal Server Error\r\nconnection: close\r\ncontent-length: 1000000\r\n\r\n");
        shared.write_until_released(stream, b"x", Duration::from_millis(100), Duration::from_secs(60));
    });
    let (outcome, took) = ask(&server, None);
    assert_readable_failure(&outcome, "trickling error body");
    assert!(took < TURN_BUDGET, "{took:?}");
}

// ── During the answer ──────────────────────────────────────────────────────────────────────────

/// Text, and then the connection dies mid-answer: the text the user has read stays, and the turn
/// says it was cut off.
#[test]
fn an_answer_cut_off_mid_stream_keeps_what_arrived_and_says_it_was_cut_off() {
    let server = serve(|stream, _| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: 100000\r\n\r\n");
        let _ = stream.write_all(&delta("the first half "));
        let _ = stream.write_all(&delta("of an answer"));
        let _ = stream.flush();
        std::thread::sleep(Duration::from_millis(50));
        let _ = socket_linger_zero(stream);
    });
    let (outcome, _) = ask(&server, None);
    let message = assert_readable_failure(&outcome, "cut off");
    assert_eq!(outcome.answer(), "the first half of an answer", "{message}");
}

/// Text, then silence with the connection held open: the read deadline ends it as a failure,
/// keeping the text.
#[test]
fn an_answer_that_stalls_mid_stream_ends_in_an_error_and_keeps_the_text() {
    let server = serve(|stream, shared| {
        let _ = stream.write_all(SSE_HEAD);
        let _ = stream.write_all(&delta("so far"));
        let _ = stream.flush();
        shared.wait_for_release(stream, Duration::from_secs(10));
    });
    let (outcome, took) = ask(&server, None);
    assert_readable_failure(&outcome, "stalled answer");
    assert_eq!(outcome.answer(), "so far");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(wait_released(&server, 1, Duration::from_secs(3)));
}

/// Frames that are not JSON, or JSON of another shape: the turn ends saying the answer could not
/// be read, rather than as an empty success.
#[test]
fn frames_that_are_not_the_providers_shape_end_in_an_error() {
    for (what, frames) in [
        ("not json", b"data: {this is not json\n\ndata: [DONE]\n\n".to_vec()),
        ("another shape", b"data: {\"unexpected\": [1, 2, 3]}\n\ndata: [DONE]\n\n".to_vec()),
        ("binary", [b"data: ".as_slice(), &chaos::Rng::new(11).bytes(300), b"\n\n"].concat()),
    ] {
        let server = serve(move |stream, _| {
            let _ = stream.write_all(SSE_HEAD);
            let _ = stream.write_all(&frames);
        });
        let (outcome, _) = ask(&server, None);
        assert_readable_failure(&outcome, what);
    }
}

/// A body that streams valid answer text and never stops — a local model caught in a repetition
/// loop with no token limit, or a hostile endpoint. Each frame is well-formed, so the per-frame
/// ceiling (`provider::MAX_FRAME_BYTES`) never fires; what must bound it is the answer itself,
/// or the turn grows in memory until Dibs — and clipboard capture with it — is killed.
#[test]
fn an_answer_that_never_stops_is_bounded_and_ends() {
    let server = serve(|stream, shared| {
        let _ = stream.write_all(SSE_HEAD);
        let frame = delta(&"loop ".repeat(2_000));
        shared.write_until_released(stream, &frame, Duration::ZERO, Duration::from_secs(60));
    });
    let (outcome, took) = ask(&server, None);
    assert_readable_failure(&outcome, "endless answer");
    assert!(outcome.answer().len() <= 64 * 1024 * 1024, "{} bytes of answer were held", outcome.answer().len());
    assert!(took < TURN_BUDGET, "{took:?}");
    assert!(wait_released(&server, 1, Duration::from_secs(3)), "the endless body's connection was not let go");
}

/// Keep-alive comments forever and no text — the shape of a provider that has queued the request
/// and never starts. Only the user can know they have waited long enough, so ⎋ must end it at
/// once, as a cancel rather than a failure, and let the connection go.
#[test]
fn a_cancel_ends_a_stream_of_keepalives_at_once_and_lets_the_connection_go() {
    let server = serve(|stream, shared| {
        let _ = stream.write_all(SSE_HEAD);
        shared.write_until_released(stream, b": keep-alive\n\n", Duration::from_millis(50), Duration::from_secs(60));
    });
    let (outcome, took) = ask(&server, Some(Duration::from_millis(400)));
    assert!(outcome.is_cancelled(), "{outcome:?}");
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert!(wait_released(&server, 1, Duration::from_secs(3)), "a cancelled request kept its connection");
}

/// A server that answers 200 with no body at all, and one that closes after the headers.
#[test]
fn an_empty_answer_ends_in_an_error_rather_than_an_empty_success() {
    for head in [
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: 0\r\n\r\n".as_slice(),
        b"HTTP/1.0 200 OK\r\ncontent-type: text/event-stream\r\n\r\n".as_slice(),
    ] {
        let server = serve(move |stream, _| {
            let _ = stream.write_all(head);
        });
        let (outcome, _) = ask(&server, None);
        assert_readable_failure(&outcome, "empty");
    }
}

// ── The model list ─────────────────────────────────────────────────────────────────────────────

/// `GET /models`, the picker's request: an enormous body, one that is not JSON, and silence must
/// each end in an error, never a hang or the whole body in memory.
#[test]
fn a_model_list_that_is_huge_garbage_or_silent_ends_in_an_error() {
    for what in ["huge", "garbage", "silent"] {
        let server = serve(move |stream, shared| match what {
            "huge" => {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"data\": [");
                shared.write_until_released(stream, &[b'1'; 64 * 1024], Duration::ZERO, Duration::from_secs(60));
            }
            "garbage" => {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 20\r\n\r\n{{{{{{{{{{{{{{{{{{{{");
            }
            _ => shared.wait_for_release(stream, Duration::from_secs(10)),
        });
        let rt = runtime();
        let service = service(&server);
        let started = Instant::now();
        let listed = rt
            .block_on(async {
                tokio::time::timeout(TURN_BUDGET, service.models(dibs_lib::ai::ProviderId::Compatible)).await
            })
            .unwrap_or_else(|_| panic!("{what}: listing models did not end"));
        assert!(listed.is_err(), "{what}: {listed:?}");
        assert!(started.elapsed() < TURN_BUDGET);
    }
}
