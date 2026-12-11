//! F-M2: synthetic launcher -> public EngineClient -> real child pipe. Each launcher is a
//! separate test process with env_clear, so no user HOME is read and no test mutates the shared
//! process environment. The child checks presence/equality only; values never go to stdout.

#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::{ffi::OsStringExt, fs::PermissionsExt};
use std::path::Path;
use std::process::{Command as ProcessCommand, Stdio};
use std::time::{Duration, Instant};

use rf_code_state::{Command, EngineEvent, Generation, Input, OpId, ReplyBody};
use rf_engine_client::{EngineClient, EngineConfig, EngineLimits};

const CASES: [&str; 4] = ["present", "missing", "empty", "non_utf8"];

fn synthetic_value(case: &str, key: &str) -> Option<OsString> {
    match case {
        "present" => Some(format!("/synthetic/{key} with space/../$literal~").into()),
        "missing" => None,
        "empty" => Some(OsString::new()),
        "non_utf8" => {
            let mut bytes = format!("/synthetic/{key}-").into_bytes();
            bytes.push(0xff);
            Some(OsString::from_vec(bytes))
        }
        _ => panic!("unknown synthetic case"),
    }
}

/// Check all 16 independent HOME/CODEX_HOME combinations without reading the launcher's values.
fn check_matrix(home: &str) {
    for codex in CASES {
        let dir = std::env::temp_dir().join(format!("rf-launcher-env-{}-{home}-{codex}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mut launcher = ProcessCommand::new(std::env::current_exe().unwrap());
        launcher
            .args(["--exact", "launcher_engine_environment_fixture", "--ignored", "--test-threads=1"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", &dir)
            .env("RF_ENV_HOME_CASE", home)
            .env("RF_ENV_CODEX_CASE", codex)
            .env("RF_ENV_TEST_ROOT", &dir)
            // These synthetic sentinels must not cross the production allowlist.
            .env("OPENAI_API_KEY", "synthetic-not-a-secret")
            .env("HTTPS_PROXY", "synthetic-not-a-proxy")
            .env("RF_ENV_UNAPPROVED", "synthetic-marker")
            // Even failure output is suppressed: evidence is only case labels and pass/fail.
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (key, case) in [("HOME", home), ("CODEX_HOME", codex)] {
            if let Some(value) = synthetic_value(case, key) {
                launcher.env(key, value);
            }
        }
        let mut child = launcher.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let success = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status.success();
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                break false;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        fs::remove_dir_all(&dir).unwrap();
        assert!(success, "launcher/child equality or presence check failed: HOME={home}, CODEX_HOME={codex}");
    }
}

#[test]
fn launcher_home_present() {
    check_matrix("present");
}

#[test]
fn launcher_home_missing() {
    check_matrix("missing");
}

#[test]
fn launcher_home_empty() {
    check_matrix("empty");
}

#[test]
fn launcher_home_non_utf8() {
    check_matrix("non_utf8");
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The shell compares raw OS bytes, including 0xff, and emits only a fixed JSON-RPC response.
fn presence_check(key: &str, case: &str) -> String {
    match case {
        "missing" => format!("[ \"${{{key}+x}}\" != x ] || exit 71\n"),
        "present" | "empty" | "non_utf8" => {
            let expected = match case {
                "present" => shell_quote(&format!("/synthetic/{key} with space/../$literal~")),
                "empty" => "''".into(),
                "non_utf8" => format!("'/synthetic/{key}-'$(printf '\\377')"),
                _ => unreachable!(),
            };
            format!("[ \"${{{key}+x}}\" = x ] && [ \"${key}\" = {expected} ] || exit 72\n")
        }
        _ => panic!("unknown synthetic case"),
    }
}

#[test]
#[ignore = "only invoked by the synthetic env-cleared launchers above"]
fn launcher_engine_environment_fixture() {
    // Only test labels/paths are read here, never HOME or CODEX_HOME in the launcher.
    let home = std::env::var("RF_ENV_HOME_CASE").unwrap();
    let codex = std::env::var("RF_ENV_CODEX_CASE").unwrap();
    let root = std::env::var_os("RF_ENV_TEST_ROOT").unwrap();
    let dir = Path::new(&root);
    let helper = dir.join("fake-engine.sh");
    let mut script = "#!/bin/sh\nset -eu\n".to_owned();
    script.push_str(&presence_check("HOME", &home));
    script.push_str(&presence_check("CODEX_HOME", &codex));
    for key in [
        "RF_ENV_HOME_CASE",
        "RF_ENV_CODEX_CASE",
        "RF_ENV_TEST_ROOT",
        "RF_ENV_UNAPPROVED",
        "OPENAI_API_KEY",
        "HTTPS_PROXY",
    ] {
        script.push_str(&presence_check(key, "missing"));
    }
    script.push_str(
        r#"[ "$PATH" = '/usr/bin:/bin' ] || exit 73
IFS= read -r line
id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id"
while IFS= read -r line; do :; done
"#,
    );
    fs::write(&helper, script).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let limits = EngineLimits { request_timeout: Duration::from_secs(2), ..EngineLimits::default() };
    let mut client = EngineClient::spawn(EngineConfig::for_test(helper, dir, Generation(1), limits)).unwrap();
    let events = client.take_events().unwrap();
    client.send(Command::Initialize { generation: Generation(1), op: OpId(1) }).unwrap();
    let reply = events.recv_timeout(Duration::from_secs(3));
    // Shutdown/join before asserting even if the child rejected the environment.
    let report = client.shutdown(Duration::from_secs(2));
    assert!(matches!(
        reply,
        Ok(Input::Engine {
            generation: Generation(1),
            event: EngineEvent::Reply { op: OpId(1), result: Ok(ReplyBody::Initialized) },
        })
    ));
    assert_eq!(report.joined_threads, 5);
}
