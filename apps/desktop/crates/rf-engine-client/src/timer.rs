use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use rf_code_state::{EngineEvent, ReplyError};

use crate::event::{Activity, EventSink, SendResult};
use crate::pending::PendingState;

enum TimerCommand {
    Add(u64, Instant),
    Stop,
}

/// One timer thread for all request deadlines. It blocks on the nearest deadline or a new add;
/// no polling loop and no allocation for entries that never expire.
pub struct Timer {
    tx: Sender<TimerCommand>,
    handle: Option<JoinHandle<()>>,
}

impl Timer {
    pub fn start(pending: Arc<PendingState>, sink: Arc<EventSink>, activity: Arc<Activity>) -> Self {
        let (tx, rx) = mpsc::channel::<TimerCommand>();
        let handle = thread::Builder::new()
            .name("rf-engine-client-timer".into())
            .spawn(move || {
                let mut heap: BinaryHeap<Reverse<(Instant, u64)>> = BinaryHeap::new();
                loop {
                    let now = Instant::now();
                    while let Some(Reverse((at, id))) = heap.peek().copied() {
                        if at > now {
                            break;
                        }
                        heap.pop();
                        if let Some(entry) = pending.remove(id) {
                            activity.bump_timer();
                            let timeout = EngineEvent::Reply { op: entry.op, result: Err(ReplyError::Timeout) };
                            if sink.send(timeout) == SendResult::Backlog {
                                sink.stop(rf_code_state::EngineStop::BacklogFull);
                            }
                        }
                    }
                    let wait = heap.peek().map(|Reverse((at, _))| at.saturating_duration_since(Instant::now()));
                    let command = match wait {
                        Some(duration) => match rx.recv_timeout(duration) {
                            Ok(command) => Some(command),
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => break,
                        },
                        None => match rx.recv() {
                            Ok(command) => Some(command),
                            Err(_) => break,
                        },
                    };
                    match command {
                        Some(TimerCommand::Add(id, at)) => heap.push(Reverse((at, id))),
                        Some(TimerCommand::Stop) => break,
                        None => continue,
                    }
                }
            })
            .expect("failed to start timer thread");
        Self { tx, handle: Some(handle) }
    }

    pub fn add(&self, id: u64, at: Instant) -> bool {
        self.tx.send(TimerCommand::Add(id, at)).is_ok()
    }

    pub fn stop(&mut self) {
        let _ = self.tx.send(TimerCommand::Stop);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.stop();
    }
}
