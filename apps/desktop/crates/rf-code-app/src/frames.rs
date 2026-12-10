//! Development-only frame counter (cargo feature `dev-frames`, off in every normal build; G2-N).
//!
//! The root view is not cached, so GPUI calls `AppView::render` once per drawn frame. Each call is
//! one frame here. Nothing runs between frames: no timer, no thread; a report line is printed from
//! the frame that closes a one-second window, so an idle window prints nothing.
//!
//! stderr lines (parsed by the G2-N measurement scripts):
//! `rf-code-app frames t_ms=… frames=… busy_ms=… max_gap_ms=… gaps_over_33ms=…`
//! `rf-code-app turn t_ms=… first_chunk_ms=… done_ms=… agent_bytes=… frames=… busy_ms=… max_gap_ms=…`
//! (`agent_bytes`: length of the turn's last agent message, to check that nothing was lost)
//! `busy_ms` sums frame-to-frame gaps shorter than [`IDLE_GAP`], so idle time does not dilute the
//! rate: fps = frames × 1000 / busy_ms.

use std::time::{Duration, Instant};

/// A gap this long means the window was idle, not that a frame was slow.
const IDLE_GAP: Duration = Duration::from_millis(250);
const WINDOW: Duration = Duration::from_secs(1);
const SLOW: Duration = Duration::from_millis(33);

#[derive(Default)]
struct Window {
    frames: u64,
    busy: Duration,
    max_gap: Duration,
    slow: u64,
}

impl Window {
    fn add(&mut self, gap: Option<Duration>) {
        self.frames += 1;
        if let Some(gap) = gap.filter(|gap| *gap < IDLE_GAP) {
            self.busy += gap;
            self.max_gap = self.max_gap.max(gap);
            if gap > SLOW {
                self.slow += 1;
            }
        }
    }
}

pub struct Frames {
    origin: Instant,
    last: Option<Instant>,
    window_start: Option<Instant>,
    window: Window,
    turn_start: Option<Instant>,
    first_chunk: Option<Duration>,
    turn: Window,
}

impl Frames {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            last: None,
            window_start: None,
            window: Window::default(),
            turn_start: None,
            first_chunk: None,
            turn: Window::default(),
        }
    }

    fn t_ms(&self, at: Instant) -> u128 {
        at.duration_since(self.origin).as_millis()
    }

    /// Call once per `render`.
    #[allow(clippy::print_stderr)]
    pub fn frame(&mut self) {
        let now = Instant::now();
        let gap = self.last.map(|last| now.duration_since(last));
        self.last = Some(now);
        let start = *self.window_start.get_or_insert(now);
        self.window.add(gap);
        if self.turn_start.is_some() {
            self.turn.add(gap);
        }
        if now.duration_since(start) >= WINDOW {
            let w = std::mem::take(&mut self.window);
            eprintln!(
                "rf-code-app frames t_ms={} frames={} busy_ms={} max_gap_ms={} gaps_over_33ms={}",
                self.t_ms(now),
                w.frames,
                w.busy.as_millis(),
                w.max_gap.as_millis(),
                w.slow
            );
            self.window_start = Some(now);
        }
    }

    /// A prompt was sent.
    pub fn turn_started(&mut self) {
        self.turn_start = Some(Instant::now());
        self.first_chunk = None;
        self.turn = Window::default();
    }

    /// The streaming message grew.
    pub fn chunk(&mut self) {
        if let Some(start) = self.turn_start
            && self.first_chunk.is_none()
        {
            self.first_chunk = Some(start.elapsed());
        }
    }

    /// The turn left the streaming phase (finished, stopped, failed).
    #[allow(clippy::print_stderr)]
    pub fn turn_ended(&mut self, agent_bytes: usize) {
        let Some(start) = self.turn_start.take() else { return };
        let now = Instant::now();
        eprintln!(
            "rf-code-app turn t_ms={} first_chunk_ms={} done_ms={} agent_bytes={} frames={} busy_ms={} max_gap_ms={} gaps_over_33ms={}",
            self.t_ms(now),
            self.first_chunk.map_or(-1, |d| d.as_millis() as i64),
            now.duration_since(start).as_millis(),
            agent_bytes,
            self.turn.frames,
            self.turn.busy.as_millis(),
            self.turn.max_gap.as_millis(),
            self.turn.slow
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_gaps_do_not_count_as_busy_time() {
        let mut w = Window::default();
        w.add(None);
        w.add(Some(Duration::from_millis(16)));
        w.add(Some(Duration::from_millis(40)));
        w.add(Some(Duration::from_secs(3)));
        assert_eq!(w.frames, 4);
        assert_eq!(w.busy, Duration::from_millis(56));
        assert_eq!(w.max_gap, Duration::from_millis(40));
        assert_eq!(w.slow, 1);
    }
}
