//! The RFEngineKit transport limits, unchanged. Existing values are a contract, not tunables:
//! first copy these, then measure before changing any of them (ADR 0007 §3.3).

use std::time::Duration;

#[derive(Clone, Debug)]
pub struct EngineLimits {
    /// Bytes before a newline, including an unfinished tail. 8 MiB.
    pub max_line_bytes: usize,
    /// Lines waiting for the parser. 1024 lines, at most 32 MiB in total.
    pub max_queued_lines: usize,
    pub max_queued_bytes: usize,
    /// One stdout read. 64 KiB.
    pub read_chunk_bytes: usize,
    pub initialize_timeout: Duration,
    pub request_timeout: Duration,
    /// Unsent bytes and request count in the writer. 16 MiB / 64.
    pub max_queued_write_bytes: usize,
    pub max_queued_requests: usize,
    /// Typed events the UI may lag behind. 256 in RFEngineKit; 1024 here since G2-N (CEO: stability
    /// before memory). A ceiling, not a reservation: the queue allocates only as events arrive, so
    /// an idle app pays nothing and a full queue of 1 KiB chunks is about 1 MiB.
    pub max_subscription_events: usize,
    /// Payload bytes the queued typed events may hold together. 32 MiB, the same ceiling as the
    /// line queue, so the event queue cannot turn the line queue's bound into 1024 × 8 MiB
    /// (G2N-H1). An empty queue still takes one event of any valid line size.
    pub max_subscription_bytes: usize,
    /// How long the parser (or timer) may wait for a free subscription slot before the generation
    /// fail-closes with `BacklogFull`. A slow UI applies backpressure through the line queue, the
    /// reader and the pipe to the engine; only a UI that stays stuck this long ends the run
    /// (G2-N, replaces the immediate `try_send` failure). Stop and shutdown release the wait at once.
    /// 30 s: the G2-M worst UI stall under 4×ncpu load was far below one second, and a healthy
    /// stream must never reach it; only a UI that is truly stuck does.
    pub event_send_timeout: Duration,
    /// Longest the supervisor waits for the parser after the child exited, progress or not
    /// (G2N-R2). Each no-progress window is `event_send_timeout` plus a margin; this caps the sum,
    /// so a descendant that escaped the process group and keeps the stdout pipe open, writing a
    /// line now and then, cannot hold `Exited` back forever. 120 s: a normal drain of the full line
    /// queue takes milliseconds to seconds. The first recorded stop reason still wins.
    pub parser_wait_max: Duration,
    /// How long shutdown waits for a normal stdin EOF/exit before killing the process group.
    pub shutdown_grace: Duration,
}

impl Default for EngineLimits {
    fn default() -> Self {
        Self {
            max_line_bytes: 8 << 20,
            max_queued_lines: 1024,
            max_queued_bytes: 32 << 20,
            read_chunk_bytes: 64 << 10,
            initialize_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(30),
            max_queued_write_bytes: 16 << 20,
            max_queued_requests: 64,
            max_subscription_events: 1024,
            max_subscription_bytes: 32 << 20,
            event_send_timeout: Duration::from_secs(30),
            parser_wait_max: Duration::from_secs(120),
            shutdown_grace: Duration::from_millis(1500),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_rfenginekit_contract() {
        let limits = EngineLimits::default();
        assert_eq!(limits.max_line_bytes, 8 << 20);
        assert_eq!(limits.max_queued_lines, 1024);
        assert_eq!(limits.max_queued_bytes, 32 << 20);
        assert_eq!(limits.read_chunk_bytes, 64 << 10);
        assert_eq!(limits.initialize_timeout, Duration::from_secs(10));
        assert_eq!(limits.request_timeout, Duration::from_secs(30));
        assert_eq!(limits.max_queued_write_bytes, 16 << 20);
        assert_eq!(limits.max_queued_requests, 64);
        assert_eq!(limits.max_subscription_events, 1024);
        assert_eq!(limits.max_subscription_bytes, 32 << 20);
        assert_eq!(limits.event_send_timeout, Duration::from_secs(30));
        assert_eq!(limits.parser_wait_max, Duration::from_secs(120));
    }
}
