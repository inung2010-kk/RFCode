use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rf_code_state::{
    EngineEvent, EngineStop, Generation, Input, OptionKind, PermissionOption, ReplyBody, ReplyError, RequestId,
    StopReason,
};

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
///
/// Two ceilings, like `LineQueue`: an event count and the payload bytes the events carry
/// (G2N-H1). Without the byte ceiling, 1024 events of up to one 8 MiB line each could hold
/// gigabytes while the UI lags. An empty queue always takes one event, so a single valid line up
/// to `max_line_bytes` is never refused for being large.
#[derive(Debug)]
pub(crate) struct EventQueue {
    inner: Mutex<EventQueueInner>,
    /// The consumer waits here for an event or the end.
    ready: Condvar,
    /// Senders wait here for room (bounded backpressure, G2-N).
    space: Condvar,
    capacity: usize,
    max_bytes: usize,
}

#[derive(Debug, Default)]
struct EventQueueInner {
    /// Each event with the payload bytes counted for it on entry.
    items: VecDeque<(Input, usize)>,
    /// Sum of the counted bytes of `items`.
    bytes: usize,
    /// The sending side ended (`EventSink::stop` or drop): like every std sender being dropped.
    closed: bool,
    /// Shutdown started: still deliver when there is room, never wait for it.
    draining: bool,
    receiver_gone: bool,
}

impl EventQueue {
    pub(crate) fn new(capacity: usize, max_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(EventQueueInner::default()),
            ready: Condvar::new(),
            space: Condvar::new(),
            capacity,
            max_bytes,
        })
    }

    fn lock(&self) -> MutexGuard<'_, EventQueueInner> {
        self.inner.lock().expect("event queue mutex poisoned")
    }

    fn send(&self, input: Input, timeout: Duration) -> SendResult {
        let bytes = input_bytes(&input);
        let mut inner = self.lock();
        // `Some(None)`: the timeout is too large for the clock, so wait without a deadline (only
        // stop, shutdown or a dropped receiver can end that wait; L2: no `Instant` overflow panic).
        let mut deadline: Option<Option<Instant>> = None;
        loop {
            if inner.closed {
                return SendResult::Ended;
            }
            if inner.receiver_gone {
                return SendResult::Backlog;
            }
            let fits_count = inner.items.len() < self.capacity;
            let fits_bytes = inner.items.is_empty() || inner.bytes.saturating_add(bytes) <= self.max_bytes;
            if fits_count && fits_bytes {
                inner.bytes = inner.bytes.saturating_add(bytes);
                inner.items.push_back((input, bytes));
                self.ready.notify_one();
                return SendResult::Sent;
            }
            if inner.draining {
                return SendResult::Ended;
            }
            // Full: wait for the consumer, but only until the deadline. The clock is read only
            // while full, so a free-flowing stream pays nothing for it.
            let now = Instant::now();
            let Some(until) = *deadline.get_or_insert_with(|| now.checked_add(timeout)) else {
                inner = self.space.wait(inner).expect("event queue mutex poisoned");
                continue;
            };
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
        inner.bytes = 0;
        self.space.notify_all();
    }

    /// `Ok(Some)` an event, `Ok(None)` empty (non-blocking or timed out), `Err(())` closed and
    /// drained (std `Disconnected`).
    fn pop(&self, wait: Wait) -> Result<Option<Input>, ()> {
        let mut inner = self.lock();
        let deadline = match wait {
            // A timeout too large for the clock waits like `Forever` (L2).
            Wait::Timeout(timeout) => Instant::now().checked_add(timeout),
            Wait::No | Wait::Forever => None,
        };
        loop {
            if let Some((input, bytes)) = inner.items.pop_front() {
                inner.bytes = inner.bytes.saturating_sub(bytes);
                // All: one pop can free bytes for several small senders, or for the one large
                // sender that a single notify might miss (G2N-H1, no starvation).
                self.space.notify_all();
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
                (Wait::Timeout(_), None) => inner = self.ready.wait(inner).expect("event queue mutex poisoned"),
            }
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().items.len()
    }

    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.lock().bytes
    }
}

/// Payload bytes an event holds on the heap, counted for the byte ceiling: every engine-supplied
/// string, plus the struct of each approval option (a vector the engine sizes). The fixed part of
/// each event is covered by the event-count ceiling. The UI batch counts with the same function,
/// so both bounds agree (G2N-R3).
fn status_bytes(status: &rf_code_state::ConnectionStatus) -> usize {
    [&status.kind, &status.code, &status.model, &status.key_hint, &status.account]
        .into_iter()
        .map(|text| text.as_deref().map_or(0, str::len))
        .fold(0usize, usize::saturating_add)
}

pub fn input_bytes(input: &Input) -> usize {
    let Input::Engine { event, .. } = input else {
        return 0;
    };
    let opt = |text: &Option<String>| text.as_deref().map_or(0, str::len);
    match event {
        EngineEvent::AgentChunk { session_id, text } => session_id.len().saturating_add(text.len()),
        EngineEvent::PermissionRequested(request) => {
            // G2N-R1: a string request id and `OptionKind::Other` are engine text too, and each
            // option costs its struct even when its strings are empty (an 8 MiB line of `{}`
            // options would otherwise hold ~40 MiB the ceiling never saw).
            let request_id = match &request.request_id {
                RequestId::Str(id) => id.len(),
                RequestId::Int(_) => 0,
            };
            let options = request
                .options
                .iter()
                .map(|option| {
                    let kind = match &option.kind {
                        OptionKind::Other(text) => text.len(),
                        _ => 0,
                    };
                    std::mem::size_of::<PermissionOption>()
                        .saturating_add(option.option_id.len())
                        .saturating_add(option.name.len())
                        .saturating_add(kind)
                })
                .fold(0usize, usize::saturating_add);
            request_id
                .saturating_add(request.session_id.len())
                .saturating_add(request.raw_params.len())
                .saturating_add(opt(&request.tool_call_id))
                .saturating_add(opt(&request.title))
                .saturating_add(opt(&request.target))
                .saturating_add(opt(&request.content_hash))
                .saturating_add(options)
        }
        EngineEvent::Reply { result: Err(ReplyError::Remote { message, .. }), .. } => message.len(),
        EngineEvent::Reply { result: Ok(ReplyBody::SessionCreated { session_id }), .. } => session_id.len(),
        EngineEvent::Reply { result: Ok(ReplyBody::Sessions(sessions)), .. } => sessions
            .iter()
            .map(|s| std::mem::size_of::<rf_code_state::SessionInfo>().saturating_add(s.session_id.len()))
            .fold(0usize, usize::saturating_add),
        EngineEvent::Reply {
            result: Ok(ReplyBody::PromptFinished { stop_reason: StopReason::Other(text) }), ..
        } => text.len(),
        EngineEvent::Connection(status) => status_bytes(status),
        EngineEvent::OpenUrl { url, .. } => url.expose().len().saturating_add(34),
        EngineEvent::LoginEnded { local_id, code, .. } => opt(local_id).saturating_add(opt(code)).saturating_add(34),
        EngineEvent::Reply { result: Ok(ReplyBody::Connections { kinds, active }), .. } => kinds
            .iter()
            .map(|k| k.kind.len().saturating_add(k.label.len()).saturating_add(opt(&k.locked)).saturating_add(64))
            .fold(status_bytes(active), usize::saturating_add),
        EngineEvent::Reply { result: Ok(ReplyBody::ConnectionChanged(status)), .. } => status_bytes(status),
        EngineEvent::Reply { result: Ok(ReplyBody::Capabilities(kinds)), .. } => {
            kinds.iter().map(|k| k.kind.len().saturating_add(32)).fold(0usize, usize::saturating_add)
        }
        EngineEvent::Reply { result: Ok(ReplyBody::Accounts(accounts)), .. } => accounts
            .iter()
            .map(|a| a.local_id.len().saturating_add(a.label.len()).saturating_add(opt(&a.email)).saturating_add(32))
            .fold(0usize, usize::saturating_add),
        EngineEvent::Reply { result: Err(ReplyError::Connection { data, .. }), .. } => opt(data),
        _ => 0,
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
        sink_bytes(capacity, 32 << 20, timeout)
    }

    fn sink_bytes(capacity: usize, max_bytes: usize, timeout: Duration) -> Fixture {
        let queue = EventQueue::new(capacity, max_bytes);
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

    fn big(byte: u8, len: usize) -> EngineEvent {
        EngineEvent::AgentChunk { session_id: String::new(), text: String::from_utf8(vec![byte; len]).unwrap() }
    }

    /// T-N1 (G2N-H1): 1 MiB chunks stop at the 4 MiB byte ceiling long before the 1024-event
    /// ceiling, a stuck consumer still ends in `Backlog` after the timeout, and each pop frees
    /// room for exactly the bytes it took.
    #[test]
    fn t_n1_byte_ceiling_applies_backpressure_then_times_out() {
        const MIB: usize = 1 << 20;
        let f = sink_bytes(1024, 4 * MIB, Duration::from_millis(80));
        for i in 0..4 {
            assert_eq!(f.sink.send(big(b'a' + i, MIB)), SendResult::Sent, "chunk {i} fits");
        }
        assert_eq!(f.queue.bytes(), 4 * MIB);
        let started = Instant::now();
        assert_eq!(f.sink.send(big(b'x', MIB)), SendResult::Backlog, "the 5th MiB must wait, then fail closed");
        assert!(started.elapsed() >= Duration::from_millis(75), "it waited for room first");
        assert_eq!(f.queue.len(), 4, "the byte ceiling, not the count ceiling, held");
        assert_eq!(f.queue.bytes(), 4 * MIB, "a refused event is not counted");
        // One pop frees one MiB: exactly one more fits.
        f.receiver.try_recv().unwrap();
        assert_eq!(f.queue.bytes(), 3 * MIB);
        assert_eq!(f.sink.send(big(b'y', MIB)), SendResult::Sent);
        assert_eq!(f.queue.bytes(), 4 * MIB);
    }

    /// T-N1: a slow consumer behind a byte ceiling still receives everything, in order, and the
    /// queue never holds more than the ceiling (plus nothing: every event is below it).
    #[test]
    fn t_n1_byte_ceiling_is_lossless_with_a_slow_consumer() {
        const MIB: usize = 1 << 20;
        let Fixture { sink, receiver, queue, .. } = sink_bytes(1024, 4 * MIB, Duration::from_secs(10));
        let consumer = thread::spawn(move || {
            let mut seen = Vec::new();
            while let Some(input) = receiver.recv() {
                match input {
                    Input::Engine { event: EngineEvent::Stopped(_), .. } => break,
                    input => seen.push(chunk_text(input).as_bytes()[0]),
                }
                thread::sleep(Duration::from_millis(2));
            }
            seen
        });
        let mut max_bytes = 0;
        for i in 0..32u8 {
            assert_eq!(sink.send(big(b'A' + i, MIB)), SendResult::Sent, "chunk {i}");
            max_bytes = max_bytes.max(queue.bytes());
        }
        sink.stop(EngineStop::Exited { code: Some(0) });
        let seen = consumer.join().unwrap();
        assert_eq!(seen, (0..32u8).map(|i| b'A' + i).collect::<Vec<_>>(), "lossless and ordered");
        assert!(max_bytes <= 4 * MIB, "bytes stayed under the ceiling ({max_bytes})");
    }

    /// T-N1 boundary: one 8 MiB event (a full `max_line_bytes` line) always enters an empty queue,
    /// even with a smaller byte ceiling; a second one waits until the first is taken.
    #[test]
    fn t_n1_one_large_event_enters_an_empty_queue() {
        const MIB: usize = 1 << 20;
        let f = sink_bytes(1024, 4 * MIB, Duration::from_secs(10));
        assert_eq!(f.sink.send(big(b'L', 8 * MIB)), SendResult::Sent, "never refused for size alone");
        assert_eq!(f.queue.bytes(), 8 * MIB);
        let sender = {
            let sink = f.sink.clone();
            thread::spawn(move || sink.send(big(b'M', 8 * MIB)))
        };
        thread::sleep(Duration::from_millis(100));
        assert_eq!(f.queue.len(), 1, "the second large event waits for an empty queue");
        assert_eq!(chunk_text(f.receiver.recv_timeout(Duration::from_secs(1)).unwrap()).len(), 8 * MIB);
        assert_eq!(sender.join().unwrap(), SendResult::Sent, "pop wakes the waiting sender");
        assert_eq!(f.queue.bytes(), 8 * MIB);
    }

    /// T-N1: the default ceiling (32 MiB) with 1 MiB chunks holds at 32, not 1024.
    #[test]
    fn t_n1_default_ceiling_holds_32_one_mib_chunks() {
        const MIB: usize = 1 << 20;
        let limits = crate::limits::EngineLimits::default();
        let f = sink_bytes(limits.max_subscription_events, limits.max_subscription_bytes, Duration::from_millis(50));
        let mut sent = 0;
        while f.sink.send(big(b'd', MIB)) == SendResult::Sent {
            sent += 1;
            assert!(sent <= 1024);
        }
        assert_eq!(sent, 32, "32 MiB / 1 MiB");
        assert_eq!(f.queue.bytes(), 32 * MIB);
    }

    fn approval(request_id: RequestId, options: Vec<PermissionOption>) -> EngineEvent {
        EngineEvent::PermissionRequested(rf_code_state::ApprovalRequest {
            request_id,
            session_id: String::new(),
            tool_call_id: None,
            title: None,
            target: None,
            content_hash: None,
            options,
            raw_params: "{}".into(),
        })
    }

    /// T-R1 (G2N-R1): approvals with a 1 MiB string request id hit the 4 MiB byte ceiling like
    /// chunks do: four fit, the fifth waits, then fails closed as `Backlog`.
    #[test]
    fn t_r1_string_request_ids_count_against_the_byte_ceiling() {
        const MIB: usize = 1 << 20;
        let f = sink_bytes(1024, 4 * MIB, Duration::from_millis(80));
        // Each approval is exactly 1 MiB: the id plus the 2-byte `{}` params.
        let id = |i: u8| RequestId::Str(String::from_utf8(vec![b'a' + i; MIB - 2]).unwrap());
        for i in 0..4 {
            assert_eq!(f.sink.send(approval(id(i), Vec::new())), SendResult::Sent, "approval {i} fits");
        }
        assert_eq!(f.queue.bytes(), 4 * MIB, "the ids were counted");
        let started = Instant::now();
        assert_eq!(f.sink.send(approval(id(4), Vec::new())), SendResult::Backlog, "the 5th must wait, then fail");
        assert!(started.elapsed() >= Duration::from_millis(75), "it waited for room first");
        assert_eq!(f.queue.len(), 4);
    }

    /// T-R1: every string of an approval and each option's struct is counted, and a numeric id
    /// costs nothing extra.
    #[test]
    fn t_r1_approval_bytes_cover_every_engine_string() {
        let option =
            |id: &str, name: &str, kind: OptionKind| PermissionOption { option_id: id.into(), name: name.into(), kind };
        let input = |event| Input::Engine { generation: Generation(1), event };
        let bare = input(approval(RequestId::Int(7), Vec::new()));
        assert_eq!(input_bytes(&bare), 2, "raw_params only");
        let full = input(EngineEvent::PermissionRequested(rf_code_state::ApprovalRequest {
            request_id: RequestId::Str("rid".into()),
            session_id: "sess".into(),
            tool_call_id: Some("tc".into()),
            title: Some("title".into()),
            target: Some("tgt".into()),
            content_hash: Some("hash".into()),
            options: vec![
                option("o1", "Allow", OptionKind::AllowOnce),
                option("o2", "Maybe", OptionKind::Other("x".repeat(10))),
            ],
            raw_params: "{}".into(),
        }));
        let each = std::mem::size_of::<PermissionOption>();
        assert_eq!(input_bytes(&full), 3 + 4 + 2 + 5 + 3 + 4 + 2 + (each + 2 + 5) + (each + 2 + 5 + 10));
        // Many empty options: the vector itself is counted, not just its (empty) strings.
        let many = input(approval(RequestId::Int(1), vec![option("", "", OptionKind::RejectOnce); 1000]));
        assert_eq!(input_bytes(&many), 2 + 1000 * each);
    }

    /// T-N1: one pop that frees a large event's bytes wakes every waiting sender (parser and
    /// timer can both wait), not just one; with `notify_one` the second would sleep until its own
    /// deadline (5 s here) before it noticed the room.
    #[test]
    fn t_n1_one_pop_wakes_every_sender_that_now_fits() {
        const MIB: usize = 1 << 20;
        let f = sink_bytes(1024, 4 * MIB, Duration::from_secs(5));
        assert_eq!(f.sink.send(big(b'L', 4 * MIB)), SendResult::Sent);
        let senders: Vec<_> = (0..2u8)
            .map(|i| {
                let sink = f.sink.clone();
                thread::spawn(move || sink.send(big(b'a' + i, MIB)))
            })
            .collect();
        thread::sleep(Duration::from_millis(100));
        assert_eq!(f.queue.len(), 1, "both small senders wait behind the full byte ceiling");
        let popped = Instant::now();
        f.receiver.try_recv().unwrap();
        for sender in senders {
            assert_eq!(sender.join().unwrap(), SendResult::Sent);
        }
        assert!(popped.elapsed() < Duration::from_secs(1), "one pop must wake both ({:?})", popped.elapsed());
        assert_eq!(f.queue.bytes(), 2 * MIB);
    }

    /// L2: a timeout too large for the clock does not panic; the wait is then ended by stop.
    #[test]
    fn huge_timeouts_do_not_overflow() {
        let f = sink_with(1, Duration::MAX);
        assert_eq!(f.sink.send(chunk("a")), SendResult::Sent);
        let sender = {
            let sink = f.sink.clone();
            thread::spawn(move || sink.send(chunk("b")))
        };
        thread::sleep(Duration::from_millis(50));
        f.sink.stop(EngineStop::Exited { code: Some(0) });
        assert_eq!(sender.join().unwrap(), SendResult::Ended);
        assert_eq!(chunk_text(f.receiver.recv_timeout(Duration::MAX).unwrap()), "a");
        assert!(matches!(
            f.receiver.recv_timeout(Duration::MAX).unwrap(),
            Input::Engine { event: EngineEvent::Stopped(_), .. }
        ));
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
