use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::time::Duration;

use rf_code_state::{EngineEvent, EngineStop, Generation, Input};

/// Counters that only move when a worker actually handles work. Idle workers block in read,
/// condvar wait or channel wait, so an idle snapshot must not change (G1 performance condition).
#[derive(Debug, Default)]
pub struct Activity {
    pub reader: AtomicU64,
    pub writer: AtomicU64,
    pub parser: AtomicU64,
    pub timer: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActivitySnapshot {
    pub reader: u64,
    pub writer: u64,
    pub parser: u64,
    pub timer: u64,
}

impl Activity {
    pub fn snapshot(&self) -> ActivitySnapshot {
        ActivitySnapshot {
            reader: self.reader.load(Ordering::Relaxed),
            writer: self.writer.load(Ordering::Relaxed),
            parser: self.parser.load(Ordering::Relaxed),
            timer: self.timer.load(Ordering::Relaxed),
        }
    }

    pub fn bump_reader(&self) {
        self.reader.fetch_add(1, Ordering::Relaxed);
    }

    pub fn bump_writer(&self) {
        self.writer.fetch_add(1, Ordering::Relaxed);
    }

    pub fn bump_parser(&self) {
        self.parser.fetch_add(1, Ordering::Relaxed);
    }

    pub fn bump_timer(&self) {
        self.timer.fetch_add(1, Ordering::Relaxed);
    }
}

/// One generation's typed event sink. `try_send` keeps a slow UI from blocking the parser; a full
/// subscription is a controlled `BacklogFull` close, never a silent drop.
#[derive(Debug)]
pub struct EventSink {
    generation: Generation,
    tx: SyncSender<Input>,
    stopped: AtomicBool,
}

impl EventSink {
    pub fn new(generation: Generation, tx: SyncSender<Input>) -> Arc<Self> {
        Arc::new(Self { generation, tx, stopped: AtomicBool::new(false) })
    }

    pub fn send(&self, event: EngineEvent) -> bool {
        self.tx.try_send(Input::Engine { generation: self.generation, event }).is_ok()
    }

    pub fn stop(&self, reason: EngineStop) {
        if !self.stopped.swap(true, Ordering::SeqCst) {
            // A full subscription has no room for the final event; the close itself is the signal
            // to the consumer, and every later write is impossible.
            let _ = self.send(EngineEvent::Stopped(reason));
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

/// Receiving half of the typed bounded channel. It is deliberately not shared: one UI consumer.
pub struct EventReceiver {
    rx: Receiver<Input>,
}

impl std::fmt::Debug for EventReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EventReceiver")
    }
}

impl EventReceiver {
    pub fn new(rx: Receiver<Input>) -> Self {
        Self { rx }
    }

    pub fn recv(&self) -> Option<Input> {
        self.rx.recv().ok()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Input, RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    pub fn try_recv(&self) -> Result<Input, TryRecvError> {
        self.rx.try_recv()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    #[test]
    fn typed_subscription_is_bounded() {
        let (tx, _rx) = sync_channel(2);
        let sink = EventSink::new(Generation(1), tx);
        assert!(sink.send(EngineEvent::Stopped(EngineStop::ProtocolViolation)));
        assert!(sink.send(EngineEvent::Stopped(EngineStop::LineTooLong)));
        assert!(!sink.send(EngineEvent::Stopped(EngineStop::BacklogFull)));
    }
}
