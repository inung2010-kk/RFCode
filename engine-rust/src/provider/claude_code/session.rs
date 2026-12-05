//! One Claude Code session for the engine (ADR-0002 §2, §3, §4.4, §10): a bridge, then `claude` in
//! the bridge's `realpath`ed root (#63 L2), each turn shown only through `stream::Decoder`, so the
//! §3.4 and §4.4 checks cannot be skipped. Any `Code` ends the session: `claude` is stopped and
//! nothing more of it is shown.
//!
//! Callers create this only after the connection layer has let `claude_code` open (ADR-0005 §5.1).

use super::bridge::{hex, new_key, Approver, Bridge, APPROVE_TIMEOUT};
use super::process::{self, Session as Mode, CANCEL_WAIT};
use super::stream::{Decoder, Event, MAX_LINE_BYTES};
use super::Code;
use crate::connection::Unlocked;
use serde_json::json;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often a turn looks at `cancelled`.
const POLL: Duration = Duration::from_millis(50);

pub struct Start<'a> {
    /// `claude` as found by `detect` (re-checked here, §5.2).
    pub claude: &'a Path,
    pub home: &'a Path,
    /// This executable, for the bridge sub-commands.
    pub engine: &'a Path,
    /// The session folder. Writes stay under it (§4.2); `claude` runs in it.
    pub root: &'a Path,
    /// Must not exist yet; the bridge makes it and removes it.
    pub bridge_dir: &'a Path,
    pub session_id: &'a str,
    pub resume: bool,
    /// The engine's environment; only `ENV_ALLOW` passes (§2).
    pub env: Vec<(OsString, OsString)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    Done,
    /// `cancelled` was seen: SIGINT went to `claude` and its turn ended (§10).
    Cancelled,
}

pub struct ClaudeSession {
    /// Taken by the one `stop`: a reaped pid is never signalled again (GUARD3 #72 M2).
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    lines: Receiver<Vec<u8>>,
    decoder: Decoder,
    // Dropped after `child` is stopped: the socket outlives every hook call.
    bridge: Arc<Bridge>,
}

impl ClaudeSession {
    /// `unlocked` comes from `open_kind` (§5.1): nothing else can start a `claude` session.
    pub fn start(unlocked: &Unlocked, s: Start, approver: Approver) -> Result<Self, Code> {
        let key = new_key()?;
        let bridge = Arc::new(Bridge::start(s.bridge_dir, s.root, key, approver, APPROVE_TIMEOUT)?);
        let mode = if s.resume { Mode::Resume(s.session_id) } else { Mode::New(s.session_id) };
        let argv = process::argv(s.engine, mode)?;
        let env = process::env(s.env, &bridge.socket(), &hex(&key));
        let mut child = process::spawn(unlocked, s.claude, s.home, bridge.root(), &argv, &env)?;
        let (stdin, out) = (child.stdin.take(), child.stdout.take());
        let Some(out) = out else {
            process::stop(&mut child);
            return Err(Code::Failed);
        };
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            let mut r = BufReader::new(out);
            loop {
                let mut line = Vec::new();
                // One byte over the limit is enough for the decoder to refuse the line.
                match (&mut r).take(MAX_LINE_BYTES as u64 + 1).read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => return,
                    Ok(_) if tx.send(line).is_err() => return,
                    Ok(_) => {}
                }
            }
        });
        let decoder = Decoder::new(s.session_id, bridge.clone());
        Ok(Self { child: Some(child), stdin, lines, decoder, bridge })
    }

    /// Sends `text` and shows the turn through `on` until its `result`. `cancelled` is polled; once
    /// true, `claude` gets SIGINT and `CANCEL_WAIT` to end the turn, or the session is stopped.
    pub fn turn(&mut self, text: &str, cancelled: &dyn Fn() -> bool, on: &mut dyn FnMut(Event)) -> Result<Ended, Code> {
        let r = self.run(text, cancelled, on);
        if !matches!(r, Ok(Ended::Done)) {
            self.stop();
        }
        r
    }

    fn run(&mut self, text: &str, cancelled: &dyn Fn() -> bool, on: &mut dyn FnMut(Event)) -> Result<Ended, Code> {
        let msg = json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}});
        let stdin = self.stdin.as_mut().ok_or(Code::Failed)?;
        stdin.write_all(format!("{msg}\n").as_bytes()).and_then(|_| stdin.flush()).map_err(|_| Code::Failed)?;
        let mut deadline: Option<Instant> = None;
        loop {
            if deadline.is_none() && cancelled() {
                self.child.as_ref().map(process::interrupt);
                deadline = Some(Instant::now() + CANCEL_WAIT);
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return Ok(Ended::Cancelled);
            }
            let line = match self.lines.recv_timeout(POLL) {
                Ok(l) => l,
                Err(RecvTimeoutError::Timeout) => continue,
                // `claude` closed its output: after SIGINT that ends the turn, otherwise it failed.
                Err(RecvTimeoutError::Disconnected) if deadline.is_some() => return Ok(Ended::Cancelled),
                Err(RecvTimeoutError::Disconnected) => return Err(Code::Failed),
            };
            let line = line.strip_suffix(b"\n").unwrap_or(&line);
            let events = self.decoder.line(line)?;
            let end = events.iter().any(|e| matches!(e, Event::TurnEnd));
            if deadline.is_some() {
                // Nothing more of a cancelled turn is shown.
                if end {
                    return Ok(Ended::Cancelled);
                }
                continue;
            }
            events.into_iter().for_each(&mut *on);
            if end {
                return Ok(Ended::Done);
            }
        }
    }

    /// §10 stop ladder, at most once per session. Then the bridge goes with `self`.
    fn stop(&mut self) {
        drop(self.stdin.take());
        if let Some(mut c) = self.child.take() {
            process::stop(&mut c);
        }
    }

    /// False once a turn ended in `Code` or `Cancelled`: `claude` is stopped and reaped.
    pub fn running(&self) -> bool {
        self.child.is_some()
    }

    pub fn root(&self) -> &Path {
        self.bridge.root()
    }
}

impl Drop for ClaudeSession {
    fn drop(&mut self) {
        self.stop();
    }
}
