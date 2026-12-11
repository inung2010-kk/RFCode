//! Shared orchestration for fake and owned process transports. No independent policy decisions.
use super::process::{Frame, OwnedProcess};
use super::{Action, Engine, Error, Phase, RequestKey, UiEvent, QUEUE_MAX};
use std::{collections::BTreeMap, time::Duration};

pub trait Transport {
    fn send(&mut self, ticket: u64, bytes: Vec<u8>) -> Result<(), Error>;
    fn receive(&mut self, wait: Duration) -> Result<Option<Frame>, Error>;
    fn terminate(&mut self) -> Result<(), Error>;
    fn kill(&mut self) -> Result<(), Error>;
    fn join(&mut self, wait: Duration) -> Result<(), Error>;
    fn queued_bytes(&self) -> usize {
        0
    }
    fn observe_descendants(&mut self) -> Result<(), Error> {
        Ok(())
    }
}
impl Transport for OwnedProcess {
    fn send(&mut self, ticket: u64, bytes: Vec<u8>) -> Result<(), Error> {
        OwnedProcess::send(self, ticket, bytes)
    }
    fn receive(&mut self, wait: Duration) -> Result<Option<Frame>, Error> {
        OwnedProcess::receive(self, wait)
    }
    fn terminate(&mut self) -> Result<(), Error> {
        OwnedProcess::terminate(self)
    }
    fn kill(&mut self) -> Result<(), Error> {
        OwnedProcess::kill(self)
    }
    fn join(&mut self, wait: Duration) -> Result<(), Error> {
        OwnedProcess::join(self, wait)
    }
    fn queued_bytes(&self) -> usize {
        self.queued_bytes()
    }
    fn observe_descendants(&mut self) -> Result<(), Error> {
        self.observe_descendants()
    }
}
/// UI drains returned events once. It must render raw strings inertly, and never log form secrets.
pub struct Driver<T: Transport> {
    pub engine: Engine,
    transport: T,
    tickets: BTreeMap<u64, Option<RequestKey>>,
    next: u64,
    joined: bool,
}
impl<T: Transport> Driver<T> {
    pub fn new(engine: Engine, transport: T) -> Self {
        Self { engine, transport, tickets: BTreeMap::new(), next: 0, joined: false }
    }
    /// Production and fake transports share one injected monotonic clock. Read it again
    /// after a blocking receive, so receipt deadlines never use a pre-wait timestamp.
    /// The caller schedules next_deadline, with no idle status polling.
    pub fn step_with_clock(&mut self, mut clock: impl FnMut() -> u64, wait: Duration) -> Result<Vec<UiEvent>, Error> {
        let now = clock();
        self.advance(now)?;
        let mut ui = Vec::new();
        self.flush(now, &mut ui)?;
        if matches!(self.engine.phase(), Phase::Discarded | Phase::Failed) {
            return Ok(ui);
        }
        // Flush may itself have taken time; bound waiting from a fresh clock sample.
        let now = clock();
        // Do not let local transport waiting pass the next absolute engine deadline.
        let wait = wait.min(Duration::from_millis(
            self.engine
                .next_deadline()
                .map_or(wait.as_millis().min(u64::MAX as u128) as u64, |d| d.saturating_sub(now)),
        ));
        let frame = self.transport.receive(wait);
        let now = clock();
        self.advance(now)?;
        match frame {
            Ok(Some(Frame::Line(line))) => {
                let generation = self.engine.generation();
                if let Err(e) = self.engine.receive(generation, &line, now) {
                    self.flush(now, &mut ui)?;
                    return Err(e);
                }
            }
            Ok(Some(Frame::Written(ticket, ok))) => {
                let key = self.tickets.remove(&ticket).ok_or(Error::Protocol)?;
                if let Some(key) = key {
                    self.engine.written(&key, ok, now)?;
                } else if !ok {
                    self.engine.stop(now)?;
                }
            }
            Ok(Some(Frame::Fault(error))) | Err(error) => {
                self.engine.report_and_stop(error, now)?;
            }
            Ok(Some(Frame::Eof)) => {
                self.engine.stop(now)?;
            }
            Ok(None) => {}
        }
        if self.engine.buffered_bytes() + self.transport.queued_bytes() > QUEUE_MAX {
            self.engine.stop(now)?;
            self.flush(now, &mut ui)?;
            return Err(Error::Limit);
        }
        self.flush(now, &mut ui)?;
        Ok(ui)
    }
    // Automatic deadline failures have no user retry path. Preserve the fixed cause and
    // drain bounded cleanup actions instead of returning before flush on every wake.
    fn advance(&mut self, now: u64) -> Result<(), Error> {
        if let Err(error) = self.engine.tick(now) {
            self.engine.report_and_stop(error, now)?;
        }
        Ok(())
    }
    /// Convenience only for instantaneous unit-test steps. Live callers must supply a clock.
    #[cfg(test)]
    pub(super) fn step(&mut self, now: u64, wait: Duration) -> Result<Vec<UiEvent>, Error> {
        self.step_with_clock(|| now, wait)
    }
    fn flush(&mut self, now: u64, ui: &mut Vec<UiEvent>) -> Result<(), Error> {
        while let Some(action) = self.engine.next_action() {
            match action {
                Action::Ui { event } => {
                    if matches!(&event,UiEvent::Activity{method,..} if ["item/started","thread/started","turn/started"].contains(&method.as_str()))
                    {
                        self.transport.observe_descendants()?;
                    }
                    ui.push(event);
                }
                Action::Wire { message, key } => {
                    let ticket = self.next;
                    self.next = self.next.checked_add(1).ok_or(Error::Limit)?;
                    let bytes = serde_json::to_vec(&message).map_err(|_| Error::Protocol)?;
                    if self.tickets.len() >= 512 {
                        return Err(Error::Limit);
                    }
                    if self.transport.send(ticket, bytes).is_err() {
                        if let Some(key) = key {
                            let _ = self.engine.written(&key, false, now);
                        }
                        self.engine.stop(now)?;
                    } else {
                        self.tickets.insert(ticket, key);
                    }
                }
                Action::Terminate => {
                    let _ = self.transport.terminate();
                }
                Action::Kill => {
                    self.transport.kill()?;
                }
                Action::Join => match self.transport.join(Duration::from_millis(super::STEP_MS)) {
                    Ok(()) => {
                        self.joined = true;
                        self.engine.cleaned(true, true, now)?;
                    }
                    Err(Error::CleanupUnverified) => {
                        self.engine.cleanup_unverified(now)?;
                    }
                    Err(Error::Cleanup) => {}
                    Err(e) => return Err(e),
                },
            }
        }
        // Joining may require a later scheduler wake, but never beyond the engine's 2s join cap.
        if self.engine.phase() == Phase::Joining && !self.joined {
            match self.transport.join(Duration::ZERO) {
                Ok(()) => {
                    self.joined = true;
                    self.engine.cleaned(true, true, now)?;
                }
                Err(Error::CleanupUnverified) => {
                    self.engine.cleanup_unverified(now)?;
                }
                Err(Error::Cleanup) => {}
                Err(e) => return Err(e),
            }
            while let Some(action) = self.engine.next_action() {
                if let Action::Ui { event } = action {
                    ui.push(event);
                }
            }
        }
        Ok(())
    }
}
