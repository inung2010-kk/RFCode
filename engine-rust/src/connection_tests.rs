// ADR 0005 §5.4 L1c and the single lock check, in-crate: the active connection is put on a locked kind
// directly, which only this cfg(test) module can do (GUARD3 #59 LOW: no JSON-RPC or env path).

use super::*;

struct Never;
impl Model for Never {
    fn open(&self, _: &str) -> crate::prompt::Opening {
        unreachable!("a model was opened")
    }
}

#[derive(Default)]
struct Counting(Rc<Cell<u32>>);
impl Opener for Counting {
    fn build(&self, _: Kind, _: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str> {
        self.0.set(self.0.get() + 1);
        Ok(Rc::new(Never))
    }
}

fn conns() -> (Rc<Connections>, Rc<Cell<u32>>) {
    let n = Rc::new(Cell::new(0));
    (Connections::new(Box::new(Counting(n.clone()))), n)
}

fn force_active(c: &Connections, kind: Kind) {
    *c.active.borrow_mut() = Some(Active { kind, params: Map::new(), state: Ok(()) });
}

#[test]
fn l1c_a_turn_on_a_locked_active_kind_is_refused_without_building() {
    for kind in [Kind::ClaudeCode, Kind::CodexAppServer] {
        let (c, built) = conns();
        force_active(&c, kind);
        assert_eq!(c.picker()().err(), Some(LOCKED), "{kind:?}");
        assert_eq!(built.get(), 0, "{kind:?}");
    }
}

#[test]
fn every_locked_path_refuses_before_the_opener() {
    let (c, built) = conns();
    for k in ["claude_code", "codex_app_server"] {
        let (s, changed) = c.set(Some(json!({"kind": k, "params": {}})));
        assert_eq!((s["code"].as_str(), changed), (Some(LOCKED), false));
        assert_eq!(c.disconnect(Some(json!({"kind": k}))).0["code"], LOCKED);
    }
    assert_eq!(c.chatgpt(Some(Kind::CodexAppServer))["code"], LOCKED);
    assert_eq!(built.get(), 0);
    assert_eq!(c.status(), json!({"seq": 0, "kind": null, "state": "none"}));
}

#[test]
fn an_unlocked_kind_is_built_on_set_and_on_every_turn() {
    let (c, built) = conns();
    let (s, changed) = c.set(Some(json!({"kind": "byok", "params": {"presetId": "p", "model": "m"}})));
    assert!(changed);
    assert_eq!(s, json!({"seq": 1, "kind": "byok", "state": "ready", "model": "m"}));
    assert!(c.picker()().is_ok());
    assert!(c.picker()().is_ok());
    assert_eq!(built.get(), 3);
    let (s, changed) = c.disconnect(Some(json!({"kind": "byok"})));
    assert_eq!((s, changed), (json!({"seq": 2, "kind": null, "state": "none"}), true));
    assert_eq!(c.picker()().err(), Some("no_connection"));
}

#[test]
fn bad_params_are_refused_and_change_nothing() {
    let (c, built) = conns();
    for p in [
        json!({"kind": "byok"}),
        json!({"kind": "byok", "params": {"model": "m"}}),
        json!({"kind": "byok", "params": {"presetId": "p", "baseUrl": "https://x", "model": "m"}}),
        json!({"kind": "byok", "params": {"presetId": "p", "model": 1}}),
        json!({"kind": "byok", "params": {"presetId": "p", "model": "m", "x": "y"}}),
        json!({"kind": "byok", "params": {"presetId": "p", "model": "m"}, "extra": 1}),
        json!({"kind": "nope", "params": {}}),
        json!([]),
    ] {
        let (s, changed) = c.set(Some(p.clone()));
        assert_eq!((s["code"].as_str(), changed), (Some("invalid_params"), false), "{p}");
    }
    assert_eq!(built.get(), 0);
}
