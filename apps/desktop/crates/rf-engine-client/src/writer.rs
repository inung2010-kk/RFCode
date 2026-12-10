//! Bounded writer queue. A dedicated thread owns `ChildStdin`; the app never blocks in `write(2)`.
//! The queue holds at most 16 MiB and 64 lines, and allocates only for lines actually queued.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

use crate::framing::QueueError;

#[derive(Debug)]
pub struct WriteQueue {
    inner: Mutex<WriteInner>,
    wake: Condvar,
    max_bytes: usize,
    max_jobs: usize,
}

#[derive(Debug)]
struct WriteInner {
    lines: VecDeque<Vec<u8>>,
    bytes: usize,
    /// Open accepts writes. Finishing drains the current queue and closes stdin. Closed drops.
    state: WriteState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteState {
    Open,
    Finishing,
    Closed,
}

#[derive(Debug)]
pub struct WriteItem {
    pub bytes: usize,
    pub line: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteStats {
    pub lines: usize,
    pub bytes: usize,
    pub capacity: usize,
}

impl WriteQueue {
    pub fn new(max_bytes: usize, max_jobs: usize) -> Self {
        Self {
            inner: Mutex::new(WriteInner { lines: VecDeque::new(), bytes: 0, state: WriteState::Open }),
            wake: Condvar::new(),
            max_bytes,
            max_jobs,
        }
    }

    pub fn enqueue(&self, line: Vec<u8>) -> Result<(), QueueError> {
        let mut inner = self.inner.lock().expect("writer queue mutex poisoned");
        if inner.state != WriteState::Open {
            return Err(QueueError::Closed);
        }
        if inner.lines.len() >= self.max_jobs || inner.bytes.saturating_add(line.len()) > self.max_bytes {
            return Err(QueueError::Full);
        }
        inner.bytes += line.len();
        inner.lines.push_back(line);
        self.wake.notify_one();
        Ok(())
    }

    /// Stop accepting new lines, but let the writer drain what is already queued and then close stdin.
    pub fn finish(&self) {
        let mut inner = self.inner.lock().expect("writer queue mutex poisoned");
        if inner.state == WriteState::Open {
            inner.state = WriteState::Finishing;
        }
        self.wake.notify_all();
    }

    /// Drop queued lines and close immediately (used after a kill or a write error).
    pub fn stop(&self) {
        let mut inner = self.inner.lock().expect("writer queue mutex poisoned");
        inner.state = WriteState::Closed;
        inner.lines.clear();
        inner.bytes = 0;
        self.wake.notify_all();
    }

    pub fn pop(&self) -> Option<WriteItem> {
        let mut inner = self.inner.lock().expect("writer queue mutex poisoned");
        loop {
            if let Some(line) = inner.lines.pop_front() {
                // The bytes stay counted until `complete`, so the cap includes the in-flight write.
                return Some(WriteItem { bytes: line.len(), line });
            }
            if inner.state != WriteState::Open {
                return None;
            }
            inner = self.wake.wait(inner).expect("writer queue mutex poisoned");
        }
    }

    pub fn complete(&self, bytes: usize) {
        let mut inner = self.inner.lock().expect("writer queue mutex poisoned");
        inner.bytes = inner.bytes.saturating_sub(bytes);
        self.wake.notify_all();
    }

    pub fn stats(&self) -> WriteStats {
        let inner = self.inner.lock().expect("writer queue mutex poisoned");
        WriteStats { lines: inner.lines.len(), bytes: inner.bytes, capacity: inner.lines.capacity() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_bytes_and_jobs_without_preallocating() {
        let queue = WriteQueue::new(10, 2);
        assert_eq!(queue.stats().capacity, 0);
        queue.enqueue(vec![1; 10]).unwrap();
        assert_eq!(queue.enqueue(vec![1]), Err(QueueError::Full));
        let item = queue.pop().unwrap();
        queue.complete(item.bytes);
        queue.enqueue(vec![1]).unwrap();
        queue.enqueue(vec![1]).unwrap();
        assert_eq!(queue.enqueue(vec![1]), Err(QueueError::Full));
    }

    #[test]
    fn finishing_drains_then_stops() {
        let queue = WriteQueue::new(100, 4);
        queue.enqueue(vec![1]).unwrap();
        queue.finish();
        assert_eq!(queue.enqueue(vec![2]), Err(QueueError::Closed));
        let item = queue.pop().unwrap();
        assert_eq!(item.line, vec![1]);
        queue.complete(item.bytes);
        assert!(queue.pop().is_none());
    }
}
