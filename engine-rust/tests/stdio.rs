// The real binary over real pipes: the shape the app sees (§2.4).

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_rf-engine");
const INIT: &str = "{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1}}\n";

fn run(input: &[u8]) -> (Vec<serde_json::Value>, String, i32) {
    let mut p = Command::new(BIN).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = p.stdin.take().unwrap();
    let input = input.to_vec();
    let w = std::thread::spawn(move || drop(stdin.write_all(&input)));
    let out = p.wait_with_output().unwrap();
    w.join().unwrap();
    let lines = String::from_utf8(out.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    (lines, String::from_utf8_lossy(&out.stderr).into(), out.status.code().unwrap_or(-1))
}

#[test]
fn answers_initialize_then_exits_0_on_eof() {
    let (lines, _, code) = run(INIT.as_bytes());
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["result"]["agentInfo"]["name"], "rf-engine");
}

#[test]
fn stdout_carries_only_json_rpc_and_garbage_does_not_stop_the_engine() {
    let (lines, err, code) = run(format!("not json\n{{\"jsonrpc\":\"2.0\",\"method\":\"x\"}}\n{INIT}").as_bytes());
    assert_eq!(code, 0);
    let codes: Vec<_> = lines.iter().map(|l| l["error"]["code"].as_i64().unwrap_or(0)).collect();
    assert_eq!(codes, [-32700, 0]);
    assert!(err.lines().all(|l| l.starts_with("rf-engine: ")));
}

#[test]
fn oversized_line_exits_2_with_a_short_note() {
    let (lines, err, code) = run(&vec![b'x'; 8 * 1024 * 1024 + 1]);
    assert_eq!((code, lines.len()), (2, 0));
    assert!(err.len() < 300);
}

#[test]
fn closed_stdout_ends_the_engine_quietly() {
    let mut p = Command::new(BIN).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    drop(p.stdout.take());
    let mut stdin = p.stdin.take().unwrap();
    let _ = stdin.write_all(INIT.repeat(1000).as_bytes());
    drop(stdin);
    assert_eq!(p.wait().unwrap().code(), Some(0));
}

// GUARD #3 MEDIUM-1 carried over: an unread stdout must stall the engine, not grow it.
#[test]
fn unread_stdout_keeps_memory_bounded_and_every_reply_arrives() {
    const N: usize = 300_001;
    let mut p = Command::new(BIN).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = p.stdin.take().unwrap();
    let w = std::thread::spawn(move || stdin.write_all(INIT.repeat(N).as_bytes()).unwrap());
    std::thread::sleep(Duration::from_millis(1500)); // nobody reads stdout yet
    let ps = Command::new("ps").args(["-o", "rss=", "-p", &p.id().to_string()]).output().unwrap();
    let rss_kb: u64 = String::from_utf8_lossy(&ps.stdout).trim().parse().unwrap_or(0);
    assert!(rss_kb > 0, "engine still running, i.e. stalled");
    assert!(rss_kb < 20 * 1024, "rss {rss_kb} KiB");
    let mut out = String::new();
    p.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    w.join().unwrap();
    assert_eq!(p.wait().unwrap().code(), Some(0));
    assert_eq!(out.lines().count(), N);
}
