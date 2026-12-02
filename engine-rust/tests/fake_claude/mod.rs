//! Shared by the bridge tests: this code plays `claude`, reading its children's commands out of the
//! real `process::argv` and giving them the real `process::env`.

use rf_engine::provider::claude_code::process::{argv, env, Session};
use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const SID: &str = "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b";

/// A short socket folder: `sun_path` holds about 104 bytes.
pub fn dir(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = PathBuf::from(format!("/tmp/rfb-{}-{name}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// The command and args `claude` would run for `which` (`hook` or `mcp`), taken from the real argv.
pub fn command(which: &str) -> (String, Vec<String>) {
    let a = argv(Path::new(env!("CARGO_BIN_EXE_rf-engine")), Session::New(SID)).unwrap();
    let after = |flag: &str| serde_json::from_str::<Value>(&a[a.iter().position(|x| x == flag).unwrap() + 1]).unwrap();
    let c = match which {
        "hook" => after("--settings")["hooks"]["PreToolUse"][0]["hooks"][0].clone(),
        _ => after("--mcp-config")["mcpServers"]["rfcode"].clone(),
    };
    let args = c["args"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_owned()).collect();
    (c["command"].as_str().unwrap().to_owned(), args)
}

pub fn child_env(sock: &Path, key: &str) -> Vec<(OsString, OsString)> {
    env([("PATH".into(), "/usr/bin:/bin".into())], sock, key)
}
