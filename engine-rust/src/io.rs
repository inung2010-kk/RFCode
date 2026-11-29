//! The stdio loop (ADR-0001 §4.2): reader, dispatcher tasks and one writer on a current_thread runtime.
//! I1: the reader never writes stdout and never waits for an in-flight slot (T1 refuses with -32001);
//! the only place it waits is an output slot (`tx.send`).
//! I2: output goes through `send().await` only (try_send is a clippy error), so nothing is dropped silently.
//! I3: the writer task alone owns stdout and is drained and flushed before the process exits.

use crate::jsonrpc::{
    encode_error, encode_notification, encode_result, scan, ReadLine, Scan, INTERNAL_ERROR, MAX_LINE_BYTES, SERVER_BUSY,
};
use crate::server::{truncate, Connection, Step};
use crate::{EXIT_OK, EXIT_PEER};
use serde_json::Value;
use std::{collections::HashMap, future::Future, pin::Pin, rc::Rc, sync::Arc, time::Duration};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch, Semaphore};
use tokio::task::{JoinSet, LocalSet};

/// ADR-0001 T1–T3. Values are [추정] until the R2 measurements in the PR confirm them.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub in_flight: usize,
    pub out_queue: usize,
    pub shutdown_grace: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Limits { in_flight: 32, out_queue: 64, shutdown_grace: Duration::from_secs(2) }
    }
}

pub type Reply = Pin<Box<dyn Future<Output = Result<Value, ()>>>>;
pub type AsyncHandler = Rc<dyn Fn(Option<Value>, Ctx) -> Reply>;

/// The output went away or the request was cancelled; the handler should wind down.
#[derive(Debug, PartialEq)]
pub struct Stopped;

/// What a running request may do: stream notifications and watch for its cancellation.
pub struct Ctx {
    out: mpsc::Sender<String>,
    cancel: watch::Receiver<bool>,
}
impl Ctx {
    pub fn is_cancelled(&self) -> bool {
        *self.cancel.borrow()
    }
    /// Resolves once `session/cancel` (or shutdown) reaches this request.
    pub async fn cancelled(&self) {
        let _ = self.cancel.clone().wait_for(|c| *c).await;
    }
    /// Delivered in order, or Err. Once cancelled nothing more is sent, even if it was waiting for room.
    /// Updates already in the output queue when the cancel arrives (at most `out_queue`) still go out;
    /// the app drops late updates for a cancelled prompt (GUARD #14 LOW-2, ADR §4.3).
    pub async fn notify(&self, method: &str, params: &Value) -> Result<(), Stopped> {
        if self.is_cancelled() {
            return Err(Stopped);
        }
        tokio::select! {
            biased;
            _ = self.cancelled() => Err(Stopped),
            r = self.out.send(encode_notification(method, params)) => r.map_err(|_| Stopped),
        }
    }
}

pub struct Engine {
    conn: Connection,
    handlers: HashMap<String, AsyncHandler>,
    limits: Limits,
    diag: fn(&str),
}

impl Engine {
    pub fn new(version: &str, limits: Limits, diag: fn(&str)) -> Self {
        Engine { conn: Connection::new(version, Box::new(diag)), handlers: HashMap::new(), limits, diag }
    }

    pub fn register(&mut self, method: &str, handler: AsyncHandler) {
        self.conn.expose(method);
        self.handlers.insert(method.into(), handler);
    }

    /// Runs until stdin ends, stdout closes, or the peer breaks; returns the exit code.
    pub async fn serve<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin + 'static>(self, input: R, output: W) -> i32 {
        LocalSet::new().run_until(self.serve_local(input, output)).await
    }

    async fn serve_local<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin + 'static>(
        mut self,
        mut input: R,
        output: W,
    ) -> i32 {
        let diag = self.diag;
        let (tx, rx) = mpsc::channel::<String>(self.limits.out_queue);
        let mut writer = tokio::task::spawn_local(write_out(rx, output, diag));
        let gate = Arc::new(Semaphore::new(self.limits.in_flight));
        // Keyed by sessionId; requests without one (None) are reached only by shutdown, never by a cancel.
        let mut tokens: HashMap<Option<String>, Vec<watch::Sender<bool>>> = HashMap::new();
        let mut tasks = JoinSet::new();
        let mut writer_code = None;
        // LOW-5: one stderr line per burst of refusals, plus a count when a slot is taken again.
        let mut refused: u64 = 0;
        let mut line = Vec::new();
        let read_code = loop {
            while tasks.try_join_next().is_some() {}
            tokens.retain(|_, v| {
                v.retain(|t| !t.is_closed());
                !v.is_empty()
            });
            let step = tokio::select! {
                w = &mut writer => {
                    writer_code = Some(w.unwrap_or(EXIT_PEER));
                    break EXIT_OK;
                }
                r = read_line(&mut input, &mut line) => r,
            };
            let msg = match step {
                Ok(ReadLine::Line(l)) => l,
                Ok(ReadLine::Eof) => break EXIT_OK,
                Ok(ReadLine::TooLong) => {
                    diag(&format!("line exceeds {MAX_LINE_BYTES} bytes"));
                    break EXIT_PEER;
                }
                Err(_) => {
                    diag("stdin read failed");
                    break EXIT_PEER;
                }
            };
            match self.conn.route(&msg) {
                Step::Quiet => {}
                Step::Reply(text) => {
                    if tx.send(text).await.is_err() {
                        break EXIT_OK;
                    }
                }
                Step::Cancel(session) => {
                    for t in tokens.get(&Some(session)).into_iter().flatten() {
                        let _ = t.send(true);
                    }
                }
                Step::Call { id, method, params } => {
                    // T1 (ADR-0001, decided A): a full gate refuses at once. The reader never waits for a slot,
                    // so session/cancel, responses to engine requests and stdin EOF are always read (§4.2).
                    let Ok(slot) = gate.clone().try_acquire_owned() else {
                        refused += 1;
                        if refused == 1 {
                            diag(&format!("in-flight limit reached: {}", truncate(&method, 64)));
                        }
                        if tx.send(encode_error(&id, SERVER_BUSY, "Server busy")).await.is_err() {
                            break EXIT_OK;
                        }
                        continue;
                    };
                    report_refused(&mut refused, diag);
                    let session = params.as_ref().and_then(|p| p.get("sessionId")).and_then(Value::as_str);
                    let (fire, cancel) = watch::channel(false);
                    tokens.entry(session.map(str::to_owned)).or_default().push(fire);
                    let handler = self.handlers[&method].clone();
                    let out = tx.clone();
                    tasks.spawn_local(async move {
                        let ctx = Ctx { out: out.clone(), cancel };
                        let text = match handler(params, ctx).await {
                            Ok(v) => encode_result(&id, &v),
                            Err(()) => {
                                diag(&format!("handler failed: {}", truncate(&method, 64)));
                                encode_error(&id, INTERNAL_ERROR, "Internal error")
                            }
                        };
                        let _ = out.send(text).await; // Err: the writer is gone, which is the exit path already.
                        drop(slot);
                    });
                }
            }
        };
        report_refused(&mut refused, diag);
        // Shutdown (ADR §4.2 I3): no new requests, cancel the running ones, give them the grace period.
        for t in tokens.values().flatten() {
            let _ = t.send(true);
        }
        let grace = self.limits.shutdown_grace;
        if tokio::time::timeout(grace, async { while tasks.join_next().await.is_some() {} }).await.is_err() {
            diag("shutdown: requests ignored cancel; stopped");
            tasks.shutdown().await;
        }
        drop(tx);
        self.handlers.clear();
        let write_code = match writer_code {
            Some(c) => c,
            None => tokio::time::timeout(grace, writer).await.map_or_else(
                |_| {
                    diag("shutdown: stdout not drained");
                    EXIT_PEER
                },
                |w| w.unwrap_or(EXIT_PEER),
            ),
        };
        if read_code == EXIT_PEER {
            EXIT_PEER
        } else {
            write_code
        }
    }
}

fn report_refused(refused: &mut u64, diag: fn(&str)) {
    if *refused > 1 {
        diag(&format!("in-flight limit: {refused} requests refused", refused = *refused));
    }
    *refused = 0;
}

async fn read_line<R: AsyncBufRead + Unpin>(r: &mut R, line: &mut Vec<u8>) -> std::io::Result<ReadLine> {
    line.clear();
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Ok(ReadLine::Eof);
        }
        match scan(buf, MAX_LINE_BYTES, line) {
            Scan::More(n) => r.consume(n),
            Scan::Done(n) => {
                r.consume(n);
                return Ok(ReadLine::Line(std::mem::take(line)));
            }
            Scan::TooLong => return Ok(ReadLine::TooLong),
        }
    }
}

/// The only owner of stdout. Flushes whenever the queue runs empty. A closed stdout (EPIPE) is exit 0.
async fn write_out<W: AsyncWrite + Unpin>(mut rx: mpsc::Receiver<String>, mut out: W, diag: fn(&str)) -> i32 {
    let fail = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            diag("stdout closed by the app");
            EXIT_OK
        } else {
            diag("stdout write failed");
            EXIT_PEER
        }
    };
    while let Some(text) = rx.recv().await {
        let mut r = out.write_all(text.as_bytes()).await;
        if r.is_ok() && rx.is_empty() {
            r = out.flush().await;
        }
        if let Err(e) = r {
            return fail(e);
        }
    }
    out.flush().await.map_or_else(fail, |_| EXIT_OK)
}
