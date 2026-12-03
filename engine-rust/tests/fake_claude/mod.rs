//! Shared by the bridge tests: this code plays `claude`, reading its children's commands out of the
//! real `process::argv` and giving them the real `process::env`.

use rf_engine::provider::claude_code::process::{argv, env, Session};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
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

/// A fake client holding the key, talking to the socket directly (T7b): one request, one reply.
/// `Null` when there is no socket.
pub fn raw(sock: &Path, key: &str, mut req: Value) -> Value {
    req["key"] = key.into();
    let Ok(mut c) = UnixStream::connect(sock) else { return Value::Null };
    writeln!(c, "{req}").unwrap();
    let mut line = String::new();
    BufReader::new(c).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// What our PreToolUse hook sends for one call.
pub fn hook_req(id: &str, tool: &str, input: &Value) -> Value {
    json!({"kind": "hook", "tool_name": tool, "tool_input": input, "tool_use_id": id})
}
