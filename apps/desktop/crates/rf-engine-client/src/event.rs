use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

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

/// Result of one [`EventSink::send`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendResult {
    Sent,
    /// The generation is ending (stopped, or shutdown is draining). Not a new failure: the caller
    /// must not overwrite the real stop reason.
    Ended,
    /// No room within `event_send_timeout`, or the consumer is gone. The caller fail-closes the
    /// generation with `BacklogFull`.
    Backlog,
}

/// Bounded typed event queue between the client workers and the one UI consumer.
///
/// It replaces the std `sync_channel` because a send must wait for room with a deadline and must
/// be released at once by `stop`, shutdown or a dropped receiver; std's `SyncSender` has no timed
/// send. Items are allocated only as they arrive: `capacity` is a ceiling, never a reservation.
#[derive(Debug)]
pub(crate) struct EventQueue {
    inner: Mutex<EventQueueInner>,
    /// The consumer waits here for an event or the end.
    ready: Condvar,
    /// Senders wait here for room (bounded backpressure, G2-N).
    space: Condvar,
    capacity: usize,
}

#[derive(Debug, Default)]
struct EventQueueInner {
    items: VecDeque<Input>,
    /// The sending side ended (`EventSink::stop` or drop): like every std sender being dropped.
    closed: bool,
    /// Shutdown started: still deliver when there is room, never wait for it.
    draining: bool,
    receiver_gone: bool,
}

impl EventQueue {
    pub(crate) fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(EventQueueInner::default()),
            ready: Condvar::new(),
            space: Condvar::new(),
            capacity,
        })
    }

    fn lock(&self) -> MutexGuard<'_, EventQueueInner> {
        self.inner.lock().expect("event queue mutex poisoned")
    }

    fn send(&self, input: Input, timeout: Duration) -> SendResult {
        let mut inner = self.lock();
        let mut deadline: Option<Instant> = None;
        loop {
            if inner.closed {
                return SendResult::Ended;
            }
            if inner.receiver_gone {
                return SendResult::Backlog;
            }
            if inner.items.len() < self.capacity {
                inner.items.push_back(input);
                self.ready.notify_one();
                return SendResult::Sent;
            }
            if inner.draining {
                return SendResult::Ended;
            }
            // Full: wait for the consumer, but only until the deadline. The clock is read only
            // while full, so a free-flowing stream pays nothing for it.
            let now = Instant::now();
            let until = *deadline.get_or_insert(now + timeout);
            if now >= until {
                return SendResult::Backlog;
            }
            inner = self.space.wait_timeout(inner, until - now).expect("event queue mutex poisoned").0;
        }
    }

    fn close(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        self.ready.notify_all();
        self.space.notify_all();
    }

    fn drain_mode(&self) {
        let mut inner = self.lock();
        inner.draining = true;
        self.space.notify_all();
    }

    fn receiver_dropped(&self) {
        let mut inner = self.lock();
        inner.receiver_gone = true;
        inner.items.clear();
        self.space.notify_all();
    }

    /// `Ok(Some)` an event, `Ok(None)` empty (non-blocking or timed out), `Err(())` closed and
    /// drained (std `Disconnected`).
    fn pop(&self, wait: Wait) -> Result<Option<Input>, ()> {
        let mut inner = self.lock();
        let deadline = match wait {
            Wait::Timeout(timeout) => Some(Instant::now() + timeout),
            Wait::No | Wait::Forever => None,
        };
        loop {
            if let Some(input) = inner.items.pop_front() {
                self.space.notify_one();
                return Ok(Some(input));
            }
            if inner.closed {
                return Err(());
            }
            match (wait, deadline) {
                (Wait::No, _) => return Ok(None),
                (Wait::Forever, _) => inner = self.ready.wait(inner).expect("event queue mutex poisoned"),
                (Wait::Timeout(_), Some(until)) => {
                    let now = Instant::now();
                    if now >= until {
                        return Ok(None);
                    }
                    inner = self.ready.wait_timeout(inner, until - now).expect("event queue mutex poisoned").0;
                }
                (Wait::Timeout(_), None) => return Ok(None),
            }
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().items.len()
    }
}

#[derive(Clone, Copy)]
enum Wait {
    No,
    Timeout(Duration),
    Forever,
}

/// One generation's typed event sink. A full subscription makes the sender wait, bounded by
/// `event_send_timeout`; the wait pauses the parser, which fills the line queue, which pauses the
/// reader, which fills the pipe, which pauses the engine (G2-N). Only a consumer that stays stuck
/// past the timeout gets a controlled `BacklogFull` close, never a silent drop.
///
/// The sink owns the end of a generation: on the first `stop` it closes stdin (`writer.stop`),
/// closes the line queue, terminates the child process group after a short grace, and only then
/// closes the event queue, which also releases a waiting sender. The consumer therefore gets every
/// already queued event, then exactly one `Stopped` from `EventReceiver` or the saved reason at
/// disconnect. `rf-code-state` is not asked to send `ShutdownEngine` after `Stopped`; this client
/// completes process cleanup itself (G1-H3).
#[derive(Debug)]
pub struct EventSink {
    generation: Generation,
    queue: Arc<EventQueue>,
    send_timeout: Duration,
    stopped: AtomicBool,
    stop: Arc<StopState>,
    writer: Arc<WriteQueue>,
    lines: Arc<LineQueue>,
    cleanup: Arc<GroupCleanup>,
}

impl EventSink {
    pub(crate) fn new(
        generation: Generation,
        queue: Arc<EventQueue>,
        send_timeout: Duration,
        stop: Arc<StopState>,
        writer: Arc<WriteQueue>,
        lines: Arc<LineQueue>,
        cleanup: Arc<GroupCleanup>,
    ) -> Arc<Self> {
        Arc::new(Self {
            generation,
            queue,
            send_timeout,
            stopped: AtomicBool::new(false),
            stop,
            writer,
            lines,
            cleanup,
        })
    }

    pub fn send(&self, event: EngineEvent) -> SendResult {
        self.queue.send(Input::Engine { generation: self.generation, event }, self.send_timeout)
    }

    /// Shutdown started: a sender that finds the queue full returns `Ended` instead of waiting, so
    /// joining the workers can never wait on a consumer that is itself waiting for the shutdown.
    pub(crate) fn begin_shutdown(&self) {
        self.queue.drain_mode();
    }

    /// End this generation once. The reason is kept even when the bounded queue is full; the
    /// receiver returns it after draining queued events. Stdin closes and the process group is
    /// terminated before the receiver can observe the stop, so later writes cannot reach an
    /// orphaned engine.
    pub fn stop(&self, reason: EngineStop) {
        if !self.stopped.swap(true, Ordering::SeqCst) {
            self.stop.set(reason);
            self.writer.stop();
            self.lines.close();
            self.cleanup.ensure();
            self.queue.close();
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

impl Drop for EventSink {
    /// Like dropping the last std sender: the consumer sees the end even without a `stop`.
    fn drop(&mut self) {
        self.queue.close();
    }
}

/// Receiving half of the typed bounded queue. It is deliberately not shared: one UI consumer.
pub struct EventReceiver {
    queue: Arc<EventQueue>,
    generation: Generation,
    stop: Arc<StopState>,
    stop_delivered: AtomicBool,
}

impl std::fmt::Debug for EventReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EventReceiver")
    }
}

impl Drop for EventReceiver {
    /// Nobody will read again: release any waiting sender at once.
    fn drop(&mut self) {
        self.queue.receiver_dropped();
    }
}

impl EventReceiver {
    pub(crate) fn new(queue: Arc<EventQueue>, generation: Generation, stop: Arc<StopState>) -> Self {
        Self { queue, generation, stop, stop_delivered: AtomicBool::new(false) }
    }

    /// One synthetic `Stopped` after the queue closes. A full subscription can therefore never
    /// leave the consumer waiting forever, and the stored reason is delivered exactly once.
    fn disconnected_stop(&self) -> Option<Input> {
        if self.stop_delivered.swap(true, Ordering::SeqCst) {
            return None;
        }
        let reason = self.stop.reason()?;
        Some(Input::Engine { generation: self.generation, event: EngineEvent::Stopped(reason) })
    }

    pub fn recv(&self) -> Option<Input> {
        match self.queue.pop(Wait::Forever) {
            Ok(Some(input)) => Some(input),
            Ok(None) | Err(()) => self.disconnected_stop(),
        }
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Input, RecvTimeoutError> {
        match self.queue.pop(Wait::Timeout(timeout)) {
            Ok(Some(input)) => Ok(input),
            Ok(None) => Err(RecvTimeoutError::Timeout),
            Err(()) => self.disconnected_stop().ok_or(RecvTimeoutError::Disconnected),
        }
    }

    pub fn try_recv(&self) -> Result<Input, TryRecvError> {
        match self.queue.pop(Wait::No) {
            Ok(Some(input)) => Ok(input),
            Ok(None) => Err(TryRecvError::Empty),
            Err(()) => self.disconnected_stop().ok_or(TryRecvError::Disconnected),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    struct Fixture {
        sink: Arc<EventSink>,
        receiver: EventReceiver,
        queue: Arc<EventQueue>,
        writer: Arc<WriteQueue>,
    }

    fn sink_with(capacity: usize, timeout: Duration) -> Fixture {
        let queue = EventQueue::new(capacity);
        let stop = Arc::new(StopState::default());
        let writer = Arc::new(WriteQueue::new(64, 4));
        let lines = Arc::new(LineQueue::new(4, 1024));
        let sink = EventSink::new(
            Generation(1),
            queue.clone(),
            timeout,
            stop.clone(),
            writer.clone(),
            lines,
            GroupCleanup::new(0),
        );
        let receiver = EventReceiver::new(queue.clone(), Generation(1), stop);
        Fixture { sink, receiver, queue, writer }
    }

    fn sink(capacity: usize) -> Fixture {
        sink_with(capacity, Duration::from_millis(50))
    }

    fn chunk(text: &str) -> EngineEvent {
        EngineEvent::AgentChunk { session_id: "s".into(), text: text.into() }
    }

    fn chunk_text(input: Input) -> String {
        match input {
            Input::Engine { event: EngineEvent::AgentChunk { text, .. }, .. } => text,
            other => panic!("expected a chunk, got {other:?}"),
        }
    }

    #[test]
    fn typed_subscription_is_bounded_and_times_out_as_backlog() {
        let f = sink(2);
        assert_eq!(f.sink.send(chunk("a")), SendResult::Sent);
        assert_eq!(f.sink.send(chunk("b")), SendResult::Sent);
        let started = Instant::now();
        assert_eq!(f.sink.send(chunk("c")), SendResult::Backlog, "no consumer: bounded wait, then backlog");
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(45), "the sender must wait for room first ({waited:?})");
        assert!(waited < Duration::from_secs(2), "the wait is bounded ({waited:?})");
        assert_eq!(f.queue.len(), 2, "never above capacity");
    }

    #[test]
    fn a_slow_consumer_gets_every_event_in_order_without_backlog() {
        // Capacity 4, 2,000 events, the consumer sleeps now and then: the sender must wait, not fail.
        let f = sink_with(4, Duration::from_secs(5));
        let Fixture { sink, receiver, queue, .. } = f;
        let consumer = thread::spawn(move || {
            let mut seen = Vec::new();
            while let Some(input) = receiver.recv() {
                match input {
                    Input::Engine { event: EngineEvent::Stopped(reason), .. } => return (seen, Some(reason)),
                    input => seen.push(chunk_text(input)),
                }
                if seen.len() % 250 == 0 {
                    thread::sleep(Duration::from_millis(20));
                }
            }
            (seen, None)
        });
        let mut max_len = 0;
        for i in 0..2_000 {
            assert_eq!(sink.send(chunk(&i.to_string())), SendResult::Sent, "event {i}");
            max_len = max_len.max(queue.len());
        }
        sink.stop(EngineStop::Exited { code: Some(0) });
        let (seen, stop) = consumer.join().unwrap();
        assert_eq!(seen.len(), 2_000, "lossless under backpressure");
        assert!(seen.iter().enumerate().all(|(i, text)| *text == i.to_string()), "order kept");
        assert_eq!(stop, Some(EngineStop::Exited { code: Some(0) }));
        assert!(max_len <= 4, "queue stayed bounded ({max_len})");
    }

    #[test]
    fn stop_releases_a_waiting_sender_at_once() {
        let f = sink_with(1, Duration::from_secs(30));
        assert_eq!(f.sink.send(chunk("kept")), SendResult::Sent);
        let sender = {
            let sink = f.sink.clone();
            thread::spawn(move || {
                let started = Instant::now();
                (sink.send(chunk("blocked")), started.elapsed())
            })
        };
        thread::sleep(Duration::from_millis(100));
        f.sink.stop(EngineStop::Exited { code: Some(0) });
        let (result, waited) = sender.join().unwrap();
        assert_eq!(result, SendResult::Ended, "a stop is not a new backlog failure");
        assert!(waited < Duration::from_secs(2), "released by stop, not by the 30 s timeout ({waited:?})");
        assert_eq!(chunk_text(f.receiver.recv_timeout(Duration::from_secs(1)).unwrap()), "kept");
        assert_eq!(
            f.receiver.recv_timeout(Duration::from_secs(1)).unwrap(),
            Input::Engine {
                generation: Generation(1),
                event: EngineEvent::Stopped(EngineStop::Exited { code: Some(0) })
            }
        );
    }

    #[test]
    fn shutdown_drain_and_receiver_drop_release_a_waiting_sender() {
        let f = sink_with(1, Duration::from_secs(30));
        assert_eq!(f.sink.send(chunk("a")), SendResult::Sent);
        let sender = {
            let sink = f.sink.clone();
            thread::spawn(move || sink.send(chunk("b")))
        };
        thread::sleep(Duration::from_millis(100));
        f.sink.begin_shutdown();
        assert_eq!(sender.join().unwrap(), SendResult::Ended);
        assert!(!f.sink.is_stopped(), "draining keeps the real stop reason for the supervisor");
        // Room is still used while draining.
        assert_eq!(chunk_text(f.receiver.try_recv().unwrap()), "a");
        assert_eq!(f.sink.send(chunk("c")), SendResult::Sent);

        let g = sink_with(1, Duration::from_secs(30));
        assert_eq!(g.sink.send(chunk("a")), SendResult::Sent);
        let sender = {
            let sink = g.sink.clone();
            thread::spawn(move || {
                let started = Instant::now();
                (sink.send(chunk("b")), started.elapsed())
            })
        };
        thread::sleep(Duration::from_millis(100));
        drop(g.receiver);
        let (result, waited) = sender.join().unwrap();
        assert_eq!(result, SendResult::Backlog, "nobody reads any more");
        assert!(waited < Duration::from_secs(2), "{waited:?}");
    }

    #[test]
    fn full_channel_drains_then_replays_the_saved_stop_once() {
        let f = sink(1);
        assert_eq!(f.sink.send(chunk("kept")), SendResult::Sent);
        f.sink.stop(EngineStop::BacklogFull);
        assert_eq!(f.sink.send(chunk("late")), SendResult::Ended);
        assert_eq!(chunk_text(f.receiver.recv_timeout(Duration::from_secs(1)).unwrap()), "kept");
        assert_eq!(
            f.receiver.recv_timeout(Duration::from_secs(1)).unwrap(),
            Input::Engine { generation: Generation(1), event: EngineEvent::Stopped(EngineStop::BacklogFull) }
        );
        assert!(matches!(f.receiver.recv_timeout(Duration::from_millis(10)), Err(RecvTimeoutError::Disconnected)));
        assert!(matches!(f.receiver.try_recv(), Err(TryRecvError::Disconnected)));
    }

    #[test]
    fn idle_receive_times_out_without_an_event() {
        let f = sink(2);
        assert!(matches!(f.receiver.try_recv(), Err(TryRecvError::Empty)));
        assert!(matches!(f.receiver.recv_timeout(Duration::from_millis(20)), Err(RecvTimeoutError::Timeout)));
    }

    #[test]
    fn stop_closes_the_writer_before_the_receiver_sees_it() {
        let f = sink(2);
        f.sink.stop(EngineStop::ProtocolViolation);
        assert_eq!(f.writer.enqueue(vec![b'x']), Err(crate::framing::QueueError::Closed));
        let input = f.receiver.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(input, Input::Engine { event: EngineEvent::Stopped(EngineStop::ProtocolViolation), .. }));
        assert_eq!(f.sink.send(chunk("late")), SendResult::Ended);
    }
}
