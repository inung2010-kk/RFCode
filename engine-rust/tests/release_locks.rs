//! GATES 11 (ARCH §3.6, ADR 0005 §5.1): a locked provider can be put in directly only by tests.
//! `Unlocked::for_tests` exists only with `test-support` (a dev-dependency feature) and debug assertions, and
//! the shipped engine opens no locked kind over JSON-RPC or env, whatever the request or the environment says.

use std::io::Write;
use std::process::{Command, Stdio};

const SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
const LOCKED: [&str; 2] = ["claude_code", "codex_app_server"];

fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn the_direct_test_path_is_compiled_only_for_tests() {
    let mut files = Vec::new();
    rust_files(std::path::Path::new(SRC), &mut files);
    let (mut defs, mut makers) = (0, 0);
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        let name = f.strip_prefix(SRC).unwrap().display().to_string().trim_start_matches('/').to_string();
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            if l.contains("fn for_tests(") {
                defs += 1;
                // The gate sits on the item itself: both conditions, nothing that turns it on otherwise.
                let attrs: String = lines[i.saturating_sub(4)..i].concat();
                assert!(
                    attrs.contains(r#"#[cfg(all(feature = "test-support", debug_assertions))]"#),
                    "{name}:{}: for_tests is not behind test-support and debug_assertions",
                    i + 1
                );
            }
            // Outside tests only `open_kind` makes an `Unlocked`; nothing in src calls the test path.
            let test_file = name.ends_with("_tests.rs");
            assert!(test_file || l.contains("fn for_tests(") || !l.contains("for_tests("), "{name}:{}: {l}", i + 1);
            if !test_file && l.contains("Unlocked {") && !l.contains("struct Unlocked") && !l.contains("impl") {
                makers += 1;
                assert_eq!(name, "connection.rs", "{name}:{}: an Unlocked made outside connection.rs", i + 1);
            }
        }
    }
    assert_eq!(defs, 1, "one for_tests");
    assert!(makers >= 1, "open_kind makes the proof");
    // The feature is off by default and turned on only by this crate's own dev-dependency.
    let toml = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    assert!(!toml.contains("default ="), "no default features");
    let on: Vec<&str> = toml.lines().filter(|l| l.contains("\"test-support\"")).collect();
    assert_eq!(on, [r#"rf-engine = { path = ".", features = ["test-support"] }"#]);
    let dev = toml.split("[dev-dependencies]").nth(1).unwrap().split("\n[").next().unwrap();
    assert!(dev.contains(on[0]), "test-support only from [dev-dependencies]");
}

fn release_engine() -> std::path::PathBuf {
    // The same build as release_strings.rs (shared target dir; cargo serialises the two).
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("e17c-release");
    let st = Command::new(env!("CARGO"))
        .args(["build", "--release", "--locked", "--bin", "rf-engine", "--manifest-path"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .env("CARGO_TARGET_DIR", &dir)
        .env_remove("RF_ENGINE_DEV_UNLOCK")
        .status()
        .unwrap();
    assert!(st.success(), "release build failed");
    dir.join("release/rf-engine")
}

#[test]
fn the_release_engine_opens_no_locked_kind_over_json_rpc_or_env() {
    let bin = release_engine();
    let home = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("gates11-home");
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    // A locked kind saved earlier is not restored either.
    let saved = home.join("Library/Application Support/RF Code/engine");
    std::fs::create_dir_all(&saved).unwrap();
    std::fs::write(saved.join("connection.json"), br#"{"kind":"codex_app_server","params":{}}"#).unwrap();
    let mut calls = vec![];
    for k in LOCKED {
        for params in [
            serde_json::json!({"kind": k, "params": {}}),
            serde_json::json!({"kind": k, "params": {}, "unlocked": true}),
            serde_json::json!({"kind": k, "params": {"forTests": "1", "unlock": k}}),
            serde_json::json!({"kind": k.to_uppercase(), "params": {}}),
        ] {
            calls.push(("_rf/setConnection", params));
        }
        calls.push(("_rf/login", serde_json::json!({"kind": k})));
    }
    calls.push(("_rf/listConnections", serde_json::json!({})));
    let mut input = String::from(r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}"#);
    input.push('\n');
    for (i, (m, p)) in calls.iter().enumerate() {
        input += &format!("{}\n", serde_json::json!({"jsonrpc": "2.0", "id": i + 1, "method": m, "params": p}));
    }
    let mut cmd = Command::new(&bin);
    cmd.env_clear().env("HOME", &home).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    // Every env name that could look like a switch: none is read by the shipped engine.
    for (k, v) in [
        ("RF_ENGINE_DEV_UNLOCK", "claude_code,codex_app_server"),
        ("RF_ENGINE_DEV_UNLOCK", "claude_code"),
        ("RF_ENGINE_TEST_SUPPORT", "1"),
        ("RF_ENGINE_UNLOCK", "codex_app_server"),
        ("RUST_TEST", "1"),
    ] {
        cmd.env(k, v);
    }
    let mut p = cmd.spawn().unwrap();
    p.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = String::from_utf8(p.wait_with_output().unwrap().stdout).unwrap();
    let mut answers = vec![serde_json::Value::Null; calls.len()];
    for l in out.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()) {
        if let Some(i) = l["id"].as_u64().filter(|i| *i > 0) {
            answers[i as usize - 1] = l;
        }
    }
    for (i, ((m, p), a)) in calls.iter().zip(&answers).enumerate() {
        assert!(!a.is_null(), "{i}: no answer to {m} {p}");
        if *m == "_rf/listConnections" {
            for k in LOCKED {
                let row = a["result"]["kinds"].as_array().unwrap().iter().find(|r| r["kind"] == k).unwrap();
                assert_eq!((&row["available"], &row["locked"]), (&false.into(), &"release_gate".into()), "{k}");
            }
            // The saved codex choice was not opened at start (restored as an error, or dropped).
            assert_ne!(a["result"]["active"]["state"], "ready", "{a}");
            continue;
        }
        // Refused: a JSON-RPC error, or a Status that is not ready; the plain request says why.
        let ok = a["error"].is_object() || a["result"]["state"] != "ready";
        assert!(ok, "{i}: {m} {p} -> {a}");
        if *m == "_rf/setConnection"
            && LOCKED.iter().any(|k| p["kind"] == *k)
            && p.as_object().unwrap().len() == 2
            && p["params"] == serde_json::json!({})
        {
            assert_eq!(a["result"]["code"], "connection_locked", "{i}: {a}");
        }
    }
    std::fs::remove_dir_all(&home).unwrap();
}
