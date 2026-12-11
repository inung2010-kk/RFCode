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

const SHIPPED: &[u8] = include_bytes!("../presets/presets.json");

/// The shipped presets file, once per test process (E13b): a preset connection needs it.
fn shipped() -> PathBuf {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let p = std::env::temp_dir().join(format!("rf-conn-presets-{}/presets.json", std::process::id()));
    ONCE.call_once(|| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, SHIPPED).unwrap();
    });
    p
}

fn conns(store: Option<PathBuf>) -> (Rc<Connections>, Rc<Cell<u32>>) {
    let n = Rc::new(Cell::new(0));
    (Connections::with_presets(Box::new(Counting(n.clone())), store, Some(shipped())), n)
}

fn force_active(c: &Connections, kind: Kind) {
    *c.active.borrow_mut() = Some(Active { kind, params: Map::new(), state: Ok(()) });
}

#[test]
fn capabilities_are_a_closed_c1_snapshot() {
    let (c, _) = conns(None);
    let value = c.capabilities();
    assert_eq!(value["version"], 1);
    let rows = value["kinds"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    for row in rows {
        assert_eq!(row["canLogin"], false, "{row}");
        assert_eq!(row["canChat"], false, "{row}");
        assert_eq!(row["executionPolicy"], "disabled", "{row}");
        assert!(row.get("tools").is_none(), "{row}");
    }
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
        let (s, changed, refused) = c.set(Some(json!({"kind": k, "params": {}})));
        assert_eq!((s["code"].as_str(), changed, refused), (Some(LOCKED), false, Some(LOCKED)));
        assert_eq!(c.disconnect(Some(json!({"kind": k}))).2, Some(LOCKED));
    }
    assert_eq!(c.chatgpt(Some(Kind::CodexAppServer))["code"], LOCKED);
    assert_eq!(built.get(), 0);
    assert_eq!(c.status(), json!({"seq": 0, "kind": null, "state": "none"}));
}

#[test]
fn an_unlocked_kind_is_built_on_set_and_on_every_turn() {
    let (c, built) = conns(None);
    let (s, changed, refused) = c.set(Some(json!({"kind": "preset", "params": {"presetId": "openai", "model": "m"}})));
    assert!(changed && refused.is_none());
    assert_eq!(s, json!({"seq": 1, "kind": "preset", "state": "ready", "model": "m"}));
    assert!(c.picker()().is_ok());
    assert!(c.picker()().is_ok());
    assert_eq!(built.get(), 3);
    let (s, changed, refused) = c.disconnect(Some(json!({"kind": "preset"})));
    assert_eq!((s, changed, refused), (json!({"seq": 2, "kind": null, "state": "none"}), true, None));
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
        // E13c: a preset is its own kind; `byok` takes only `{baseUrl, model}` and `preset` only `{presetId, model}`.
        json!({"kind": "byok", "params": {"presetId": "openai", "model": "m"}}),
        json!({"kind": "preset", "params": {"baseUrl": "https://api.example.com/v1", "model": "m"}}),
        json!({"kind": "preset", "params": {"presetId": "openai"}}),
        json!({"kind": "preset", "params": {"presetId": "openai", "baseUrl": "https://x", "model": "m"}}),
        json!({"kind": "nope", "params": {}}),
        json!([]),
    ] {
        let (s, changed, refused) = c.set(Some(p.clone()));
        assert_eq!(
            (s["code"].as_str(), changed, refused),
            (Some("invalid_params"), false, Some("invalid_params")),
            "{p}"
        );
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

const BYOK: &str = r#"{"kind":"byok","params":{"baseUrl":"https://api.example.com/v1","model":"m"}}"#;

/// GUARD3 #69 M1-2: a failed save is `storage_failed`, and a failed disconnect keeps the active connection.
#[test]
fn a_failed_save_is_storage_failed() {
    let d = tmp("save");
    std::fs::write(d.join("blocker"), "").unwrap();
    let (c, _) = conns(Some(d.join("blocker/engine/connection.json")));
    let (s, changed, refused) = c.set(serde_json::from_str(BYOK).ok());
    assert_eq!(
        (s["state"].as_str(), s["code"].as_str(), changed, refused),
        (Some("error"), Some("storage_failed"), true, None)
    );

    let path = d.join("engine/connection.json");
    let (c, _) = conns(Some(path.clone()));
    assert_eq!(c.set(serde_json::from_str(BYOK).ok()).0["state"], "ready");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap(); // remove_file now fails with something other than NotFound
    let (s, changed, refused) = c.disconnect(Some(json!({"kind": "byok"})));
    assert_eq!((s["code"].as_str(), changed, refused), (Some("storage_failed"), false, Some("storage_failed")));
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
        let (s, changed, refused) = c.set(Some(json!({"kind": "byok", "params": {"baseUrl": url, "model": "m"}})));
        assert_eq!(
            (s["code"].as_str(), changed, refused, built.get()),
            (Some("invalid_params"), false, Some("invalid_params"), 0),
            "{url}"
        );
        assert!(!path.exists() && s.to_string().find(url).is_none());
    }
    let (s, _, refused) =
        c.set(Some(json!({"kind": "byok", "params": {"baseUrl": "http://127.0.0.1:8080/v1", "model": "m"}})));
    assert_eq!((s["state"].as_str(), refused), (Some("ready"), None));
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

/// Records what the opener was given.
#[derive(Default)]
struct Seen(Rc<RefCell<Vec<Map<String, Value>>>>);
impl Opener for Seen {
    fn build(&self, _: &Unlocked, params: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str> {
        self.0.borrow_mut().push(params.clone());
        Ok(Rc::new(Never))
    }
}

/// E13b (#82 LOW): a preset is saved as `{presetId, model}`; its address is looked up on every build and
/// never saved or shown. Unknown ids and a failed integrity check refuse, and a turn or restore reports it.
#[test]
fn a_preset_is_kept_by_id_and_its_address_is_looked_up_on_every_build() {
    let d = tmp("preset");
    let (path, presets) = (d.join("engine/connection.json"), d.join("presets.json"));
    std::fs::write(&presets, SHIPPED).unwrap();
    let seen = Seen::default();
    let log = seen.0.clone();
    let c = Connections::with_presets(Box::new(seen), Some(path.clone()), Some(presets.clone()));
    let set = |id: &str| c.set(Some(json!({"kind": "preset", "params": {"presetId": id, "model": "m"}})));
    for (id, code) in [("nope", "invalid_params"), ("OpenAI", "invalid_params")] {
        assert_eq!((set(id).2, set(id).1), (Some(code), false), "{id}");
    }
    assert!(log.borrow().is_empty() && !path.exists());

    let (s, changed, refused) = set("openai");
    assert_eq!(
        (s, changed, refused),
        (json!({"seq": 1, "kind": "preset", "state": "ready", "model": "m"}), true, None)
    );
    assert!(c.picker()().is_ok());
    let want = json!({"baseUrl": "https://api.openai.com/v1", "model": "m"});
    assert_eq!(log.borrow().iter().map(|m| Value::Object(m.clone())).collect::<Vec<_>>(), [want.clone(), want]);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert_eq!(saved, r#"{"kind":"preset","params":{"model":"m","presetId":"openai"}}"#);
    assert!(!c.list().to_string().contains("https"));

    // The file changes under a running engine: the next turn and the next start refuse; the choice is kept.
    std::fs::write(&presets, [SHIPPED, b"\n"].concat()).unwrap();
    assert_eq!(c.picker()().err(), Some("preset_integrity_failed"));
    assert_eq!(set("openrouter").2, Some("preset_integrity_failed"));
    let (again, built) =
        (Connections::with_presets(Box::new(Counting::default()), Some(path.clone()), Some(presets)), 0);
    assert_eq!((again.status()["code"].as_str(), built), (Some("preset_integrity_failed"), 0));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    // Outside a `.app` there are no presets at all; a direct base URL still works.
    let bare = Connections::with_presets(Box::new(Counting::default()), None, None);
    let preset = json!({"kind": "preset", "params": {"presetId": "openai", "model": "m"}});
    assert_eq!(bare.set(Some(preset)).2, Some("preset_integrity_failed"));
    let direct = json!({"kind": "byok", "params": {"baseUrl": "https://api.example.com/v1", "model": "m"}});
    assert_eq!(bare.set(Some(direct)).0["state"], "ready");
    std::fs::remove_dir_all(&d).unwrap();
}

/// #81 LOW-2: `signedIn` comes from `chatgpt/accounts.json` next to the store, and only `signed_in: true`.
#[test]
fn signed_in_reads_only_the_accounts_file_flag() {
    let d = tmp("signed");
    let (c, _) = conns(Some(d.join("engine/connection.json")));
    let file = d.join("engine/chatgpt/accounts.json");
    assert!(!c.chatgpt_signed_in());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let pad = " ".repeat(MAX_ACCOUNTS_BYTES as usize);
    for (text, want) in [
        (r#"{"accounts":[{"local_id":"a","signed_in":false},{"local_id":"b","signed_in":true}]}"#.to_string(), true),
        (r#"{"accounts":[{"local_id":"a","signed_in":false}]}"#.into(), false),
        (r#"{"accounts":[{"local_id":"a"}]}"#.into(), false),
        (r#"{"accounts":[{"signed_in":"true"}]}"#.into(), false),
        (r#"{"accounts":[]}"#.into(), false),
        ("not json".into(), false),
        (format!(r#"{{"accounts":[{{"signed_in":true}}]}}{pad}"#), false),
    ] {
        std::fs::write(&file, &text).unwrap();
        assert_eq!(c.chatgpt_signed_in(), want, "{}", &text[..text.len().min(80)]);
    }
    assert!(!conns(None).0.chatgpt_signed_in());
    // A locked ChatGPT row has no `signedIn`, even when the file says so; other rows never have it.
    std::fs::write(&file, r#"{"accounts":[{"signed_in":true}]}"#).unwrap();
    let list = c.list();
    for row in list["kinds"].as_array().unwrap() {
        let open = row["kind"] == "codex_app_server" && row["locked"].is_null();
        assert_eq!(row.get("signedIn").is_some(), open, "{row}");
    }
    std::fs::remove_dir_all(&d).unwrap();
}

/// E13c (#82 LOW): a preset saved by E13b as `byok {presetId, model}` starts as `preset`, and the file is
/// rewritten in the new form once. A direct BYOK and anything that fails the check are not touched by it.
#[test]
fn an_old_byok_preset_is_migrated_to_the_preset_kind() {
    let d = tmp("migrate");
    let path = d.join("engine/connection.json");
    write_private(&path, br#"{"kind":"byok","params":{"presetId":"openai","model":"m"}}"#).unwrap();
    let (c, built) = conns(Some(path.clone()));
    assert_eq!(c.status(), json!({"seq": 0, "kind": "preset", "state": "ready", "model": "m"}));
    assert_eq!(built.get(), 1);
    let new = r#"{"kind":"preset","params":{"model":"m","presetId":"openai"}}"#;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), new);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // Starting again reads the new form as it is.
    assert_eq!(conns(Some(path.clone())).0.status()["kind"], "preset");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), new);
    // An unknown id is still migrated (the choice is kept) and reports the build error.
    write_private(&path, br#"{"kind":"byok","params":{"presetId":"gone","model":"m"}}"#).unwrap();
    assert_eq!(conns(Some(path.clone())).0.status()["code"], "invalid_params");
    assert!(std::fs::read_to_string(&path).unwrap().starts_with(r#"{"kind":"preset""#));
    // A direct BYOK is kept as `byok`; a byok with both fields fails the check and is removed (#74 L1).
    let direct = br#"{"kind":"byok","params":{"baseUrl":"https://api.example.com/v1","model":"m"}}"#;
    write_private(&path, direct).unwrap();
    assert_eq!(conns(Some(path.clone())).0.status()["kind"], "byok");
    assert_eq!(std::fs::read(&path).unwrap(), direct);
    write_private(&path, br#"{"kind":"byok","params":{"presetId":"openai","baseUrl":"https://x","model":"m"}}"#)
        .unwrap();
    let (c, built) = conns(Some(path.clone()));
    assert_eq!((c.status()["state"].as_str(), built.get(), path.exists()), (Some("none"), 0, false));
    std::fs::remove_dir_all(&d).unwrap();
}
