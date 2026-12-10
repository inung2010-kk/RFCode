use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rf_code_state::{EngineEvent, EngineStop, Generation, Input};

use crate::framing::LineQueue;
use crate::process::GroupCleanup;
use crate::writer::WriteQueue;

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

/// The final reason, stored before the sender is dropped. `EventReceiver` replays it once at
/// `Disconnected`, so a full subscription cannot lose a fail-closed reason (G1-H1).
#[derive(Debug, Default)]
pub(crate) struct StopState {
    reason: Mutex<Option<EngineStop>>,
}

impl StopState {
    fn set(&self, reason: EngineStop) {
        *self.reason.lock().expect("stop reason mutex poisoned") = Some(reason);
    }

    fn reason(&self) -> Option<EngineStop> {
        self.reason.lock().expect("stop reason mutex poisoned").clone()
    }
}

/// One generation's typed event sink. `try_send` keeps a slow UI from blocking the parser; a full
/// subscription is a controlled `BacklogFull` close, never a silent drop.
///
/// The sink owns the end of a generation: on the first `stop` it closes stdin (`writer.stop`),
/// closes the line queue, terminates the child process group after a short grace, and only then
/// drops the sender. The consumer therefore gets every already queued event, then exactly one
/// `Stopped` from `EventReceiver` or the saved reason at disconnect. `rf-code-state` is not asked
/// to send `ShutdownEngine` after `Stopped`; this client completes process cleanup itself (G1-H3).
#[derive(Debug)]
pub struct EventSink {
    generation: Generation,
    tx: Mutex<Option<SyncSender<Input>>>,
    stopped: AtomicBool,
    stop: Arc<StopState>,
    writer: Arc<WriteQueue>,
    lines: Arc<LineQueue>,
    cleanup: Arc<GroupCleanup>,
}

impl EventSink {
    pub fn new(
        generation: Generation,
        tx: SyncSender<Input>,
        stop: Arc<StopState>,
        writer: Arc<WriteQueue>,
        lines: Arc<LineQueue>,
        cleanup: Arc<GroupCleanup>,
    ) -> Arc<Self> {
        Arc::new(Self {
            generation,
            tx: Mutex::new(Some(tx)),
            stopped: AtomicBool::new(false),
            stop,
            writer,
            lines,
            cleanup,
        })
    }

    pub fn send(&self, event: EngineEvent) -> bool {
        let guard = self.tx.lock().expect("event sink mutex poisoned");
        let Some(tx) = guard.as_ref() else { return false };
        tx.try_send(Input::Engine { generation: self.generation, event }).is_ok()
    }

    /// End this generation once. The reason is kept even when the bounded channel is full; the
    /// receiver returns it after draining queued events. Stdin closes and the process group is
    /// terminated before the receiver can observe the stop, so later writes cannot reach an
    /// orphaned engine.
    pub fn stop(&self, reason: EngineStop) {
        if !self.stopped.swap(true, Ordering::SeqCst) {
            self.stop.set(reason);
            self.writer.stop();
            self.lines.close();
            self.cleanup.ensure();
            let tx = self.tx.lock().expect("event sink mutex poisoned").take();
            drop(tx);
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

/// Receiving half of the typed bounded channel. It is deliberately not shared: one UI consumer.
pub struct EventReceiver {
    rx: Receiver<Input>,
    generation: Generation,
    stop: Arc<StopState>,
    stop_delivered: AtomicBool,
}

impl std::fmt::Debug for EventReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EventReceiver")
    }
}

impl EventReceiver {
    pub(crate) fn new(rx: Receiver<Input>, generation: Generation, stop: Arc<StopState>) -> Self {
        Self { rx, generation, stop, stop_delivered: AtomicBool::new(false) }
    }

    /// One synthetic `Stopped` after the channel disconnects. A full subscription can therefore
    /// never leave the consumer waiting forever, and the stored reason is delivered exactly once.
    fn disconnected_stop(&self) -> Option<Input> {
        if self.stop_delivered.swap(true, Ordering::SeqCst) {
            return None;
        }
        let reason = self.stop.reason()?;
        Some(Input::Engine { generation: self.generation, event: EngineEvent::Stopped(reason) })
    }

    pub fn recv(&self) -> Option<Input> {
        match self.rx.recv() {
            Ok(input) => Some(input),
            Err(_) => self.disconnected_stop(),
        }
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Input, RecvTimeoutError> {
        match self.rx.recv_timeout(timeout) {
            Ok(input) => Ok(input),
            Err(RecvTimeoutError::Timeout) => Err(RecvTimeoutError::Timeout),
            Err(RecvTimeoutError::Disconnected) => self.disconnected_stop().ok_or(RecvTimeoutError::Disconnected),
        }
    }

    pub fn try_recv(&self) -> Result<Input, TryRecvError> {
        match self.rx.try_recv() {
            Ok(input) => Ok(input),
            Err(TryRecvError::Empty) => Err(TryRecvError::Empty),
            Err(TryRecvError::Disconnected) => self.disconnected_stop().ok_or(TryRecvError::Disconnected),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    fn sink(capacity: usize) -> (Arc<EventSink>, EventReceiver, Arc<StopState>, Arc<WriteQueue>) {
        let (tx, rx) = sync_channel(capacity);
        let stop = Arc::new(StopState::default());
        let writer = Arc::new(WriteQueue::new(64, 4));
        let lines = Arc::new(LineQueue::new(4, 1024));
        let sink = EventSink::new(Generation(1), tx, stop.clone(), writer.clone(), lines, GroupCleanup::new(0));
        let receiver = EventReceiver::new(rx, Generation(1), stop.clone());
        (sink, receiver, stop, writer)
    }

    #[test]
    fn typed_subscription_is_bounded() {
        let (sink, _receiver, _stop, _writer) = sink(2);
        assert!(sink.send(EngineEvent::AgentChunk { session_id: "s".into(), text: "a".into() }));
        assert!(sink.send(EngineEvent::AgentChunk { session_id: "s".into(), text: "b".into() }));
        assert!(!sink.send(EngineEvent::AgentChunk { session_id: "s".into(), text: "c".into() }));
    }

    #[test]
    fn full_channel_drains_then_replays_the_saved_stop_once() {
        let (sink, receiver, _stop, _writer) = sink(1);
        assert!(sink.send(EngineEvent::AgentChunk { session_id: "s".into(), text: "kept".into() }));
        sink.stop(EngineStop::BacklogFull);
        assert!(!sink.send(EngineEvent::AgentChunk { session_id: "s".into(), text: "late".into() }));
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(1)).unwrap(),
            Input::Engine {
                generation: Generation(1),
                event: EngineEvent::AgentChunk { session_id: "s".into(), text: "kept".into() }
            }
        );
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(1)).unwrap(),
            Input::Engine { generation: Generation(1), event: EngineEvent::Stopped(EngineStop::BacklogFull) }
        );
        assert!(matches!(receiver.recv_timeout(Duration::from_millis(10)), Err(RecvTimeoutError::Disconnected)));
    }

    #[test]
    fn stop_closes_the_writer_before_the_receiver_sees_it() {
        let (sink, receiver, _stop, writer) = sink(2);
        sink.stop(EngineStop::ProtocolViolation);
        assert_eq!(writer.enqueue(vec![b'x']), Err(crate::framing::QueueError::Closed));
        let input = receiver.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(input, Input::Engine { event: EngineEvent::Stopped(EngineStop::ProtocolViolation), .. }));
        assert!(!sink.send(EngineEvent::AgentChunk { session_id: "s".into(), text: "late".into() }));
    }
}
