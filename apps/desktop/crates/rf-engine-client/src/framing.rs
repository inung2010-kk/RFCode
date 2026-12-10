//! One-line framing over a byte stream. This mirrors RFEngineKit `LineFramer`:
//! a line ends at 0x0A, one trailing 0x0D is removed, empty lines are dropped, and the
//! 8 MiB cap counts every byte before the newline and every unfinished tail byte.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    LineTooLong,
    InvalidUtf8,
    TruncatedTail,
}

#[derive(Debug)]
pub struct LineFramer {
    max_line_bytes: usize,
    partial: Vec<u8>,
}

impl LineFramer {
    pub fn new(max_line_bytes: usize) -> Self {
        Self { max_line_bytes, partial: Vec::new() }
    }

    /// Feed one read chunk and return complete, valid UTF-8 lines. Empty lines are omitted.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Vec<u8>>, FrameError> {
        let mut lines = Vec::new();
        let mut start = 0;
        while let Some(relative) = chunk[start..].iter().position(|byte| *byte == b'\n') {
            let end = start + relative;
            if self.partial.len().saturating_add(end - start) > self.max_line_bytes {
                return Err(FrameError::LineTooLong);
            }
            let mut line = std::mem::take(&mut self.partial);
            line.extend_from_slice(&chunk[start..end]);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if !line.is_empty() {
                if std::str::from_utf8(&line).is_err() {
                    return Err(FrameError::InvalidUtf8);
                }
                lines.push(line);
            }
            start = end + 1;
        }
        let rest = &chunk[start..];
        if self.partial.len().saturating_add(rest.len()) > self.max_line_bytes {
            return Err(FrameError::LineTooLong);
        }
        self.partial.extend_from_slice(rest);
        Ok(lines)
    }

    /// At EOF an unfinished line is a protocol error, not an empty line.
    pub fn finish(&mut self) -> Result<(), FrameError> {
        if self.partial.is_empty() { Ok(()) } else { Err(FrameError::TruncatedTail) }
    }

    pub fn partial_len(&self) -> usize {
        self.partial.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueError {
    Full,
    Closed,
}

/// Bounded line queue between the stdout reader and the parser. It allocates only as lines arrive;
/// the 1024-line/32 MiB values are ceilings, never reservations (GUARD3 G1 performance note).
#[derive(Debug)]
pub struct LineQueue {
    inner: Mutex<LineQueueInner>,
    /// Parser waits here for a line.
    wake: Condvar,
    /// Reader waits here for room; this is RFEngineKit's bounded backpressure (G2 load finding).
    space: Condvar,
    max_lines: usize,
    max_bytes: usize,
}

#[derive(Debug)]
struct LineQueueInner {
    lines: VecDeque<Vec<u8>>,
    bytes: usize,
    closed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueStats {
    pub lines: usize,
    pub bytes: usize,
    pub capacity: usize,
}

impl LineQueue {
    pub fn new(max_lines: usize, max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(LineQueueInner { lines: VecDeque::new(), bytes: 0, closed: false }),
            wake: Condvar::new(),
            space: Condvar::new(),
            max_lines,
            max_bytes,
        }
    }

    /// Queue a framed line. A full queue is a controlled close, never a silent drop.
    ///
    /// This is intentionally fail-closed instead of RFEngineKit's condvar backpressure (G1-L2).
    /// G2 load testing must confirm that fast streaming does not close a healthy session; any
    /// change to backpressure belongs here, not in the parser.
    pub fn push(&self, line: Vec<u8>) -> Result<(), QueueError> {
        let mut inner = self.inner.lock().expect("line queue mutex poisoned");
        if inner.closed {
            return Err(QueueError::Closed);
        }
        if inner.lines.len() >= self.max_lines || inner.bytes.saturating_add(line.len()) > self.max_bytes {
            return Err(QueueError::Full);
        }
        inner.bytes += line.len();
        inner.lines.push_back(line);
        self.wake.notify_one();
        Ok(())
    }

    /// Reader-side bounded backpressure: wait for room instead of failing a healthy stream.
    /// Memory stays capped (1024 lines / 32 MiB); `close()` wakes the reader so shutdown cannot
    /// wait forever. A line that can never fit is still refused.
    pub fn push_blocking(&self, line: Vec<u8>) -> Result<(), QueueError> {
        if self.max_lines == 0 || line.len() > self.max_bytes {
            return Err(QueueError::Full);
        }
        let mut inner = self.inner.lock().expect("line queue mutex poisoned");
        loop {
            if inner.closed {
                return Err(QueueError::Closed);
            }
            if inner.lines.len() < self.max_lines && inner.bytes.saturating_add(line.len()) <= self.max_bytes {
                inner.bytes += line.len();
                inner.lines.push_back(line);
                self.wake.notify_one();
                return Ok(());
            }
            inner = self.space.wait(inner).expect("line queue mutex poisoned");
        }
    }

    /// Wait for the next line. `None` means closed after all already queued lines were drained.
    pub fn pop(&self) -> Option<Vec<u8>> {
        let mut inner = self.inner.lock().expect("line queue mutex poisoned");
        loop {
            if let Some(line) = inner.lines.pop_front() {
                inner.bytes -= line.len();
                self.space.notify_one();
                return Some(line);
            }
            if inner.closed {
                return None;
            }
            inner = self.wake.wait(inner).expect("line queue mutex poisoned");
        }
    }

    pub fn close(&self) {
        let mut inner = self.inner.lock().expect("line queue mutex poisoned");
        inner.closed = true;
        self.wake.notify_all();
        self.space.notify_all();
    }

    pub fn stats(&self) -> QueueStats {
        let inner = self.inner.lock().expect("line queue mutex poisoned");
        QueueStats { lines: inner.lines.len(), bytes: inner.bytes, capacity: inner.lines.capacity() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(chunks: &[&[u8]], max: usize) -> Result<Vec<String>, FrameError> {
        let mut framer = LineFramer::new(max);
        let mut out = Vec::new();
        for chunk in chunks {
            for line in framer.push(chunk)? {
                out.push(String::from_utf8(line).expect("valid line"));
            }
        }
        framer.finish()?;
        Ok(out)
    }

    #[test]
    fn splits_across_chunks_and_drops_cr_and_empty_lines() {
        assert_eq!(lines(&[b"ab", b"c\r\n\n\r\nd\n"], 16).unwrap(), ["abc", "d"]);
    }

    #[test]
    fn multibyte_split_at_chunk_boundary() {
        let bytes = "한\n".as_bytes();
        assert_eq!(lines(&[&bytes[..1], &bytes[1..]], 16).unwrap(), ["한"]);
    }

    #[test]
    fn exact_limit_passes_one_more_fails() {
        assert_eq!(lines(&[b"xxxxxxxxxxxxxxxx\n"], 16).unwrap().len(), 1);
        assert_eq!(lines(&[b"xxxxxxxxxxxxxxxxx\n"], 16), Err(FrameError::LineTooLong));
        assert_eq!(lines(&[b"xxxxxxxxxx", b"xxxxxxx\n"], 16), Err(FrameError::LineTooLong));
    }

    #[test]
    fn unfinished_tail_fails_without_a_newline() {
        let mut framer = LineFramer::new(16);
        framer.push(b"xxxxxxxxxxxxxxxx").unwrap();
        assert_eq!(framer.push(b"x"), Err(FrameError::LineTooLong));
        let mut framer = LineFramer::new(16);
        framer.push(b"partial").unwrap();
        assert_eq!(framer.finish(), Err(FrameError::TruncatedTail));
    }

    #[test]
    fn invalid_utf8_is_rejected() {
        assert_eq!(lines(&[b"\xff\n"], 16), Err(FrameError::InvalidUtf8));
    }

    #[test]
    fn queue_limits_are_ceilings_not_reservations() {
        let queue = LineQueue::new(1024, 32 << 20);
        assert_eq!(queue.stats().capacity, 0);
        queue.push(vec![b'x'; 1]).unwrap();
        assert!(queue.stats().capacity < 1024);
        assert_eq!(queue.pop().unwrap(), vec![b'x']);
    }

    #[test]
    fn queue_refuses_overflow_and_drains_before_close() {
        let queue = LineQueue::new(1, 16);
        queue.push(vec![1]).unwrap();
        assert_eq!(queue.push(vec![2]), Err(QueueError::Full));
        assert_eq!(queue.pop(), Some(vec![1]));
        queue.push(vec![3]).unwrap();
        queue.close();
        assert_eq!(queue.pop(), Some(vec![3]));
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn blocking_push_refuses_a_zero_line_capacity() {
        let queue = LineQueue::new(0, 16);
        assert_eq!(queue.push_blocking(vec![1]), Err(QueueError::Full));
    }

    #[test]
    fn blocking_push_waits_for_room_and_close_wakes_it() {
        use std::sync::Arc;
        use std::sync::mpsc;
        use std::time::Duration;

        let queue = Arc::new(LineQueue::new(1, 16));
        queue.push(vec![1]).unwrap();
        let (ready_tx, ready_rx) = mpsc::channel();
        let waiter = queue.clone();
        let thread = std::thread::spawn(move || {
            ready_tx.send(()).unwrap();
            waiter.push_blocking(vec![2])
        });
        ready_rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert!(!thread.is_finished(), "a full queue must pause the reader");
        assert_eq!(queue.pop(), Some(vec![1]));
        assert_eq!(thread.join().unwrap(), Ok(()));
        assert_eq!(queue.pop(), Some(vec![2]));

        let queue = Arc::new(LineQueue::new(1, 16));
        queue.push(vec![3]).unwrap();
        let waiter = queue.clone();
        let thread = std::thread::spawn(move || waiter.push_blocking(vec![4]));
        std::thread::sleep(Duration::from_millis(20));
        queue.close();
        assert_eq!(thread.join().unwrap(), Err(QueueError::Closed));
    }
}
