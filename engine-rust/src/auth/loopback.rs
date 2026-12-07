//! Sign in with ChatGPT, step 2 (ADR-0003 §3.3): the loopback listener that takes the one
//! browser redirect back. `127.0.0.1` only, 1455 first and a free port if it is taken, one
//! `GET /auth/callback`, 8 KiB per request, a fixed page that echoes nothing, 5 minutes, cancel.
//!
//! The query carries `code` and `state`: it goes to `Attempt::finish` and nowhere else (no log,
//! no error text, no `Debug`). Errors are codes only (ADR-0003 §7).

use super::chatgpt::{Attempt, AuthError, Callback, CALLBACK_PATH};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The port the official client registers first (ADR-0003 §3.3).
pub const PREFERRED_PORT: u16 = 1455;
/// How long an attempt waits for the browser.
pub const TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Request line and headers together.
pub const MAX_REQUEST: usize = 8 * 1024;
/// One slow or silent connection must not hold the listener for long.
const PER_CONNECTION: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(25);
const PAGE: &str = "<!doctype html><meta charset=\"utf-8\"><title>RF Code</title><p>RF Code로 돌아가세요.</p>";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitError {
    /// Could not bind `127.0.0.1` at all.
    Bind,
    /// The listener itself failed.
    Io,
    /// No good callback within the time limit.
    Timeout,
    /// The user cancelled (`_rfcode/chatgpt/cancelLogin`).
    Cancelled,
    /// The callback had our `state` but ended the attempt (declined, failed, client ID).
    Auth(AuthError),
}

/// Stops a waiting listener from another thread.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[derive(Debug)]
pub struct Loopback {
    listener: TcpListener,
    addr: SocketAddr,
    cancel: Cancel,
}

impl Loopback {
    /// Bind before the browser opens: 1455, or any free port if that is taken.
    pub fn bind() -> Result<Self, WaitError> {
        Self::bind_from(PREFERRED_PORT)
    }

    /// `first`, else a port the OS picks. Never `localhost`, `0.0.0.0` or IPv6.
    pub fn bind_from(first: u16) -> Result<Self, WaitError> {
        let at = |port| TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
        let listener = at(first).or_else(|_| at(0)).map_err(|_| WaitError::Bind)?;
        let addr = listener.local_addr().map_err(|_| WaitError::Bind)?;
        listener.set_nonblocking(true).map_err(|_| WaitError::Bind)?;
        Ok(Self { listener, addr, cancel: Cancel::default() })
    }

    /// For `Attempt::new`: the `redirect_uri` is built from it.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn canceller(&self) -> Cancel {
        self.cancel.clone()
    }

    /// Serves until one callback with our `state` arrives, then closes (the listener is dropped
    /// on return). Other paths and methods get 404, a wrong or missing `state` 400; both wait on.
    pub fn wait(self, attempt: &Attempt, limit: Duration) -> Result<Callback, WaitError> {
        let end = Instant::now() + limit;
        loop {
            if self.cancel.0.load(Ordering::SeqCst) {
                return Err(WaitError::Cancelled);
            }
            if Instant::now() >= end {
                return Err(WaitError::Timeout);
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(done) = serve(stream, attempt) {
                        return done;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::Interrupted => {
                    std::thread::sleep(POLL);
                }
                Err(_) => return Err(WaitError::Io),
            }
        }
    }
}

/// One connection. `None`: keep waiting.
fn serve(mut stream: TcpStream, attempt: &Attempt) -> Option<Result<Callback, WaitError>> {
    // Accepted sockets inherit non-blocking on BSDs.
    if stream.set_nonblocking(false).is_err() || stream.set_read_timeout(Some(PER_CONNECTION)).is_err() {
        return None;
    }
    let _ = stream.set_write_timeout(Some(PER_CONNECTION));
    let Some(head) = read_head(&mut stream) else {
        reply(&mut stream, "431 Request Header Fields Too Large");
        return None;
    };
    let line = head.split("\r\n").next().unwrap_or("");
    let mut parts = line.split(' ');
    let (method, target, version) = (parts.next(), parts.next().unwrap_or(""), parts.next());
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if method != Some("GET") || path != CALLBACK_PATH || !version.is_some_and(|v| v.starts_with("HTTP/1.")) {
        reply(&mut stream, "404 Not Found");
        return None;
    }
    match attempt.finish(query) {
        // Not ours, or not readable as ours: another tab must not end the attempt.
        Err(AuthError::StateMismatch | AuthError::Malformed) => {
            reply(&mut stream, "400 Bad Request");
            None
        }
        done => {
            reply(&mut stream, "200 OK");
            Some(done.map_err(WaitError::Auth))
        }
    }
}

/// Up to the blank line, at most `MAX_REQUEST` bytes. `None`: too long, cut short or too slow.
fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let started = Instant::now();
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        if buf.len() > MAX_REQUEST || started.elapsed() > PER_CONNECTION {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    if buf.len() > MAX_REQUEST {
        return None;
    }
    String::from_utf8(buf).ok()
}

/// The same fixed page for every status: nothing from the request is echoed.
fn reply(stream: &mut TcpStream, status: &str) {
    let r = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{PAGE}",
        PAGE.len()
    );
    let _ = stream.write_all(r.as_bytes());
    let _ = stream.flush();
}
