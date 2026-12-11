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
            // #107 L1: any mention, not only a call (`let f = Unlocked::for_tests;`, `use … as x`).
            assert!(test_file || l.contains("fn for_tests(") || !l.contains("for_tests"), "{name}:{}: {l}", i + 1);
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
    assert!(toml.contains("default = []"), "default features must be explicitly empty");
    let on: Vec<&str> = toml.lines().filter(|l| l.contains("\"test-support\"")).collect();
    assert_eq!(on, [r#"rf-engine = { path = ".", features = ["test-support"] }"#]);
    let dev = toml.split("[dev-dependencies]").nth(1).unwrap().split("\n[").next().unwrap();
    assert!(dev.contains(on[0]), "test-support only from [dev-dependencies]");
}

/// #107 L2: the env names the engine reads, from the source. A new switch has to be added here on purpose.
/// `RF_ENGINE_DEV_UNLOCK` only inside the `dev-unlock` + debug assertions item; the bridge pair only in the
/// Claude Code child; r8.3 permits one opaque vars_os capture, only in LauncherEnvironment::capture.
#[test]
fn the_engine_reads_only_known_env_names() {
    let mut files = Vec::new();
    rust_files(std::path::Path::new(SRC), &mut files);
    let consts = [("ENV_BRIDGE_SOCKET", "RF_BRIDGE_SOCKET"), ("ENV_BRIDGE_KEY", "RF_BRIDGE_KEY")];
    let mut seen = std::collections::BTreeSet::new();
    let mut c2_captures = 0;
    for f in &files {
        let name = f.strip_prefix(SRC).unwrap().display().to_string().trim_start_matches('/').to_string();
        if name.ends_with("_tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(f).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            let code = l.split("//").next().unwrap();
            assert!(!code.contains("use std::env"), "{name}:{}: read env through std::env:: in full", i + 1);
            assert!(!code.contains("option_env!") && !code.contains("vars("), "{name}:{}: {l}", i + 1);
            if code.contains("vars_os(") {
                assert_eq!(name, "provider/codex_c2/mod.rs", "vars_os outside the reviewed C2 capture");
                let before = lines[..i].join("\n");
                let function = before.rsplit("pub fn ").next().unwrap();
                assert!(
                    function.starts_with("capture(generation: u64) -> Self {"),
                    "vars_os outside LauncherEnvironment::capture"
                );
                assert_eq!(code.trim(), "Self { generation, values: std::env::vars_os().collect() }");
                c2_captures += 1;
            }
            for call in ["env::var(", "env::var_os("] {
                let Some(at) = code.find(call) else { continue };
                let arg = code[at + call.len()..].split(')').next().unwrap().trim();
                let env = consts.iter().find(|(c, _)| *c == arg).map_or(arg.trim_matches('"'), |(_, v)| *v);
                if env == "RF_ENGINE_DEV_UNLOCK" {
                    let gate = lines[i.saturating_sub(3)..i].concat();
                    assert!(
                        gate.contains(r#"#[cfg(all(feature = "dev-unlock", debug_assertions))]"#),
                        "{name}:{}",
                        i + 1
                    );
                }
                seen.insert(format!("{name}:{env}"));
            }
        }
    }
    assert_eq!(c2_captures, 1, "exactly one opaque C2 launcher capture");
    let want = [
        "connection.rs:HOME",
        "connection.rs:RF_ENGINE_DEV_UNLOCK",
        "provider/claude_code/child.rs:RF_BRIDGE_KEY",
        "provider/claude_code/child.rs:RF_BRIDGE_SOCKET",
        "provider/codex_cli.rs:HOME",
        "workspace.rs:HOME",
    ];
    assert_eq!(seen.iter().map(String::as_str).collect::<Vec<_>>(), want);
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

/// One release engine run with `env` set (and nothing else but HOME): the answers to `calls`, in order.
fn ask(bin: &std::path::Path, env: &[(&str, &str)], calls: &[(&str, serde_json::Value)]) -> Vec<serde_json::Value> {
    let home = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("gates11-home-{}", env.len()));
    let _ = std::fs::remove_dir_all(&home);
    // A locked kind saved earlier is not restored either.
    let saved = home.join("Library/Application Support/RF Code/engine");
    std::fs::create_dir_all(&saved).unwrap();
    std::fs::write(saved.join("connection.json"), br#"{"kind":"codex_app_server","params":{}}"#).unwrap();
    let mut input = String::from(r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}"#);
    input.push('\n');
    for (i, (m, p)) in calls.iter().enumerate() {
        input += &format!("{}\n", serde_json::json!({"jsonrpc": "2.0", "id": i + 1, "method": m, "params": p}));
    }
    let mut cmd = Command::new(bin);
    cmd.env_clear().env("HOME", &home).envs(env.iter().copied());
    let mut p = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    p.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = String::from_utf8(p.wait_with_output().unwrap().stdout).unwrap();
    let mut answers = vec![serde_json::Value::Null; calls.len()];
    for l in out.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()) {
        if let Some(i) = l["id"].as_u64().filter(|i| *i > 0) {
            answers[i as usize - 1] = l;
        }
    }
    std::fs::remove_dir_all(&home).unwrap();
    answers
}

#[test]
fn the_release_engine_opens_no_locked_kind_over_json_rpc_or_env() {
    let bin = release_engine();
    // (request, the one refusal it must get). #107 L3: each one pinned, not just "not ready".
    let mut calls = vec![];
    for k in LOCKED {
        let refused = |code: &str| {
            let rpc = if code == "invalid_params" { -32602 } else { -32004 };
            serde_json::json!({"code": rpc, "data": {"code": code}})
        };
        calls.push((("_rf/setConnection", serde_json::json!({"kind": k, "params": {}})), refused("connection_locked")));
        // The lock is checked before the params; a bad top-level shape or kind name is refused as it is.
        let unlock = serde_json::json!({"kind": k, "params": {"forTests": "1", "unlock": k}});
        calls.push((("_rf/setConnection", unlock), refused("connection_locked")));
        for p in [
            serde_json::json!({"kind": k, "params": {}, "unlocked": true}),
            serde_json::json!({"kind": k.to_uppercase(), "params": {}}),
        ] {
            calls.push((("_rf/setConnection", p), refused("invalid_params")));
        }
        // Claude login and Codex status are the two locked C1 entry points; Codex has no login.
        if k == "codex_app_server" {
            calls.push((("_rf/codex/status", serde_json::json!({})), refused("connection_locked")));
        } else {
            calls.push((("_rf/login", serde_json::json!({"kind": k})), refused("connection_locked")));
        }
    }
    calls.push((("_rf/listConnections", serde_json::json!({})), serde_json::Value::Null));
    let (reqs, want): (Vec<_>, Vec<_>) = calls.into_iter().unzip();
    // #107 L2: one process per env value (a repeated name would overwrite the earlier one).
    for env in [
        &[][..],
        &[("RF_ENGINE_DEV_UNLOCK", "claude_code")],
        &[("RF_ENGINE_DEV_UNLOCK", "codex_app_server")],
        &[("RF_ENGINE_DEV_UNLOCK", "claude_code,codex_app_server")],
        &[("RF_ENGINE_DEV_UNLOCK", "1"), ("RF_ENGINE_UNLOCK", "codex_app_server"), ("RF_ENGINE_TEST_SUPPORT", "1")],
    ] {
        let answers = ask(&bin, env, &reqs);
        for (i, (((m, p), a), w)) in reqs.iter().zip(&answers).zip(&want).enumerate() {
            assert!(!a.is_null(), "{env:?} {i}: no answer to {m} {p}");
            match *m {
                "_rf/listConnections" => {
                    for k in LOCKED {
                        let rows = a["result"]["kinds"].as_array().unwrap();
                        let row = rows.iter().find(|r| r["kind"] == k).unwrap();
                        let got = (&row["available"], &row["locked"]);
                        assert_eq!(got, (&false.into(), &"release_gate".into()), "{env:?} {k}");
                    }
                    // The saved codex choice was not opened at start (restored as an error, or dropped).
                    assert_ne!(a["result"]["active"]["state"], "ready", "{env:?} {a}");
                }
                // A JSON-RPC error for every locked control; no Status, no seq bump, nothing opened.
                _ => {
                    let got = serde_json::json!({"code": a["error"]["code"], "data": a["error"]["data"]});
                    assert_eq!(&got, w, "{env:?} {i}: {m} {p} -> {a}");
                }
            }
        }
    }
}
