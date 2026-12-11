//! Single owner for reducer/client; a second bounded worker owns disk I/O.
use crate::{
    Controller,
    control::{ControlLane, ControlReply, OUTPUT_BYTES},
    controller::{Effect, Work},
    dto::*,
    folders,
    io_worker::{Disk, Job as DiskJob},
    projection::*,
    store,
};
use rf_code_state::{Command, ConvId, EngineEvent, EnginePhase, Generation, Input, OpId, ReplyBody};
use rf_engine_client::{EngineClient, EventReceiver};
use rf_native_review::{Binding, Choice, Content};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub trait NativeHost: Send + Sync + 'static {
    fn review(&self, operation: Handle, binding: Binding, content: Content) -> bool;
    fn close_review(&self, binding: Binding);
    fn pick_project(&self, operation: Handle) -> bool;
    fn open_external(&self, url: &str) -> bool;
    fn events(&self, events: Vec<ChannelEnvelope>);
    fn replace_required(&self) {}
    fn shutdown_finished(&self, verified: bool);
}
pub type EngineFactory = Box<dyn FnMut(Generation, &Path) -> Result<EngineClient, ()> + Send>;
enum Job {
    Failed { operation: Handle },
    Work(Work),
    Native { operation: Handle, binding: Binding, choice: Choice },
    Picked { operation: Handle, path: Option<PathBuf> },
}
struct Pending {
    id: Handle,
    reply: Option<OpId>,
    request: Option<Binding>,
    folder: bool,
    turn: bool,
    native: bool,
    io: usize,
    failure: Option<FailureCode>,
}
impl Pending {
    fn new(id: Handle) -> Self {
        Self { id, reply: None, request: None, folder: false, turn: false, native: false, io: 0, failure: None }
    }
}
pub struct Runtime {
    lane: Arc<ControlLane>,
    core: Arc<Mutex<Controller>>,
    normal: SyncSender<Job>,
    control: SyncSender<Job>,
    closing: Arc<AtomicBool>,
    finished: AtomicBool,
    worker: Mutex<Option<JoinHandle<bool>>>,
    host: Arc<dyn NativeHost>,
    start: Instant,
}
impl Runtime {
    pub fn start(
        window: u64,
        data_root: PathBuf,
        home: PathBuf,
        factory: EngineFactory,
        host: Arc<dyn NativeHost>,
    ) -> std::io::Result<Arc<Self>> {
        let lane = ControlLane::new();
        let core = Arc::new(Mutex::new(Controller::new(window, 0)));
        let (normal, rx) = mpsc::sync_channel(8);
        let (control, priority) = mpsc::sync_channel(8);
        let closing = Arc::new(AtomicBool::new(false));
        let start = Instant::now();
        let disk = Disk::start(data_root)?;
        let runtime = Arc::new(Self {
            lane: lane.clone(),
            core: core.clone(),
            normal,
            control,
            closing: closing.clone(),
            finished: AtomicBool::new(false),
            worker: Mutex::new(None),
            host: host.clone(),
            start,
        });
        let worker = thread::Builder::new().name("rf-ui-owner".into()).spawn(move || {
            Owner {
                lane,
                core,
                rx,
                priority,
                client: None,
                events: None,
                disk,
                home,
                factory,
                host,
                pending: Vec::with_capacity(10),
                native: Vec::with_capacity(8),
                closing,
                start,
                codex_seen: false,
                cleanup_failed: false,
                disk_pending: 0,
                quit_at: None,
                finish_sent: false,
            }
            .run()
        })?;
        *runtime.worker.lock().expect("worker slot") = Some(worker);
        Ok(runtime)
    }
    pub fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }
    pub fn control_attach(&self, window: u64, request: AttachRequest) -> ControlReply {
        self.control_snapshot(true, |c| c.attach(window, request))
    }
    pub fn control_resync(&self, window: u64, request: ResyncRequest) -> ControlReply {
        self.control_snapshot(false, |c| c.resync(window, request))
    }
    fn control_snapshot(
        &self,
        attach: bool,
        build: impl FnOnce(&mut Controller) -> Result<Envelope, RejectCode>,
    ) -> ControlReply {
        let _permit = match self.lane.enter(self.now_ms(), true, attach) {
            Ok(p) => p,
            Err(r) => return r,
        };
        let Ok(mut core) = self.core.lock() else {
            return ControlReply::rejected(RejectCode::Unavailable, ChannelState::ReplaceRequired, None);
        };
        let mut reply = match build(&mut core) {
            Ok(envelope) => ControlReply {
                channel_state: core.channel_state(),
                marker_state: core.marker_state(),
                envelope: Some(Box::new(envelope)),
                code: None,
                retry_after_ms: None,
            },
            Err(code) => ControlReply::rejected(code, core.channel_state(), None),
        };
        if serde_json::to_vec(&reply).map_or(true, |b| b.len() > OUTPUT_BYTES) {
            reply = ControlReply::rejected(RejectCode::Capacity, core.channel_state(), None);
        }
        reply
    }
    pub fn attach(&self, window: u64, request: AttachRequest) -> Result<Envelope, RejectCode> {
        self.core.lock().map_err(|_| RejectCode::Unavailable)?.attach(window, request)
    }
    pub fn channel_ack(&self, window: u64, request: ChannelAckRequest) -> AckReceipt {
        let result = self
            .core
            .lock()
            .map(|mut c| c.channel_ack(window, request))
            .unwrap_or(AckReceipt { acknowledged: false, code: Some(RejectCode::Unavailable) });
        if result.acknowledged {
            self.lane.progress();
        }
        result
    }
    pub fn resync(&self, window: u64, request: ResyncRequest) -> Result<Envelope, RejectCode> {
        self.core.lock().map_err(|_| RejectCode::Unavailable)?.resync(window, request)
    }
    pub fn webview_destroyed(&self) {
        if let Ok(mut c) = self.core.lock() {
            c.webview_destroyed();
        }
        self.lane.destroyed();
    }
    pub fn renderer_suspended(&self) {
        if let Ok(mut c) = self.core.lock() {
            c.renderer_suspended();
        }
    }
    pub fn page(&self, window: u64, request: PageRequest) -> Result<Page, RejectCode> {
        self.core.lock().map_err(|_| RejectCode::Unavailable)?.page(window, request)
    }
    pub fn ack(&self, window: u64, request: AckRequest) -> AckReceipt {
        self.core
            .lock()
            .map(|mut c| c.ack(window, request))
            .unwrap_or(AckReceipt { acknowledged: false, code: Some(RejectCode::Unavailable) })
    }
    pub fn dispatch(&self, window: u64, command: UiCommand) -> OperationReceipt {
        let safety = command.is_safety();
        let Ok(mut core) = self.core.lock() else { return OperationReceipt::rejected(RejectCode::Unavailable) };
        let (receipt, work) = core.dispatch(window, command, self.now_ms());
        drop(core);
        if let Some(work) = work {
            let id = work.op_id;
            let queue = if safety { &self.control } else { &self.normal };
            if queue.try_send(Job::Work(work)).is_err()
                && let Ok(mut c) = self.core.lock()
            {
                c.complete(id, Outcome::Failed, Some(FailureCode::TransportUnavailable));
            }
        }
        receipt
    }
    pub fn native_failed(&self, operation: Handle) {
        self.control_result(operation, Job::Failed { operation });
    }
    pub fn native_answer(&self, operation: Handle, binding: Binding, choice: Choice) {
        self.control_result(operation, Job::Native { operation, binding, choice });
    }
    pub fn picked(&self, operation: Handle, path: Option<PathBuf>) {
        self.control_result(operation, Job::Picked { operation, path });
    }
    pub fn native_safety(&self, disconnect: bool) {
        let work = self.core.lock().ok().and_then(|mut c| c.native_safety(disconnect));
        if let Some(work) = work {
            let operation = work.op_id;
            self.control_result(operation, Job::Work(work));
        }
    }
    fn control_result(&self, operation: Handle, job: Job) {
        if self.control.try_send(job).is_err()
            && let Ok(mut c) = self.core.lock()
        {
            c.complete(operation, Outcome::Failed, Some(FailureCode::TransportUnavailable));
        }
    }
    /// Native quit bypasses all queues/quotas. Joining happens only in a coordinator thread.
    pub fn begin_shutdown(self: &Arc<Self>) {
        if self.closing.swap(true, Ordering::SeqCst) {
            return;
        }
        let runtime = self.clone();
        let _ = thread::Builder::new().name("rf-ui-shutdown".into()).spawn(move || {
            let worker = runtime.worker.lock().ok().and_then(|mut w| w.take());
            let verified = worker.is_some_and(|w| w.join().unwrap_or(false));
            runtime.finished.store(verified, Ordering::Release);
            runtime.host.shutdown_finished(verified);
        });
    }
    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }
}
struct Owner {
    lane: Arc<ControlLane>,
    core: Arc<Mutex<Controller>>,
    rx: Receiver<Job>,
    priority: Receiver<Job>,
    client: Option<EngineClient>,
    events: Option<EventReceiver>,
    disk: Disk,
    home: PathBuf,
    factory: EngineFactory,
    host: Arc<dyn NativeHost>,
    pending: Vec<Pending>,
    native: Vec<(Handle, Binding, bool)>,
    closing: Arc<AtomicBool>,
    start: Instant,
    codex_seen: bool,
    cleanup_failed: bool,
    disk_pending: usize,
    quit_at: Option<Instant>,
    finish_sent: bool,
}
impl Owner {
    fn lock(&self) -> std::sync::MutexGuard<'_, Controller> {
        self.core.lock().expect("controller owner")
    }
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }
    fn pending(&mut self, id: Handle) -> Option<&mut Pending> {
        self.pending.iter_mut().find(|p| p.id == id)
    }
    fn fail(&mut self, id: Handle, code: FailureCode) {
        if let Some(p) = self.pending(id) {
            p.failure = Some(code);
            p.reply = None;
            p.request = None;
            p.folder = false;
            p.turn = false;
            p.native = false;
        }
    }
    fn reduce(&mut self, input: Input, operation: Option<Handle>) {
        let commands = self.lock().reduce(input);
        self.commands(commands, operation);
    }
    fn flush(&self) {
        if self.lane.pending() {
            self.lock().emit_snapshot();
        }
        if self.lock().has_dirty_snapshot()
            && let Ok(_permit) = self.lane.enter(self.now(), false, false)
        {
            self.lock().flush_snapshot();
        }
        if self.lock().channel_state() == ChannelState::ReplaceRequired {
            self.host.replace_required();
        }
        let events = self.lock().drain();
        if !events.is_empty() {
            self.host.events(events);
        }
    }
    fn run(mut self) -> bool {
        self.disk_job(DiskJob::List, None);
        loop {
            if self.closing.load(Ordering::Acquire) && self.quit_at.is_none() {
                self.quit_at = Some(Instant::now());
                let commands = self.lock().begin_shutdown();
                self.commands(commands, None);
                for (_, binding, _) in self.native.drain(..) {
                    self.host.close_review(binding);
                }
                if !self.close_client() {
                    self.cleanup_failed = true;
                }
            }
            let job = self.priority.try_recv().ok().or_else(|| self.rx.try_recv().ok());
            if let Some(job) = job {
                self.job(job);
            }
            if let Some(event) = self.events.as_ref().and_then(|e| e.try_recv().ok()) {
                self.engine(event);
            }
            for _ in 0..32 {
                let Ok(done) = self.disk.rx.try_recv() else { break };
                self.disk_pending = self.disk_pending.saturating_sub(1);
                if let Some(id) = done.operation
                    && let Some(p) = self.pending(id)
                {
                    p.io = p.io.saturating_sub(1);
                    if !done.ok {
                        p.failure = Some(FailureCode::PersistenceFailed);
                    }
                }
                if !done.ok {
                    self.cleanup_failed = true;
                }
                if let Some(input) = done.input {
                    self.reduce(input, None);
                }
                if let Some(p) = done.preferences {
                    self.lock().preferences_saved(p);
                }
            }
            self.check_pending();
            self.flush();
            if let Some(at) = self.quit_at {
                if self.disk_pending == 0 && !self.finish_sent {
                    self.finish_sent = self.disk.tx.try_send(DiskJob::Finish).is_ok();
                }
                if self.finish_sent && self.disk.join_if_finished() {
                    return !self.cleanup_failed && !self.codex_seen && at.elapsed() < Duration::from_secs(30);
                }
                if at.elapsed() >= Duration::from_secs(30) {
                    return false;
                }
            }
            if let Ok(job) = self.priority.recv_timeout(Duration::from_millis(10)) {
                self.job(job);
            }
        }
    }
    fn disk_job(&mut self, job: DiskJob, operation: Option<Handle>) {
        if self.disk.tx.try_send(job).is_ok() {
            self.disk_pending += 1;
            if let Some(id) = operation
                && let Some(p) = self.pending(id)
            {
                p.io += 1;
            }
        } else {
            if let Some(id) = operation {
                self.fail(id, FailureCode::PersistenceFailed);
            }
            self.cleanup_failed = true;
        }
    }
    fn job(&mut self, job: Job) {
        match job {
            Job::Failed { operation } => {
                // Only the still-presenting operation owns this asynchronous failure.
                if self.pending(operation).is_some_and(|p| p.native) {
                    self.native.retain(|(id, _, _)| *id != operation);
                    self.fail(operation, FailureCode::PresentationFailed);
                }
            }
            Job::Work(work) => {
                let id = work.op_id;
                if self.pending.iter().any(|p| p.id == id) {
                    return;
                }
                if self.pending.len() >= 10 {
                    self.lock().complete(id, Outcome::Failed, Some(FailureCode::TransportUnavailable));
                    return;
                }
                self.pending.push(Pending::new(id));
                let kind = work.command.kind();
                let effects = self.lock().execute(work, self.now());
                for effect in effects {
                    match effect {
                        Effect::Domain(commands) => {
                            if kind == OperationKind::TurnStop
                                && self.lock().state.turn().is_some()
                                && let Some(p) = self.pending(id)
                            {
                                p.turn = true;
                            }
                            self.commands(commands, Some(id));
                        }
                        Effect::PickProject { operation } => {
                            if let Some(p) = self.pending(operation) {
                                p.native = true;
                            }
                            if !self.host.pick_project(operation) {
                                self.fail(operation, FailureCode::NativeUnavailable);
                            }
                        }
                        Effect::Review { operation, binding, content } => {
                            let request = matches!(*content, Content::Request(_));
                            if let Some(p) = self.pending(operation) {
                                p.native = true;
                            }
                            if self.native.len() >= 8 {
                                self.fail(operation, FailureCode::PresentationFailed);
                                continue;
                            }
                            // Reservation is bounded and keyed by operation before main-thread dispatch.
                            self.native.push((operation, binding.clone(), request));
                            if !self.host.review(operation, binding, *content) {
                                self.native.retain(|(id, _, _)| *id != operation);
                                self.fail(operation, FailureCode::PresentationFailed);
                            }
                        }
                        Effect::Save { operation, conversation } => self.save(conversation, Some(operation)),
                        Effect::Preferences { operation, preferences } => {
                            self.disk_job(DiskJob::Preferences { operation, preferences }, Some(operation))
                        }
                    }
                }
            }
            Job::Picked { operation, path } => {
                if self.pending(operation).is_none_or(|p| !p.native) {
                    return;
                }
                if let Some(p) = self.pending(operation) {
                    p.native = false;
                }
                if let Some(path) = path {
                    match folders::validate(&path, &self.home) {
                        Ok(folder) => {
                            if let Some(p) = self.pending(operation) {
                                p.folder = true;
                            }
                            self.reduce(Input::OpenFolder { folder, now_ms: self.now() }, Some(operation));
                        }
                        Err(_) => self.fail(operation, FailureCode::StateRejected),
                    }
                } else {
                    self.pending.retain(|p| p.id != operation);
                    self.lock().complete(operation, Outcome::Cancelled, None);
                }
            }
            Job::Native { operation, binding, choice } => {
                if !self.native.iter().any(|(id, b, _)| *id == operation && *b == binding) {
                    return;
                }
                if matches!(choice, Choice::VisitRequestUrl) {
                    let opened = { self.lock().native_request_url(&binding) };
                    if let Ok((input, url)) = opened
                        && self.host.open_external(&url)
                    {
                        self.reduce(input, None);
                    }
                    return;
                }
                let index = self
                    .native
                    .iter()
                    .position(|(id, b, _)| *id == operation && *b == binding)
                    .expect("matched reservation");
                let (_, _, request) = self.native.remove(index);
                if let Some(p) = self.pending(operation) {
                    p.native = false;
                }
                if matches!(choice, Choice::OpenLink) {
                    let link = Handle::new(&binding.handle)
                        .ok()
                        .and_then(|h| self.lock().links.native(h, binding.generation).ok());
                    if !link.is_some_and(|(url, _)| self.host.open_external(&url)) {
                        self.fail(operation, FailureCode::OperationFailed);
                    }
                } else {
                    let dismissed = matches!(choice, Choice::Dismiss);
                    let input = { self.lock().native_input(&binding, choice, self.now()) };
                    match input {
                        Ok(input) => {
                            if request && let Some(p) = self.pending(operation) {
                                p.request = Some(binding);
                            }
                            let commands = self.lock().reduce(input);
                            if !dismissed && !request && commands.is_empty() {
                                self.fail(operation, FailureCode::StateRejected);
                            }
                            self.commands(commands, Some(operation));
                        }
                        Err(_) => self.fail(operation, FailureCode::StateRejected),
                    }
                    if dismissed {
                        self.pending.retain(|p| p.id != operation);
                        self.lock().complete(operation, Outcome::Cancelled, None);
                    }
                }
            }
        }
    }
    fn save(&mut self, id: ConvId, operation: Option<Handle>) {
        let bytes = { self.lock().state.conversation(id).map(store::encode) };
        if let Some(bytes) = bytes {
            self.disk_job(DiskJob::Save { operation, id, bytes }, operation);
        } else if let Some(id) = operation {
            self.fail(id, FailureCode::PersistenceFailed);
        }
    }
    fn commands(&mut self, commands: Vec<Command>, operation: Option<Handle>) {
        let mut queue: VecDeque<Command> = commands.into();
        while let Some(command) = queue.pop_front() {
            match command {
                Command::SaveConversation(id) => self.save(id, operation),
                Command::LoadConversation(id) => self.disk_job(DiskJob::Load { operation, id }, operation),
                Command::DeleteStored(id) => self.disk_job(DiskJob::Delete { operation, id }, operation),
                Command::DeleteAllStored => self.disk_job(DiskJob::DeleteAll { operation }, operation),
                Command::FlushSaves => self.disk_job(DiskJob::Flush, None),
                Command::SpawnEngine { generation, cwd, .. } => {
                    if self.quit_at.is_some() || self.cleanup_failed || self.codex_seen || !self.close_client() {
                        self.cleanup_failed = true;
                        continue;
                    }
                    match (self.factory)(generation, Path::new(&cwd)) {
                        Ok(mut client) => {
                            self.events = client.take_events();
                            self.client = Some(client);
                        }
                        Err(()) => queue.extend(self.lock().reduce(Input::Engine {
                            generation,
                            event: EngineEvent::Stopped(rf_code_state::EngineStop::SpawnFailed),
                        })),
                    }
                }
                Command::ShutdownEngine { generation } => {
                    if self.close_client() {
                        queue.extend(self.lock().reduce(Input::EngineShutDown { generation }));
                    } else {
                        self.cleanup_failed = true;
                        if let Some(id) = operation {
                            self.fail(id, FailureCode::CleanupFailed);
                        }
                    }
                }
                command => {
                    let op = match &command {
                        Command::Prompt { op, .. }
                        | Command::CodexStatus { op, .. }
                        | Command::CodexConsentSet { op, .. }
                        | Command::CodexDismiss { op, .. }
                        | Command::CodexRespond { op, .. }
                        | Command::Disconnect { op, .. } => Some(*op),
                        _ => None,
                    };
                    if let (Some(id), Some(op)) = (operation, op)
                        && let Some(p) = self.pending(id)
                    {
                        p.reply = Some(op);
                    }
                    let ok = self.client.as_mut().is_some_and(|client| client.send(command).is_ok());
                    if !ok && let Some(id) = operation {
                        self.fail(id, FailureCode::TransportUnavailable);
                    }
                }
            }
        }
    }
    fn close_client(&mut self) -> bool {
        self.events.take();
        let Some(mut client) = self.client.take() else { return !self.cleanup_failed };
        let report = client.shutdown(Duration::from_millis(1500));
        report.exit_code.is_some() && report.joined_threads >= 4 && !self.codex_seen
    }
    fn engine(&mut self, input: Input) {
        let reply = match &input {
            Input::Engine { event: EngineEvent::Reply { op, result }, .. } => {
                Some((*op, result.is_ok() && !matches!(result, Ok(ReplyBody::CodexConsent { accepted: false, .. }))))
            }
            _ => None,
        };
        if matches!(input, Input::Engine { event: EngineEvent::Codex(_), .. }) {
            self.codex_seen = true;
        }
        self.reduce(input, None);
        if let Some((op, ok)) = reply {
            for p in &mut self.pending {
                if p.reply == Some(op) {
                    p.reply = None;
                    if !ok {
                        p.failure = Some(FailureCode::StateRejected);
                    }
                }
            }
        }
        let expired: Vec<_> =
            self.native.iter().filter(|(_, b, request)| *request && !self.lock().request_exists(b)).cloned().collect();
        for (operation, binding, _) in expired {
            self.native.retain(|(id, _, _)| *id != operation);
            self.host.close_review(binding);
            if let Some(p) = self.pending(operation) {
                p.native = false;
            }
        }
    }
    fn check_pending(&mut self) {
        {
            let core = self.core.lock().expect("controller owner");
            for p in &mut self.pending {
                if p.folder && matches!(core.state.phase(), EnginePhase::Ready) {
                    p.folder = false;
                }
                if p.folder && matches!(core.state.phase(), EnginePhase::Failed(_)) {
                    p.folder = false;
                    p.failure = Some(FailureCode::StateRejected);
                }
                if p.turn && core.state.turn().is_none() {
                    p.turn = false;
                }
                if p.request.as_ref().is_some_and(|b| !core.request_exists(b)) {
                    p.request = None;
                }
            }
        }
        let ready: Vec<(Handle, Option<FailureCode>)> = self
            .pending
            .iter()
            .filter(|p| p.io == 0 && !p.native && !p.folder && !p.turn && p.reply.is_none() && p.request.is_none())
            .map(|p| (p.id, p.failure))
            .collect();
        self.pending.retain(|p| !ready.iter().any(|(id, _)| *id == p.id));
        for (id, failure) in ready {
            self.lock().complete(id, if failure.is_some() { Outcome::Failed } else { Outcome::Completed }, failure);
        }
    }
}

#[cfg(test)]
mod snapshot_boundary_tests {
    use super::*;
    struct Host;
    impl NativeHost for Host {
        fn review(&self, _: Handle, _: Binding, _: Content) -> bool {
            false
        }
        fn close_review(&self, _: Binding) {}
        fn pick_project(&self, _: Handle) -> bool {
            false
        }
        fn open_external(&self, _: &str) -> bool {
            false
        }
        fn events(&self, _: Vec<ChannelEnvelope>) {}
        fn shutdown_finished(&self, _: bool) {}
    }
    fn saturated() -> Runtime {
        let mut c = Controller::new(1, 0);
        let e = c.attach(1, AttachRequest { protocol_version: 1 }).unwrap();
        let UiEvent::Snapshot { snapshot: s } = e.event else { panic!() };
        for n in 1..=63 {
            let context = ActionContext {
                view_epoch: Decimal(1),
                client_action_id: Token::new(&format!("{}.{n}", s.replay_namespace.as_str())).unwrap(),
                target_handle: s.window_handle,
                revision: s.revision,
            };
            let (receipt, _) = c.dispatch(1, UiCommand::ProjectChoose(ActionRequest { context }), n * 2000);
            c.complete(receipt.op_id().unwrap(), Outcome::Completed, None);
        }
        assert_eq!(c.outstanding().1, 63);
        c.drain();
        let (normal, _) = mpsc::sync_channel(8);
        let (control, _) = mpsc::sync_channel(8);
        Runtime {
            lane: ControlLane::new(),
            core: Arc::new(Mutex::new(c)),
            normal,
            control,
            closing: Arc::new(AtomicBool::new(false)),
            finished: AtomicBool::new(false),
            worker: Mutex::new(None),
            host: Arc::new(Host),
            start: Instant::now(),
        }
    }
    #[test]
    fn controller_fit_failure_returns_only_small_runtime_replacement_reply() {
        for attach in [false, true] {
            let r = saturated();
            let debt = r.core.lock().unwrap().outstanding();
            let reply = if attach {
                r.control_attach(1, AttachRequest { protocol_version: 1 })
            } else {
                r.control_resync(1, ResyncRequest { view_epoch: Decimal(1), attach_generation: Decimal(1) })
            };
            assert!(reply.envelope.is_none());
            assert_eq!(reply.channel_state, ChannelState::ReplaceRequired);
            assert_eq!(reply.code, Some(RejectCode::Capacity));
            assert!(serde_json::to_vec(&reply).unwrap().len() <= 512);
            assert_eq!(r.core.lock().unwrap().outstanding(), debt);
            assert!(r.core.lock().unwrap().drain().is_empty());
        }
    }
}
