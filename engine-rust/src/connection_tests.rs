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
    fn build(&self, _: &Unlocked, _: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str> {
        self.0.set(self.0.get() + 1);
        Ok(Rc::new(Never))
    }
}

fn conns(store: Option<PathBuf>) -> (Rc<Connections>, Rc<Cell<u32>>) {
    let n = Rc::new(Cell::new(0));
    (Connections::new(Box::new(Counting(n.clone())), store), n)
}

fn force_active(c: &Connections, kind: Kind) {
    *c.active.borrow_mut() = Some(Active { kind, params: Map::new(), state: Ok(()) });
}

#[test]
fn l1c_a_turn_on_a_locked_active_kind_is_refused_without_building() {
    for kind in [Kind::ClaudeCode, Kind::CodexAppServer] {
        let (c, built) = conns(None);
        force_active(&c, kind);
        assert_eq!(c.picker()().err(), Some(LOCKED), "{kind:?}");
        assert_eq!(built.get(), 0, "{kind:?}");
    }
}

#[test]
fn every_locked_path_refuses_before_the_opener() {
    let (c, built) = conns(None);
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
    let (c, built) = conns(None);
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
    let (c, built) = conns(None);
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

#[test]
fn l1b_restore_of_a_locked_kind_starts_none_and_keeps_the_file() {
    let dir = std::env::temp_dir().join(format!("rf-conn-{}", std::process::id()));
    let path = dir.join("engine/connection.json");
    let saved = r#"{"kind":"claude_code","params":{"model":"m"}}"#;
    write_private(&path, saved.as_bytes()).unwrap();
    let (c, built) = conns(Some(path.clone()));
    assert_eq!(c.status()["state"], "none");
    assert_eq!(built.get(), 0);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);

    // An unlocked kind saved the same way is restored and built once.
    write_private(&path, br#"{"kind":"byok","params":{"baseUrl":"https://x","model":"m"}}"#).unwrap();
    let (c, built) = conns(Some(path.clone()));
    assert_eq!(c.status()["state"], "ready");
    assert_eq!(built.get(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rf-conn-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

const BYOK: &str = r#"{"kind":"byok","params":{"presetId":"p","model":"m"}}"#;

/// GUARD3 #69 M1-2: a failed save is `storage_failed`, and a failed disconnect keeps the active connection.
#[test]
fn a_failed_save_is_storage_failed() {
    let d = tmp("save");
    std::fs::write(d.join("blocker"), "").unwrap();
    let (c, _) = conns(Some(d.join("blocker/engine/connection.json")));
    let (s, changed) = c.set(serde_json::from_str(BYOK).ok());
    assert_eq!((s["state"].as_str(), s["code"].as_str(), changed), (Some("error"), Some("storage_failed"), true));

    let path = d.join("engine/connection.json");
    let (c, _) = conns(Some(path.clone()));
    assert_eq!(c.set(serde_json::from_str(BYOK).ok()).0["state"], "ready");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap(); // remove_file now fails with something other than NotFound
    let (s, changed) = c.disconnect(Some(json!({"kind": "byok"})));
    assert_eq!((s["code"].as_str(), changed), (Some("storage_failed"), false));
    assert_eq!(c.status(), json!({"seq": 1, "kind": "byok", "state": "ready", "model": "m"}));
    std::fs::remove_dir_all(&d).unwrap();
}

/// GUARD3 #69 M1-3: the restore checks the saved params again; a bad file starts `none` without building.
#[test]
fn a_saved_value_that_fails_the_params_check_is_not_restored() {
    let d = tmp("load");
    let path = d.join("engine/connection.json");
    let long = "a".repeat(MAX_FIELD_BYTES + 1);
    for saved in [
        json!({"kind": "byok", "params": {"presetId": "p", "model": "m", "x": "y"}}),
        json!({"kind": "byok", "params": {"presetId": "p", "model": long}}),
        json!({"kind": "byok", "params": {"presetId": "p", "baseUrl": "https://x", "model": "m"}}),
    ] {
        write_private(&path, saved.to_string().as_bytes()).unwrap();
        let (c, built) = conns(Some(path.clone()));
        assert_eq!((c.status()["state"].as_str(), built.get()), (Some("none"), 0), "{saved}");
        assert!(!path.exists(), "GUARD3 #74 L1: a refused saved value is removed: {saved}");
    }
    std::fs::remove_dir_all(&d).unwrap();
}

/// GUARD3 #69 M1-4: the saved file is 0600 in a 0700 folder.
#[cfg(unix)]
#[test]
fn the_saved_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp("mode");
    let path = d.join("engine/connection.json");
    let (c, _) = conns(Some(path.clone()));
    assert_eq!(c.set(serde_json::from_str(BYOK).ok()).0["state"], "ready");
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    std::fs::remove_dir_all(&d).unwrap();
}

/// GUARD3 #69 L2: a base URL with userinfo or a query is `invalid_params` and nothing is saved.
#[test]
fn a_base_url_with_userinfo_or_a_query_is_refused() {
    let d = tmp("url");
    let path = d.join("engine/connection.json");
    let (c, built) = conns(Some(path.clone()));
    for url in ["https://u:p@api.example.com/v1", "https://api.example.com/v1?key=k", "ftp://api.example.com"] {
        let (s, changed) = c.set(Some(json!({"kind": "byok", "params": {"baseUrl": url, "model": "m"}})));
        assert_eq!((s["code"].as_str(), changed, built.get()), (Some("invalid_params"), false, 0), "{url}");
        assert!(!path.exists() && s.to_string().find(url).is_none());
    }
    let (s, _) = c.set(Some(json!({"kind": "byok", "params": {"baseUrl": "http://127.0.0.1:8080/v1", "model": "m"}})));
    assert_eq!(s["state"], "ready");
    std::fs::remove_dir_all(&d).unwrap();
}

/// GUARD3 #69 L1: a leftover temp file (0644) or a link in its place does not keep its mode or get followed.
#[cfg(unix)]
#[test]
fn a_leftover_temp_file_or_link_is_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp("tmpfile");
    let path = d.join("engine/connection.json");
    let tmp_path = path.with_extension("tmp");
    let target = d.join("target");
    std::fs::write(&target, "keep").unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    for leftover in [false, true] {
        if leftover {
            std::os::unix::fs::symlink(&target, &tmp_path).unwrap();
        } else {
            std::fs::write(&tmp_path, "old").unwrap();
            std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        write_private(&path, b"{}").unwrap();
        assert_eq!(std::fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    }
    std::fs::remove_dir_all(&d).unwrap();
}

/// ADR 0005 L1c response contract (GUARD3 #74 M1): through `register`, a turn on a locked active kind gives the
/// app `_rf/error connection_locked` (not `no_connection`), ends with -32603 and builds nothing.
#[tokio::test(flavor = "current_thread")]
async fn l1c_a_locked_turn_tells_the_app_connection_locked() {
    use tokio::io::{duplex, AsyncBufReadExt, AsyncWriteExt, BufReader};
    for kind in [Kind::ClaudeCode, Kind::CodexAppServer] {
        let (c, built) = conns(None);
        force_active(&c, kind);
        let mut e = Engine::new("9.9.9", Default::default(), |_| {});
        register(&mut e, &c);
        let (mut w, ein) = duplex(4096);
        let (eout, cout) = duplex(4096);
        let client = async {
            let mut r = BufReader::new(cout).lines();
            for l in [
                json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": 1}}),
                json!({"jsonrpc": "2.0", "id": 1, "method": "session/prompt",
                       "params": {"sessionId": "s1", "prompt": [{"type": "text", "text": "x"}]}}),
            ] {
                w.write_all(format!("{l}\n").as_bytes()).await.unwrap();
            }
            let mut got: Vec<Value> = vec![];
            while got.last().is_none_or(|v| v["id"] != 1) {
                got.push(serde_json::from_str(&r.next_line().await.unwrap().expect("a line")).unwrap());
            }
            drop(w);
            got
        };
        let run = async { tokio::join!(e.serve(BufReader::new(ein), eout), client).1 };
        let local = tokio::task::LocalSet::new();
        let got = tokio::time::timeout(std::time::Duration::from_secs(10), local.run_until(run)).await.unwrap();
        let error: Vec<&Value> = got.iter().filter(|v| v["method"] == "_rf/error").collect();
        assert_eq!(
            error,
            [&json!({"jsonrpc": "2.0", "method": "_rf/error",
                                   "params": {"code": "connection_locked", "sessionId": "s1"}})],
            "{kind:?}"
        );
        assert_eq!((got.last().unwrap()["error"]["code"].as_i64(), built.get()), (Some(-32603), 0), "{kind:?}");
    }
}

// E-C3: claude_code is detected on every build (§3); a failure is the §5.3 code, and no process stays.
#[cfg(unix)]
#[test]
fn claude_code_build_detects_and_reports_codes() {
    let home = tmp("cc-home");
    std::fs::create_dir_all(&home).unwrap();
    let h = || Some(home.clone().into_os_string());
    assert_eq!(claude_code(h(), &[]).err(), Some("claude_code_not_found"));
    assert_eq!(claude_code(None, &[]).err(), Some("claude_code_failed"));
    // A real binary that is not claude: `--version` answers no x.y.z, so detect ran it and refused it.
    assert_eq!(claude_code(h(), &["/bin/echo"]).err(), Some("claude_code_version_unsupported"));
    let _ = std::fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[test]
fn the_engine_opener_builds_only_claude_code_and_its_turn_says_unsupported() {
    for k in [Kind::Byok, Kind::CodexAppServer] {
        assert_eq!(Unwired.build(&Unlocked { kind: k }, &Map::new()).err(), Some("unsupported"));
    }
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    assert!(matches!(rt.block_on(NotWired.open("x")), Err(OpenError::NotWired)));
}
