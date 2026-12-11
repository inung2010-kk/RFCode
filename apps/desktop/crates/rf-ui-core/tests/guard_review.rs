use rf_native_review::{Binding, Choice, Content};
use rf_ui_core::{
    Controller,
    dto::*,
    projection::{Envelope, Snapshot, UiEvent},
    runtime::{NativeHost, Runtime},
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
fn snapshot(e: Envelope) -> Snapshot {
    match e.event {
        UiEvent::Snapshot { snapshot } => *snapshot,
        _ => panic!("snapshot"),
    }
}
fn context(s: &Snapshot, n: u64, target: Handle) -> ActionContext {
    ActionContext {
        view_epoch: Decimal(1),
        client_action_id: Token::new(&format!("{}.{n}", s.replay_namespace.as_str())).unwrap(),
        target_handle: target,
        revision: s.revision,
    }
}
#[test]
fn guard_disconnect_must_allow_a_new_safety_attempt_after_terminal_and_connection_generation_change() {
    let mut c = Controller::new(1, 0);
    c.attach(1, AttachRequest { protocol_version: 1 }).unwrap();
    let first = c.native_safety(true).expect("first native disconnect");
    c.complete(first.op_id, Outcome::Completed, None);
    // A folder switch advances the connection lifetime; no actual engine is run.
    let folder = rf_code_state::Folder {
        path: "/synthetic-project".into(),
        identity: rf_code_state::FolderIdentity {
            dev: "1".into(),
            ino: "2".into(),
            birth_sec: "3".into(),
            birth_nsec: 0,
        },
    };
    c.reduce(rf_code_state::Input::OpenFolder { folder, now_ms: 1 });
    c.reduce(rf_code_state::Input::SavesFlushed { ok: true });
    assert!(c.state.generation().0 > 0, "synthetic new engine lifetime");
    assert!(c.native_safety(true).is_some(), "terminal native Disconnect slot blocks a later lifetime forever");
}
#[derive(Default)]
struct Host {
    reviews: Mutex<Vec<(Handle, Binding)>>,
}
impl NativeHost for Host {
    fn review(&self, id: Handle, b: Binding, _: Content) -> bool {
        self.reviews.lock().unwrap().push((id, b));
        true
    }
    fn close_review(&self, _: Binding) {}
    fn pick_project(&self, _: Handle) -> bool {
        false
    }
    fn open_external(&self, _: &str) -> bool {
        false
    }
    fn events(&self, _: Vec<rf_ui_core::projection::ChannelEnvelope>) {}
    fn shutdown_finished(&self, _: bool) {}
}
fn observe(r: &Runtime) -> Snapshot {
    snapshot(r.resync(1, ResyncRequest { view_epoch: Decimal(1), attach_generation: Decimal(1) }).unwrap())
}
fn wait(mut condition: impl FnMut() -> bool) {
    let at = Instant::now();
    while !condition() {
        assert!(at.elapsed() < Duration::from_secs(3), "bounded wait");
        std::thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn guard_second_native_presentation_failure_must_not_orphan_the_first_review() {
    let root = std::env::temp_dir().join(format!("guard-g5-native-{}", std::process::id()));
    let host = Arc::new(Host::default());
    let r =
        Runtime::start(1, root.join("data"), root.join("empty-home"), Box::new(|_, _| Err(())), host.clone()).unwrap();
    r.attach(1, AttachRequest { protocol_version: 1 }).unwrap();
    wait(|| observe(&r).revision.0 >= 2);
    let s = observe(&r);
    let a = r
        .dispatch(1, UiCommand::ConsentReview(ActionRequest { context: context(&s, 1, s.consent_handle) }))
        .op_id()
        .unwrap();
    wait(|| host.reviews.lock().unwrap().len() == 1);
    let s = observe(&r);
    let b = r
        .dispatch(
            1,
            UiCommand::ConversationDelete(ActionRequest { context: context(&s, 2, s.active_conversation_handle) }),
        )
        .op_id()
        .unwrap();
    wait(|| host.reviews.lock().unwrap().len() == 2);
    // The main-thread presenter rejects B as Busy while A remains the actual open panel.
    r.native_failed(b);
    wait(|| observe(&r).operations.iter().any(|o| o.op_id == b && o.terminal.is_some()));
    let binding = host.reviews.lock().unwrap().iter().find(|(id, _)| *id == a).unwrap().1.clone();
    r.native_answer(a, binding, Choice::Dismiss);
    std::thread::sleep(Duration::from_millis(60));
    let terminal = observe(&r).operations.into_iter().find(|o| o.op_id == a).unwrap().terminal;
    r.begin_shutdown();
    wait(|| r.finished());
    assert!(terminal.is_some(), "A remains pending: B overwrote owner.native and its failure cleared A's binding");
}
#[test]
fn guard_recovery_model_keeps_failed_destroy_plan_and_manual_begin_cannot_retry() {
    let mut r = rf_ui_core::recovery::Recovery::new();
    let p = r.begin(false).unwrap();
    assert!(r.created(p.new));
    assert!(r.destroyed(p.old, false, false).is_none());
    assert!(r.begin(true).is_none());
    assert_eq!(r.phase(), rf_ui_core::recovery::Phase::AwaitingDestroy);
}

#[test]
fn guard_required_snapshot_that_cannot_fit_must_not_return_a_full_invoke_snapshot() {
    let mut c = Controller::new(1, 0);
    let s = snapshot(c.attach(1, AttachRequest { protocol_version: 1 }).unwrap());
    for n in 1..=63 {
        let (receipt, _) = c.dispatch(
            1,
            UiCommand::ProjectChoose(ActionRequest { context: context(&s, n, s.window_handle) }),
            n * 2000,
        );
        c.complete(receipt.op_id().unwrap(), Outcome::Completed, None);
    }
    assert_eq!(c.outstanding().1, 63);
    c.drain();
    let response = c.resync(1, ResyncRequest { view_epoch: Decimal(1), attach_generation: Decimal(1) });
    assert!(
        response.is_err(),
        "required snapshot cannot fit count budget, but resync returns the whole snapshot instead of small replacement reply"
    );
}
#[test]
fn guard_late_duplicate_failure_must_not_clear_a_different_current_review() {
    let root = std::env::temp_dir().join(format!("guard-g5-duplicate-{}", std::process::id()));
    let host = Arc::new(Host::default());
    let r =
        Runtime::start(1, root.join("data"), root.join("empty-home"), Box::new(|_, _| Err(())), host.clone()).unwrap();
    r.attach(1, AttachRequest { protocol_version: 1 }).unwrap();
    wait(|| observe(&r).revision.0 >= 2);
    let s = observe(&r);
    let a = r
        .dispatch(1, UiCommand::ConsentReview(ActionRequest { context: context(&s, 1, s.consent_handle) }))
        .op_id()
        .unwrap();
    wait(|| host.reviews.lock().unwrap().len() == 1);
    let ab = host.reviews.lock().unwrap().iter().find(|(id, _)| *id == a).unwrap().1.clone();
    r.native_answer(a, ab, Choice::Dismiss);
    wait(|| observe(&r).operations.iter().any(|o| o.op_id == a && o.terminal.is_some()));
    let s = observe(&r);
    let b = r
        .dispatch(
            1,
            UiCommand::ConversationDelete(ActionRequest { context: context(&s, 2, s.active_conversation_handle) }),
        )
        .op_id()
        .unwrap();
    wait(|| host.reviews.lock().unwrap().len() == 2);
    r.native_failed(a);
    std::thread::sleep(Duration::from_millis(30));
    let bb = host.reviews.lock().unwrap().iter().find(|(id, _)| *id == b).unwrap().1.clone();
    r.native_answer(b, bb, Choice::Dismiss);
    std::thread::sleep(Duration::from_millis(60));
    let terminal = observe(&r).operations.into_iter().find(|o| o.op_id == b).unwrap().terminal;
    r.begin_shutdown();
    wait(|| r.finished());
    assert!(terminal.is_some(), "late Failed(A) cleared live B even though operation A is already terminal");
}

#[test]
fn guard_reject_wrong_binding_then_accept_the_original_review_callback() {
    let root = std::env::temp_dir().join(format!("guard-g5-binding-{}", std::process::id()));
    let host = Arc::new(Host::default());
    let r =
        Runtime::start(1, root.join("data"), root.join("empty-home"), Box::new(|_, _| Err(())), host.clone()).unwrap();
    r.attach(1, AttachRequest { protocol_version: 1 }).unwrap();
    wait(|| observe(&r).revision.0 >= 2);
    let s = observe(&r);
    let a = r
        .dispatch(1, UiCommand::ConsentReview(ActionRequest { context: context(&s, 1, s.consent_handle) }))
        .op_id()
        .unwrap();
    wait(|| host.reviews.lock().unwrap().len() == 1);
    let original = host.reviews.lock().unwrap()[0].1.clone();
    let mut wrong = original.clone();
    wrong.revision += 1;
    r.native_answer(a, wrong, Choice::Dismiss);
    std::thread::sleep(Duration::from_millis(40));
    assert!(observe(&r).operations.iter().find(|o| o.op_id == a).unwrap().terminal.is_none());
    r.native_answer(a, original, Choice::Dismiss);
    wait(|| observe(&r).operations.iter().any(|o| o.op_id == a && o.terminal.is_some()));
    r.native_failed(a);
    r.begin_shutdown();
    wait(|| r.finished());
}
