//! ADR-0003 T2: the loopback listener. 127.0.0.1 only, one callback, 5 minutes, other paths 404,
//! a wrong `state` 400 and wait on, nothing from the query echoed back.

use rf_engine::auth::chatgpt::{Account, Attempt, AuthError};
use rf_engine::auth::loopback::{Loopback, WaitError, MAX_REQUEST, PREFERRED_PORT, TIMEOUT};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const ISSUED: &str = "oaiapp_test1";
const CODE: &str = "c0de-SECRETCODE-123";

/// A listener on a free port, an attempt for it, and its `state` (read from the authorize URL).
fn start() -> (Loopback, Attempt, String) {
    let l = Loopback::bind_from(0).unwrap();
    let account = Account::Returning { client_id: ISSUED.into(), email: None };
    let a = Attempt::new(account, "urn:uuid:00000000-0000-4000-8000-000000000000", l.port()).unwrap();
    let url = a.authorize_url("https://auth.example.test/authorize");
    let state = url.split('&').find_map(|p| p.strip_prefix("state=")).unwrap().to_owned();
    (l, a, state)
}

fn send(port: u16, raw: &str) -> String {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    // The listener may close an oversized request before it is all written.
    let _ = s.write_all(raw.as_bytes());
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out
}

fn get(port: u16, target: &str) -> String {
    send(port, &format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"))
}

fn status(r: &str) -> &str {
    r.split("\r\n").next().unwrap_or("")
}

/// `wait` on a thread, its result taken with a deadline: a wait that never returns fails the test
/// in `deadline` instead of hanging the run (GUARD3 #131 M1).
fn within<T: Send + 'static>(deadline: Duration, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(deadline).expect("wait did not return in time")
}

fn run(l: Loopback, a: Attempt, limit: Duration) -> thread::JoinHandle<Result<String, WaitError>> {
    thread::spawn(move || l.wait(&a, limit).map(|cb| format!("{} {}", cb.code.expose(), cb.client_id)))
}

#[test]
fn binds_loopback_v4_and_the_uri_names_that_port() {
    let (l, a, _) = start();
    assert_ne!(l.port(), 0);
    assert_eq!(l.addr().ip(), Ipv4Addr::LOCALHOST);
    assert_eq!(a.redirect_uri(), format!("http://127.0.0.1:{}/auth/callback", l.port()));
    assert_eq!((PREFERRED_PORT, TIMEOUT, MAX_REQUEST), (1455, Duration::from_secs(300), 8192));
    // Nothing answers on other interfaces' wildcard or on IPv6 loopback for this port.
    assert!(TcpStream::connect(("::1", l.port())).is_err());
}

#[test]
fn a_taken_port_falls_back_to_a_free_one_and_a_free_one_is_used() {
    let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let p = held.local_addr().unwrap().port();
    let l = Loopback::bind_from(p).unwrap();
    assert_ne!(l.port(), p);
    drop((held, l));
    assert_eq!(Loopback::bind_from(p).unwrap().port(), p);
}

#[test]
fn other_paths_404_wrong_state_400_then_one_good_callback_closes_it() {
    let (l, a, state) = start();
    let port = l.port();
    let h = run(l, a, Duration::from_secs(30));
    for target in ["/", "/auth/callback/x", "/auth/callbackx?state=a"] {
        assert_eq!(status(&get(port, target)), "HTTP/1.1 404 Not Found", "{target}");
    }
    let post = send(port, &format!("POST /auth/callback?code={CODE}&state={state} HTTP/1.1\r\n\r\n"));
    assert_eq!(status(&post), "HTTP/1.1 404 Not Found");
    // Empty and a prefix of ours too: equality must check the length, not only the common bytes.
    let prefix = &state[..state.len() / 2];
    for q in [
        format!("code={CODE}"),
        format!("code={CODE}&state=nope"),
        format!("code={CODE}&state="),
        format!("code={CODE}&state={prefix}"),
        format!("code={CODE}&state={state}x"),
        format!("code={CODE}&state={state}&state={state}"),
    ] {
        let r = get(port, &format!("/auth/callback?{q}"));
        assert_eq!(status(&r), "HTTP/1.1 400 Bad Request", "{q}");
        assert!(!r.contains(CODE) && !r.contains("nope") && !r.contains(&state), "{r}");
    }
    let r = get(port, &format!("/auth/callback?code={CODE}&state={state}"));
    assert_eq!(status(&r), "HTTP/1.1 200 OK");
    assert!(r.contains("RF Code로 돌아가세요") && !r.contains(CODE) && !r.contains(&state), "{r}");
    assert_eq!(h.join().unwrap(), Ok(format!("{CODE} {ISSUED}")));
    // Once only: the listener is gone.
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
}

#[test]
fn declined_with_our_state_ends_the_attempt() {
    let (l, a, state) = start();
    let port = l.port();
    let h = run(l, a, Duration::from_secs(30));
    assert_eq!(status(&get(port, &format!("/auth/callback?error=access_denied&state={state}"))), "HTTP/1.1 200 OK");
    assert_eq!(h.join().unwrap(), Err(WaitError::Auth(AuthError::ConsentDeclined)));
}

#[test]
fn an_oversized_or_silent_request_is_dropped_and_the_wait_goes_on() {
    let (l, a, state) = start();
    let port = l.port();
    let h = run(l, a, Duration::from_secs(30));
    let big =
        format!("GET /auth/callback?state={state}&code={CODE} HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_REQUEST));
    let r = send(port, &big);
    assert!(r.is_empty() || status(&r).starts_with("HTTP/1.1 431"), "{r}");
    // No end of headers: cut off at the limit, not after the per-connection timeout.
    let mut flood = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    flood.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let t = Instant::now();
    let _ = flood.write_all(&[b'a'; 2 * MAX_REQUEST]);
    let mut r = String::new();
    let _ = flood.read_to_string(&mut r);
    assert!(t.elapsed() < Duration::from_secs(1) && (r.is_empty() || status(&r).starts_with("HTTP/1.1 431")), "{r}");
    let silent = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    assert_eq!(status(&get(port, &format!("/auth/callback?code={CODE}&state={state}"))), "HTTP/1.1 200 OK");
    drop(silent);
    assert!(h.join().unwrap().is_ok());
}

#[test]
fn times_out_and_cancels_promptly() {
    let (l, a, _) = start();
    let t = Instant::now();
    let r = within(Duration::from_secs(5), move || l.wait(&a, Duration::from_millis(200)).map(|_| ()));
    assert_eq!(r, Err(WaitError::Timeout));
    assert!(t.elapsed() < Duration::from_secs(2));
    let (l, a, _) = start();
    let (port, cancel) = (l.port(), l.canceller());
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(l.wait(&a, Duration::from_secs(30)).map(|_| ()));
    });
    thread::sleep(Duration::from_millis(100));
    let t = Instant::now();
    cancel.cancel();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).expect("cancel did not end the wait"),
        Err(WaitError::Cancelled)
    );
    assert!(t.elapsed() < Duration::from_secs(1));
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
}

#[test]
fn debug_never_shows_the_code() {
    let (l, a, state) = start();
    let port = l.port();
    let h = thread::spawn(move || l.wait(&a, Duration::from_secs(30)));
    get(port, &format!("/auth/callback?code={CODE}&state={state}"));
    let shown = format!("{:?}", h.join().unwrap());
    assert!(!shown.contains(CODE) && !shown.contains(&state), "{shown}");
}

/// Non-leak column (C2): the code and state never reach a log. Nothing under `src/auth` may print
/// or log at all, so a stray `eprintln!("{query}")` fails here (GUARD3 #131 M2).
#[test]
fn nothing_under_src_auth_prints_or_logs() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![root.join("auth.rs")];
    for e in std::fs::read_dir(root.join("auth")).unwrap() {
        files.push(e.unwrap().path());
    }
    let banned = [
        "print!",
        "println!",
        "eprint!",
        "eprintln!",
        "dbg!",
        "log::",
        "tracing",
        "stderr",
        "stdout",
        "Stdio",
        "write!(std::io",
        "writeln!(std::io",
    ];
    assert!(files.len() >= 3, "{files:?}");
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for b in banned {
            assert!(!text.contains(b), "{} uses {b}", f.display());
        }
    }
}
