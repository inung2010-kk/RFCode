mod support;

use std::fs;
use std::path::Path;
use std::process::{Command as ProcessCommand, Stdio};
use std::time::{Duration, Instant};

use rf_code_state::{
    Command, Decision, EngineEvent, EnginePhase, EngineStop, Failure, FolderStatus, Generation, Input, OpId,
    ReplyError, SendBlock, WorkspaceError,
};
use rf_engine_client::{ClientError, EngineClient, EngineConfig, EngineLimits};
use support::{Harness, TempDir, folder_of, with_workspace, write_script};

const NORMAL: &str = r#"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"s"}}\n' "$id"
      printf '{"jsonrpc":"2.0","method":"_rf/connection","params":{"seq":1,"kind":"claude_code","state":"ready","model":"sample"}}\n'
      ;;
    *'"method":"session/prompt"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}}\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
      ;;
  esac
done
"#;

const APPROVAL_PARAMS: &str = r#"{"sessionId":"s","toolCall":{"toolCallId":"call-7","title":"Write  file","target":"/tmp/a b.txt","contentHash":"sha256:00FFab"},"options":[{"optionId":"allow-1","name":"Allow once","kind":"allow_once"},{"optionId":"always-1","kind":"allow_always"},{"optionId":"reject-1","kind":"reject_once"}]}"#;

fn permission_script(error_after: bool, duplicate: bool) -> String {
    let permission = r#"
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}}\n'
      printf '{"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":%s}\n' '__APPROVAL__'
"#.replace("__APPROVAL__", APPROVAL_PARAMS);
    let duplicate_line = if duplicate {
        "      printf '{\"jsonrpc\":\"2.0\",\"id\":\"perm-1\",\"method\":\"session/request_permission\",\"params\":%s}\\n' '__APPROVAL__'\n".replace("__APPROVAL__", APPROVAL_PARAMS)
    } else {
        String::new()
    };
    let finish = if error_after {
        r#"
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-1,"message":"boom"}}\n' "$id"
"#
        .to_owned()
    } else {
        r#"
      IFS= read -r answer
      printf '%s\n' "$answer" > "$0.capture"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
"#
        .to_owned()
    };
    format!(
        r#"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1}}}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"s"}}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
{permission}{duplicate_line}{finish}
      ;;
  esac
done
"#
    )
}

fn stop_reason(input: &Input) -> EngineStop {
    match input {
        Input::Engine { event: EngineEvent::Stopped(reason), .. } => reason.clone(),
        other => panic!("expected Stopped, got {other:?}"),
    }
}

fn wait_for_pid(path: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "fake child did not write {}", path.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_gone(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let alive = ProcessCommand::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .expect("kill -0");
        if !alive.success() {
            return;
        }
        assert!(Instant::now() < deadline, "process {pid} survived process-group cleanup");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn spawn_error(config: EngineConfig) -> ClientError {
    match EngineClient::spawn(config) {
        Ok(_) => panic!("client spawned with an invalid helper"),
        Err(error) => error,
    }
}

/// Engine ready, the session open, no turn running (G4-A: the phase no longer says the last two).
fn idle(state: &rf_code_state::AppState) -> bool {
    matches!(state.phase(), EnginePhase::Ready)
        && state.session_id().is_some()
        && state.turn().is_none()
        && state.connection_block().is_none()
}

#[test]
fn normal_handshake_prompt_chunk_and_reply() {
    let mut harness = Harness::start("normal", NORMAL, EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), |state| idle(state) && state.connection().is_some());
    assert_eq!(harness.state.connection().map(|status| status.seq), Some(1));
    harness.send_input(Input::SetDraft("hello".into()));
    harness.send_input(Input::Submit { now_ms: 0 });
    harness.pump_until(Duration::from_secs(3), |state| {
        matches!(state.messages().last(), Some(rf_code_state::Message::Agent { text, .. }) if text == "hello")
            && idle(state)
    });
    let report = harness.client.shutdown(Duration::from_millis(500));
    assert_eq!(report.joined_threads, 5);
}

#[test]
fn f5_approval_keeps_raw_params_and_allow_option_id() {
    let mut harness = Harness::start("approval", &permission_script(false, false), EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), idle);
    harness.send_input(Input::SetDraft("go".into()));
    harness.send_input(Input::Submit { now_ms: 0 });
    harness.pump_until(Duration::from_secs(3), |state| state.pending_approval().is_some());
    let pending = harness.state.pending_approval().expect("pending approval").clone();
    assert_eq!(pending.raw_params, APPROVAL_PARAMS);
    assert_eq!(pending.tool_call_id.as_deref(), Some("call-7"));
    assert_eq!(pending.target.as_deref(), Some("/tmp/a b.txt"));
    assert_eq!(pending.content_hash.as_deref(), Some("sha256:00FFab"));
    assert_eq!(pending.options[0].option_id, "allow-1");
    harness.send_input(Input::ResolveApproval { request_id: pending.request_id, decision: Decision::AllowOnce });
    harness.pump_until(Duration::from_secs(3), idle);
    let captured =
        fs::read_to_string(format!("{}.capture", harness.script.display())).expect("capture permission answer");
    assert!(captured.contains("\"optionId\":\"allow-1\""), "{captured}");
    assert!(captured.contains("\"outcome\":\"selected\""), "{captured}");
    harness.client.shutdown(Duration::from_millis(500));
}

#[test]
fn f2_error_response_discards_pending_approval() {
    let mut harness = Harness::start("error", &permission_script(true, false), EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), idle);
    harness.send_input(Input::SetDraft("go".into()));
    harness.send_input(Input::Submit { now_ms: 0 });
    harness.pump_until(Duration::from_secs(3), |state| state.pending_approval().is_some());
    harness.pump_until(Duration::from_secs(3), |state| state.pending_approval().is_none() && idle(state));
    harness.client.shutdown(Duration::from_millis(500));
}

#[test]
fn f5_duplicate_approval_id_fails_closed() {
    let mut harness = Harness::start("duplicate", &permission_script(false, true), EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), idle);
    harness.send_input(Input::SetDraft("go".into()));
    harness.send_input(Input::Submit { now_ms: 0 });
    harness.pump_until(Duration::from_secs(3), |state| {
        matches!(state.phase(), EnginePhase::Failed(Failure::DuplicateRequestId))
    });
    harness.client.shutdown(Duration::from_millis(500));
}

#[test]
fn handshake_error_recovers_to_failed_and_shuts_down() {
    let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-1,"message":"bad handshake"}}\n' "$id"
      ;;
  esac
done
"#;
    let mut harness = Harness::start("handshake", script, EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), |state| {
        matches!(state.phase(), EnginePhase::Failed(Failure::Handshake { .. }))
    });
    harness.client.shutdown(Duration::from_millis(500));
}

#[test]
fn f4_truncated_line_fails_closed() {
    let dir = TempDir::new("truncated");
    let script = write_script(&dir, r#"printf '{"jsonrpc":"2.0","id":0'"#);
    let mut client =
        EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), EngineLimits::default()))
            .unwrap();
    let events = client.take_events().unwrap();
    let input = events.recv_timeout(Duration::from_secs(2)).expect("stopped event");
    assert_eq!(stop_reason(&input), EngineStop::ProtocolViolation);
    client.shutdown(Duration::from_millis(300));
}

#[test]
fn f4_invalid_utf8_and_stdout_noise_fail_closed() {
    for (label, body) in [("utf8", r#"printf '\377\n'"#), ("noise", r#"printf 'not-json\n'"#)] {
        let dir = TempDir::new(label);
        let script = write_script(&dir, body);
        let mut client =
            EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), EngineLimits::default()))
                .unwrap();
        let events = client.take_events().unwrap();
        let input = events.recv_timeout(Duration::from_secs(2)).expect("stopped event");
        assert_eq!(stop_reason(&input), EngineStop::ProtocolViolation, "{label}");
        client.shutdown(Duration::from_millis(300));
    }
}

#[test]
fn f4_oversized_line_fails_closed() {
    let dir = TempDir::new("too-long");
    let script = write_script(&dir, r#"/bin/dd if=/dev/zero bs=8388609 count=1 2>/dev/null"#);
    let mut client =
        EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), EngineLimits::default()))
            .unwrap();
    let events = client.take_events().unwrap();
    let input = events.recv_timeout(Duration::from_secs(5)).expect("stopped event");
    assert_eq!(stop_reason(&input), EngineStop::LineTooLong);
    client.shutdown(Duration::from_millis(300));
}

#[test]
fn abnormal_exit_reports_the_code() {
    let dir = TempDir::new("exit");
    let script = write_script(&dir, "exit 7");
    let mut client =
        EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), EngineLimits::default()))
            .unwrap();
    let events = client.take_events().unwrap();
    let input = events.recv_timeout(Duration::from_secs(2)).expect("stopped event");
    assert_eq!(stop_reason(&input), EngineStop::Exited { code: Some(7) });
    let report = client.shutdown(Duration::from_millis(300));
    assert_eq!(report.exit_code, Some(7));
}

#[test]
fn f4_initialize_timeout_is_a_reply_not_a_hang() {
    let dir = TempDir::new("timeout");
    let script = write_script(&dir, "/bin/sleep 30");
    let limits = EngineLimits { initialize_timeout: Duration::from_millis(100), ..EngineLimits::default() };
    let mut client = EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), limits)).unwrap();
    let events = client.take_events().unwrap();
    client.send(Command::Initialize { generation: Generation(1), op: OpId(1) }).unwrap();
    let input = events.recv_timeout(Duration::from_secs(2)).expect("timeout event");
    match input {
        Input::Engine { event: EngineEvent::Reply { result: Err(ReplyError::Timeout), .. }, .. } => {}
        other => panic!("expected timeout, got {other:?}"),
    }
    client.shutdown(Duration::from_millis(300));
}

#[test]
fn f1_shutdown_kills_the_process_group_and_joins_every_thread() {
    let dir = TempDir::new("hang");
    let script = write_script(&dir, "/bin/sleep 30 & echo $! > \"$0.pid\"; /bin/sleep 30");
    let mut client =
        EngineClient::spawn(EngineConfig::for_test(script.clone(), dir.path(), Generation(1), EngineLimits::default()))
            .unwrap();
    let _events = client.take_events().unwrap();
    client
        .send(Command::Prompt {
            generation: Generation(1),
            op: OpId(1),
            session_id: "s".into(),
            text: "x".repeat(200_000),
        })
        .unwrap();
    let pid_path = format!("{}.pid", script.display());
    let deadline = Instant::now() + Duration::from_secs(2);
    let pid = loop {
        if let Ok(text) = fs::read_to_string(&pid_path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "fake child did not write its pid");
        std::thread::sleep(Duration::from_millis(20));
    };
    let report = client.shutdown(Duration::from_millis(100));
    assert!(report.killed && report.timed_out, "{report:?}");
    assert_eq!(report.joined_threads, 5);
    let alive = ProcessCommand::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .expect("kill -0");
    assert!(!alive.success(), "grandchild {pid} survived process-group shutdown");
}

#[test]
fn f7_child_environment_is_allowlisted_and_queues_are_not_preallocated() {
    let dir = TempDir::new("env");
    let script = write_script(&dir, "/usr/bin/env > \"$0.env\"; /bin/sleep 1");
    let mut client =
        EngineClient::spawn(EngineConfig::for_test(script.clone(), dir.path(), Generation(1), EngineLimits::default()))
            .unwrap();
    let (lines, writes) = client.queue_stats();
    assert_eq!(lines.capacity, 0);
    assert_eq!(writes.capacity, 0);
    let _events = client.take_events().unwrap();
    let env_path = format!("{}.env", script.display());
    let deadline = Instant::now() + Duration::from_secs(2);
    let env = loop {
        if let Ok(env) = fs::read_to_string(&env_path)
            && !env.trim().is_empty()
        {
            break env;
        }
        assert!(Instant::now() < deadline, "fake child did not write its environment");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!env.contains("CARGO_MANIFEST_DIR="), "{env}");
    assert!(!env.contains("RF_POC_ENGINE"), "{env}");
    client.shutdown(Duration::from_millis(300));
}

#[test]
fn f1_crash_with_grandchild_kills_process_group_and_unblocks_shutdown() {
    let dir = TempDir::new("crash-grandchild");
    let script = write_script(&dir, "/bin/sleep 30 &\necho $! > \"$0.pid\"\nexit 1");
    let mut client =
        EngineClient::spawn(EngineConfig::for_test(script.clone(), dir.path(), Generation(1), EngineLimits::default()))
            .unwrap();
    let events = client.take_events().unwrap();
    let input = events.recv_timeout(Duration::from_secs(3)).expect("stopped event");
    assert_eq!(stop_reason(&input), EngineStop::Exited { code: Some(1) });
    let pid_path = format!("{}.pid", script.display());
    let grandchild = wait_for_pid(Path::new(&pid_path));
    let started = Instant::now();
    let report = client.shutdown(Duration::from_millis(150));
    assert!(started.elapsed() < Duration::from_secs(1), "shutdown took {:?}", started.elapsed());
    assert_eq!(report.joined_threads, 5, "{report:?}");
    assert_gone(grandchild);
}

#[test]
fn f1_term_ignoring_grandchild_is_killed_even_after_parent_exits() {
    let dir = TempDir::new("term-grandchild");
    // The grandchild installs its TERM trap and writes the PID only then; the parent waits for
    // that file before exiting. Without this handshake a fast parent exit lets TERM kill the
    // grandchild before the trap exists, so a missing KILL escalation would go unnoticed (G1-R1).
    let body = r#"/bin/sh -c 'trap "" TERM; echo $$ > "$1"; while :; do /bin/sleep 1; done' _ "$0.pid" &
while [ ! -s "$0.pid" ]; do /bin/sleep 0.01; done
exit 1"#;
    let script = write_script(&dir, body);
    let mut client =
        EngineClient::spawn(EngineConfig::for_test(script.clone(), dir.path(), Generation(1), EngineLimits::default()))
            .unwrap();
    let events = client.take_events().unwrap();
    let input = events.recv_timeout(Duration::from_secs(3)).expect("stopped event");
    assert_eq!(stop_reason(&input), EngineStop::Exited { code: Some(1) });
    let pid_path = format!("{}.pid", script.display());
    let grandchild = wait_for_pid(Path::new(&pid_path));
    let started = Instant::now();
    let report = client.shutdown(Duration::from_millis(150));
    assert!(started.elapsed() < Duration::from_secs(1), "shutdown took {:?}", started.elapsed());
    assert_eq!(report.joined_threads, 5, "{report:?}");
    assert_gone(grandchild);
}

#[test]
fn f1_full_event_channel_delivers_backlog_full_and_stops_writer() {
    let dir = TempDir::new("backlog");
    let mut body = String::new();
    for _ in 0..6 {
        body.push_str(
            "printf '{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"s\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"x\"}}}}\\n'\n",
        );
    }
    body.push_str("/bin/sleep 30\n");
    let script = write_script(&dir, &body);
    // G2-N: a full subscription first waits (backpressure); only a consumer that stays away past
    // `event_send_timeout` fail-closes the generation.
    let limits = EngineLimits {
        max_subscription_events: 2,
        event_send_timeout: Duration::from_millis(200),
        ..EngineLimits::default()
    };
    let mut client = EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), limits)).unwrap();
    let events = client.take_events().unwrap();
    // Do not consume while the parser is filling the channel: waiting for the child to be cleaned
    // up proves the third event found the two slots full past the timeout and fail-closed.
    assert_gone(client.pid());
    for _ in 0..2 {
        match events.recv_timeout(Duration::from_secs(2)).expect("buffered event") {
            Input::Engine { event: EngineEvent::AgentChunk { .. }, .. } => {}
            other => panic!("expected buffered chunk, got {other:?}"),
        }
    }
    let input = events.recv_timeout(Duration::from_secs(2)).expect("synthetic backlog stop");
    assert_eq!(stop_reason(&input), EngineStop::BacklogFull);
    let send = client.send(Command::CancelTurn { generation: Generation(1), session_id: "s".into() });
    assert!(matches!(send, Err(ClientError::WriterClosed)), "{send:?}");
    assert_gone(client.pid());
    let report = client.shutdown(Duration::from_millis(300));
    assert_eq!(report.joined_threads, 5, "{report:?}");
}

#[test]
fn f3_shutdown_releases_a_parser_waiting_for_event_room() {
    // G2-N: the parser now waits for room. A consumer that never reads (the UI already closing)
    // must not turn shutdown into a 30 s wait or a hung join.
    let dir = TempDir::new("waiting-parser");
    let body = r#"/usr/bin/awk 'BEGIN { for(i=0;i<200;i++) printf "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"s\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"x\"}}}}\n" }'
/bin/sleep 30"#;
    let script = write_script(&dir, body);
    let limits = EngineLimits {
        max_subscription_events: 2,
        event_send_timeout: Duration::from_secs(30),
        initialize_timeout: Duration::from_millis(100),
        ..EngineLimits::default()
    };
    let mut client = EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), limits)).unwrap();
    let events = client.take_events().unwrap();
    // Wait until the two slots are full: the parser is now blocked in its bounded wait.
    let deadline = Instant::now() + Duration::from_secs(5);
    while client.activity().parser < 3 {
        assert!(Instant::now() < deadline, "parser never reached the full queue");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Probe N3: also block the timer. The child never answers, so the request times out after
    // 100 ms and the timer waits for event room beside the parser.
    client.send(Command::Initialize { generation: Generation(1), op: OpId(1) }).unwrap();
    while client.activity().timer < 1 {
        assert!(Instant::now() < deadline, "timer never fired");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(100));
    let pid = client.pid();
    let started = Instant::now();
    let report = client.shutdown(Duration::from_millis(300));
    // T-N3 (G2N-H2/MN1): `begin_shutdown` must release both waits at once. Without it the parser
    // would hold the joins for the 30 s send timeout, so this bound fails the mutant.
    assert!(started.elapsed() < Duration::from_millis(1500), "shutdown took {:?}", started.elapsed());
    assert_eq!(report.joined_threads, 5, "{report:?}");
    assert_gone(pid);
    // The two queued chunks are still delivered, then the real end (not BacklogFull).
    let mut last = None;
    while let Ok(input) = events.recv_timeout(Duration::from_secs(1)) {
        last = Some(input);
    }
    let last = last.expect("a final stop");
    assert_ne!(stop_reason(&last), EngineStop::BacklogFull, "shutdown is not a backlog failure");
}

/// Five chunks, an optional trailing broken line, then `exit 0`, with two event slots and a
/// consumer that starts 2.6 s late (Probe N2). Returns the chunk texts and the final stop.
fn late_consumer_after_exit(broken_tail: bool) -> (Vec<String>, EngineStop) {
    let dir = TempDir::new(if broken_tail { "late-violation" } else { "late-exit" });
    let mut body = String::new();
    for i in 1..=5 {
        body.push_str(&format!(
            "printf '{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"s\",\"update\":{{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{{\"type\":\"text\",\"text\":\"chunk-{i}\"}}}}}}}}\\n'\n"
        ));
    }
    if broken_tail {
        body.push_str("printf '{broken-json\\n'\n");
    }
    body.push_str("exit 0\n");
    let script = write_script(&dir, &body);
    let limits = EngineLimits {
        max_subscription_events: 2,
        event_send_timeout: Duration::from_secs(30),
        ..EngineLimits::default()
    };
    let mut client = EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), limits)).unwrap();
    let events = client.take_events().unwrap();
    // The child exits at once; the old supervisor cut the parser after a fixed 2 s.
    std::thread::sleep(Duration::from_millis(2600));
    let mut chunks = Vec::new();
    let stop = loop {
        let input = events.recv_timeout(Duration::from_secs(10)).expect("an event or the final stop");
        match input {
            Input::Engine { event: EngineEvent::AgentChunk { text, .. }, .. } => chunks.push(text),
            other => break stop_reason(&other),
        }
    };
    let report = client.shutdown(Duration::from_millis(300));
    assert_eq!(report.joined_threads, 5, "{report:?}");
    (chunks, stop)
}

/// T-N2 (G2N-H2): a consumer that is 2.6 s late still gets all five chunks and the real
/// `ProtocolViolation`; the supervisor must not cut the parser and report a clean exit.
#[test]
fn t_n2_late_consumer_keeps_every_chunk_and_the_protocol_violation() {
    let (chunks, stop) = late_consumer_after_exit(true);
    assert_eq!(chunks, ["chunk-1", "chunk-2", "chunk-3", "chunk-4", "chunk-5"]);
    assert_eq!(stop, EngineStop::ProtocolViolation);
}

/// T-N2, normal case: the same late consumer after a clean exit gets five chunks and `Exited(0)`.
#[test]
fn t_n2_late_consumer_after_a_clean_exit_gets_every_chunk_and_exited_zero() {
    let (chunks, stop) = late_consumer_after_exit(false);
    assert_eq!(chunks, ["chunk-1", "chunk-2", "chunk-3", "chunk-4", "chunk-5"]);
    assert_eq!(stop, EngineStop::Exited { code: Some(0) });
}

#[test]
fn f4_protocol_violation_on_live_child_closes_writer_and_terminates_child() {
    let cases: [(&str, &str, EngineLimits, EngineStop); 2] = [
        ("violation", "printf 'not-json\\n'\n/bin/sleep 30\n", EngineLimits::default(), EngineStop::ProtocolViolation),
        (
            "line-too-long",
            "/bin/dd if=/dev/zero bs=4096 count=1 2>/dev/null\n/bin/sleep 30\n",
            EngineLimits { max_line_bytes: 64, ..EngineLimits::default() },
            EngineStop::LineTooLong,
        ),
    ];
    for (label, body, limits, expected) in cases {
        let dir = TempDir::new(label);
        let script = write_script(&dir, body);
        let mut client =
            EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), limits)).unwrap();
        let events = client.take_events().unwrap();
        let input = events.recv_timeout(Duration::from_secs(3)).expect("stopped event");
        assert_eq!(stop_reason(&input), expected, "{label}");
        let send = client.send(Command::CancelTurn { generation: Generation(1), session_id: "s".into() });
        assert!(matches!(send, Err(ClientError::WriterClosed)), "{label}: {send:?}");
        assert_gone(client.pid());
        let report = client.shutdown(Duration::from_millis(300));
        assert_eq!(report.joined_threads, 5, "{label}: {report:?}");
    }
}

#[test]
fn f4_burst_valid_then_noise_exit_still_reports_protocol_violation() {
    let mut body = String::new();
    for _ in 0..500 {
        body.push_str(
            "printf '{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"s\",\"update\":{\"sessionUpdate\":\"tool_call\"}}}\\n'\n",
        );
    }
    body.push_str("printf 'not-json\\n'\nexit 0\n");
    for run in 0..5 {
        let dir = TempDir::new("burst");
        let script = write_script(&dir, &body);
        let mut client =
            EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), EngineLimits::default()))
                .unwrap();
        let events = client.take_events().unwrap();
        let input = events.recv_timeout(Duration::from_secs(3)).expect("stopped event");
        assert_eq!(stop_reason(&input), EngineStop::ProtocolViolation, "run {run}");
        client.shutdown(Duration::from_millis(300));
    }
}

#[cfg(unix)]
#[test]
fn f7_spawn_rejects_symlink_and_directory_helper() {
    let dir = TempDir::new("invalid-helper");
    let target = write_script(&dir, "exit 0");
    let link = dir.path().join("engine-link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let error = spawn_error(EngineConfig::for_test(&link, dir.path(), Generation(1), EngineLimits::default()));
    assert!(matches!(error, ClientError::InvalidHelper(_)), "symlink: {error:?}");
    let error = spawn_error(EngineConfig::for_test(dir.path(), dir.path(), Generation(1), EngineLimits::default()));
    assert!(matches!(error, ClientError::InvalidHelper(_)), "directory: {error:?}");
}

#[test]
fn client_rejects_wrong_generation_and_replies_method_not_found() {
    let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"s"}}\n' "$id"
      printf '{"jsonrpc":"2.0","id":"srv-1","method":"fs/write_text_file","params":{"path":"/tmp/x"}}\n'
      # The app's G4-C bootstrap requests may come first; keep only the answer to srv-1.
      while IFS= read -r answer; do
        case "$answer" in *'"srv-1"'*) break ;; esac
      done
      printf '%s\n' "$answer" > "$0.capture"
      ;;
  esac
done
"#;
    let mut harness = Harness::start("method-not-found", script, EngineLimits::default());
    // Its bootstrap requests are swallowed by the loop above: wait for the session only.
    harness.pump_until(Duration::from_secs(3), |state| state.session_id().is_some());
    let capture_path = format!("{}.capture", harness.script.display());
    let deadline = Instant::now() + Duration::from_secs(3);
    let capture = loop {
        if let Ok(text) = fs::read_to_string(&capture_path)
            && !text.trim().is_empty()
        {
            break text;
        }
        assert!(Instant::now() < deadline, "client did not answer the unknown engine request");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(capture.contains("\"code\":-32601"), "{capture}");
    assert!(capture.contains("\"id\":\"srv-1\""), "{capture}");
    let wrong = harness.client.send(Command::CancelTurn { generation: Generation(2), session_id: "s".into() });
    assert!(matches!(wrong, Err(ClientError::WrongGeneration)), "{wrong:?}");
    harness.client.shutdown(Duration::from_millis(300));
}

#[test]
fn line_queue_fast_stream_stays_below_fail_closed_thresholds() {
    use std::sync::mpsc;

    let mut metrics = Vec::new();
    for (label, count, size) in [("10k-1KiB", 10_000usize, 1024usize), ("2k-16KiB", 2_000, 16 * 1024)] {
        let dir = TempDir::new(label);
        let body = r#"while [ ! -f "$0.go" ]; do /bin/sleep 0.01; done
/usr/bin/awk 'BEGIN { s=""; for(i=0;i<@SIZE@;i++) s=s "x"; for(i=0;i<@COUNT@;i++) printf "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"s\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"%s\"}}}}\n", s }'"#
            .replace("@SIZE@", &size.to_string())
            .replace("@COUNT@", &count.to_string());
        let script = write_script(&dir, &body);
        let go = format!("{}.go", script.display());
        let mut client =
            EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), EngineLimits::default()))
                .unwrap();
        let events = client.take_events().unwrap();
        let (done_tx, done_rx) = mpsc::channel();
        let consumer = std::thread::spawn(move || {
            let mut chunks = 0usize;
            let stop = loop {
                match events.recv_timeout(Duration::from_secs(10)).expect("event before deadline") {
                    Input::Engine { event: EngineEvent::AgentChunk { .. }, .. } => chunks += 1,
                    Input::Engine { event: EngineEvent::Stopped(reason), .. } => break reason,
                    _ => {}
                }
            };
            done_tx.send((chunks, Some(stop))).unwrap();
        });
        // The consumer runs before the producer starts, like the G2 UI worker.
        fs::write(&go, b"go").unwrap();
        let started = Instant::now();
        let (mut max_lines, mut max_bytes) = (0usize, 0usize);
        let deadline = Instant::now() + Duration::from_secs(30);
        let (chunks, stop) = loop {
            if let Ok(result) = done_rx.recv_timeout(Duration::from_millis(2)) {
                break result;
            }
            let (queue, _) = client.queue_stats();
            max_lines = max_lines.max(queue.lines);
            max_bytes = max_bytes.max(queue.bytes);
            assert!(Instant::now() < deadline, "{label}: consumer did not finish");
        };
        consumer.join().unwrap();
        let elapsed = started.elapsed();
        assert_eq!(
            stop,
            Some(EngineStop::Exited { code: Some(0) }),
            "{label}: chunks={chunks} max_lines={max_lines} max_bytes={max_bytes}"
        );
        assert_eq!(chunks, count, "{label}: every chunk must reach the consumer");
        assert!(max_lines <= 1024, "{label}: line queue exceeded its cap ({max_lines})");
        assert!(max_bytes <= 32 << 20, "{label}: byte queue exceeded its cap ({max_bytes})");
        let report = client.shutdown(Duration::from_millis(500));
        assert_eq!(report.joined_threads, 5, "{label}: {report:?}");
        metrics.push(serde_json::json!({
            "case": label,
            "chunks": chunks,
            "chunk_bytes": size,
            "elapsed_ms": elapsed.as_millis(),
            "max_queued_lines_sampled": max_lines,
            "max_queued_bytes_sampled": max_bytes,
        }));
    }
    if let Some(path) = std::env::var_os("RF_G2_LOAD_METRICS") {
        fs::write(path, serde_json::to_string_pretty(&metrics).unwrap()).expect("write load metrics");
    }
}

#[test]
fn idle_workers_do_not_spin() {
    let mut harness = Harness::start("idle", NORMAL, EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), |state| idle(state) && state.connection().is_some());
    let before = harness.client.activity();
    std::thread::sleep(Duration::from_millis(250));
    let after = harness.client.activity();
    assert_eq!(before, after, "idle workers kept running: before={before:?} after={after:?}");
    harness.client.shutdown(Duration::from_millis(500));
}

/// Every line the app writes, kept in `$0.wire` (G4-B wire checks).
const RECORDING: &str = r#"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.wire"
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"s"}}\n' "$id"
      ;;
  esac
done
"#;

fn wire(harness: &Harness) -> Vec<serde_json::Value> {
    let text = fs::read_to_string(format!("{}.wire", harness.script.display())).unwrap_or_default();
    text.lines().map(|line| serde_json::from_str(line).expect("app wrote JSON")).collect()
}

#[test]
fn g4b_fake_open_is_sent_once_exactly_before_session_new_and_refresh_is_empty() {
    let mut harness = Harness::start("g4b-wire", RECORDING, EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), idle);
    let folder = folder_of(harness.script.parent().unwrap());
    assert_eq!(harness.state.folder().map(|f| (&f.folder, f.branch.as_deref())), Some((&folder, Some("main"))));
    assert_eq!(harness.state.folder().map(|f| &f.status), Some(&FolderStatus::Bound));

    harness.send_input(Input::RefreshFolder);
    harness.pump_until(Duration::from_secs(3), |state| state.send_block().is_none());
    let lines = wire(&harness);
    let methods: Vec<&str> = lines.iter().filter_map(|l| l["method"].as_str()).collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "_rf/workspace/open",
            "session/new",
            "_rf/listConnections",
            "_rf/connection/capabilities",
            "_rf/workspace/refresh"
        ]
    );
    assert_eq!(
        lines[1]["params"],
        serde_json::json!({"cwd": folder.path, "expectedIdentity":
            {"dev": "1", "ino": "42", "birthSec": "1700000000", "birthNsec": 7}})
    );
    assert_eq!(lines[3]["params"], serde_json::json!({}));
    assert_eq!(lines[2]["params"], serde_json::json!({"cwd": folder.path}));
    harness.client.shutdown(Duration::from_millis(300));
}

#[test]
fn g4b_fake_workspace_error_code_loses_the_folder_and_stops_the_engine() {
    let body = RECORDING.replacen(
        "case \"$line\" in",
        r#"case "$line" in
    *'"method":"_rf/workspace/open"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"Invalid params","data":{"code":"workspace_changed"}}}\n' "$id"
      ;;"#,
        1,
    );
    let mut harness = Harness::start_script("g4b-changed", &body, EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), |state| matches!(state.phase(), EnginePhase::Failed(_)));
    assert_eq!(harness.state.phase(), &EnginePhase::Failed(Failure::Workspace(WorkspaceError::Changed)));
    assert_eq!(harness.state.send_block(), Some(SendBlock::FolderChanged));
    let methods: Vec<String> = wire(&harness).iter().filter_map(|l| l["method"].as_str().map(str::to_owned)).collect();
    assert_eq!(methods, ["initialize", "_rf/workspace/open"], "no session/new after a failed bind");
}

#[test]
fn g4b1_fake_send_into_a_replaced_folder_loses_it() {
    // G4B-H2 (app side): the engine re-checks the root at session/prompt and answers with a
    // workspace code; the app marks the folder lost, stops the engine and blocks Send.
    for (code, error) in
        [("workspace_changed", WorkspaceError::Changed), ("workspace_missing", WorkspaceError::Missing)]
    {
        let body = RECORDING.replacen(
            "case \"$line\" in",
            &format!(
                r#"case "$line" in
    *'"method":"session/prompt"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32602,"message":"Invalid params","data":{{"code":"{code}"}}}}}}\n' "$id"
      ;;"#
            ),
            1,
        );
        let mut harness = Harness::start(&format!("g4b1-send-{code}"), &body, EngineLimits::default());
        harness.pump_until(Duration::from_secs(3), idle);
        harness.send_input(Input::SetDraft("q".into()));
        assert!(harness.state.can_send(), "block={:?}", harness.state.send_block());
        harness.send_input(Input::Submit { now_ms: 5 });
        harness.pump_until(Duration::from_secs(3), |state| matches!(state.phase(), EnginePhase::Failed(_)));
        assert_eq!(harness.state.phase(), &EnginePhase::Failed(Failure::Workspace(error)));
        assert_eq!(harness.state.folder().map(|f| &f.status), Some(&FolderStatus::Lost(error)));
        assert_eq!(harness.state.send_block(), Some(SendBlock::FolderChanged));
        assert!(harness.state.turn().is_none());
        harness.send_input(Input::SetDraft("again".into()));
        assert!(!harness.state.can_send());
        let methods: Vec<String> =
            wire(&harness).iter().filter_map(|l| l["method"].as_str().map(str::to_owned)).collect();
        assert_eq!(
            methods,
            [
                "initialize",
                "_rf/workspace/open",
                "session/new",
                "_rf/listConnections",
                "_rf/connection/capabilities",
                "session/prompt"
            ]
        );
    }
}

#[test]
fn g4b_fake_unavailable_needs_its_own_rpc_code() {
    let body = |rpc: i64| {
        RECORDING.replacen(
            "case \"$line\" in",
            &format!(
                r#"case "$line" in
    *'"method":"_rf/workspace/open"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":{rpc},"message":"x","data":{{"code":"workspace_unavailable"}}}}}}\n' "$id"
      ;;"#
            ),
            1,
        )
    };
    let mut harness = Harness::start_script("g4b-unavailable", &body(-32603), EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), |state| matches!(state.phase(), EnginePhase::Failed(_)));
    assert_eq!(harness.state.phase(), &EnginePhase::Failed(Failure::Workspace(WorkspaceError::Unavailable)));
    // The same code under -32602 is not a workspace code: a plain handshake failure, restartable.
    let mut harness = Harness::start_script("g4b-wrong-code", &body(-32602), EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), |state| matches!(state.phase(), EnginePhase::Failed(_)));
    assert!(!matches!(harness.state.phase(), EnginePhase::Failed(Failure::Workspace(_))));
    assert_eq!(harness.state.folder().map(|f| &f.status), Some(&FolderStatus::Binding));
}

#[test]
fn g4b_client_refuses_a_workspace_command_for_another_folder() {
    let dir = TempDir::new("g4b-mismatch");
    let script = write_script(&dir, &with_workspace(NORMAL));
    let mut client =
        EngineClient::spawn(EngineConfig::for_test(script, dir.path(), Generation(1), EngineLimits::default()))
            .expect("spawn");
    let mut other = folder_of(dir.path());
    other.path.push_str("-other");
    let refused = client.send(Command::OpenWorkspace { generation: Generation(1), op: OpId(1), folder: other });
    assert!(matches!(refused, Err(ClientError::FolderMismatch)), "{refused:?}");
    assert!(matches!(client.send(Command::FlushSaves), Err(ClientError::WrongGeneration)));
    client.shutdown(Duration::from_millis(300));
}

// ── G4-C1: connection over the fake child ──────────────────────────────────────────────────────

const ATTEMPT: &str = "a_0123456789abcdef0123456789abcdef";

/// RECORDING plus the G4-C1-R1 CLI-fake arms: `_rf/login` is acknowledged with `ATTEMPT`; a
/// cancel in either namespace is answered and followed by a late `ended ok` in both namespaces
/// (the app ignores them); `_rf/codex/status` answers `__STATUS__`.
fn sign_in_script_with(status: &str) -> String {
    let arms = r#"case "$line" in
    *'"method":"_rf/login"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"attemptId":"__ATTEMPT__"}}\n' "$id"
      ;;
    *'"method":"_rf/codex/login/cancel"'*|*'"method":"_rf/claude/login/cancel"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      printf '{"jsonrpc":"2.0","method":"_rf/claude/login/ended","params":{"attemptId":"__ATTEMPT__","ok":true}}\n'
      printf '{"jsonrpc":"2.0","method":"_rf/codex/login/ended","params":{"attemptId":"__ATTEMPT__","ok":true}}\n'
      ;;
    *'"method":"_rf/codex/status"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":__STATUS__}\n' "$id"
      ;;"#
    .replace("__ATTEMPT__", ATTEMPT)
    .replace("__STATUS__", status);
    RECORDING.replacen("case \"$line\" in", &arms, 1)
}

fn sign_in_script() -> String {
    sign_in_script_with(r#"{"signedIn":true,"authMethod":"chatgpt"}"#)
}

/// Pump like [`Harness::pump_until`], keeping the app commands (the sign-in page) it would drop.
fn pump_app(
    harness: &mut Harness,
    timeout: Duration,
    predicate: impl Fn(&rf_code_state::AppState) -> bool,
) -> Vec<Command> {
    let deadline = Instant::now() + timeout;
    let mut app = Vec::new();
    while !predicate(&harness.state) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "condition not reached: phase={:?}", harness.state.phase());
        let input = harness.events.recv_timeout(remaining).expect("event before deadline");
        for command in harness.state.reduce(input) {
            if command.generation().is_some() {
                harness.client.send(command).expect("send state command");
            } else {
                app.push(command);
            }
        }
    }
    app
}

/// Wait a little for anything late, applying it.
fn drain(harness: &mut Harness, wait: Duration) -> Vec<Command> {
    let mut app = Vec::new();
    while let Ok(input) = harness.events.recv_timeout(wait) {
        for command in harness.state.reduce(input) {
            if command.generation().is_some() {
                harness.client.send(command).expect("send state command");
            } else {
                app.push(command);
            }
        }
    }
    app
}

#[test]
fn g4c_fake_bootstrap_makes_send_possible_and_asks_with_empty_params() {
    let mut harness = Harness::start("g4c-boot", RECORDING, EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), idle);
    assert_eq!(harness.state.connection().map(|c| c.kind.as_deref()), Some(Some("claude_code")));
    harness.send_input(Input::SetDraft("q".into()));
    assert!(harness.state.can_send());
    let lines = wire(&harness);
    for method in ["_rf/listConnections", "_rf/connection/capabilities"] {
        let line = lines.iter().find(|l| l["method"] == method).expect(method);
        assert_eq!(line["params"], serde_json::json!({}), "{method}");
    }
    harness.client.shutdown(Duration::from_millis(300));
}

#[test]
fn g4c_fake_codex_settings_close_cancels_in_its_namespace_with_late_ends_ignored() {
    let mut harness = Harness::start("g4c-codex", &sign_in_script(), EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), idle);
    harness.send_input(Input::SignIn(rf_code_state::Provider::Codex));
    let mut app = pump_app(&mut harness, Duration::from_secs(3), |s| s.current_login_attempt().is_some());
    app.extend(drain(&mut harness, Duration::from_millis(300)));
    assert!(app.is_empty(), "nothing is opened by the app: {app:?}");

    // Settings closed: only this attempt is cancelled; the late `ended ok` of either namespace
    // changes nothing.
    harness.send_input(Input::CancelSignIn);
    pump_app(&mut harness, Duration::from_secs(3), |s| s.connection_task() == rf_code_state::ConnectionTask::Idle);
    drain(&mut harness, Duration::from_millis(300));
    assert_eq!(
        harness.state.connection_outcome(),
        Some(&rf_code_state::ConnectionOutcome::SignInCancelled(rf_code_state::Provider::Codex))
    );
    assert_eq!(harness.state.codex_auth(), rf_code_state::CodexAuth::Unchecked);
    let lines = wire(&harness);
    let login = lines.iter().find(|l| l["method"] == "_rf/login").expect("login");
    assert_eq!(login["params"], serde_json::json!({"kind": "codex_app_server"}));
    let cancels: Vec<_> = lines.iter().filter(|l| l["method"] == "_rf/codex/login/cancel").collect();
    assert_eq!(cancels.len(), 1);
    assert_eq!(cancels[0]["params"], serde_json::json!({"attemptId": ATTEMPT}));
    assert!(!lines.iter().any(|l| l["method"] == "_rf/claude/login/cancel"), "never the other namespace");
    assert!(!lines.iter().any(|l| l["method"].as_str().is_some_and(|m| m.starts_with("_rf/chatgpt/"))));
    harness.send_input(Input::SetDraft("q".into()));
    assert!(harness.state.can_send(), "a finished cancel leaves the earlier (Claude) ready");
    harness.client.shutdown(Duration::from_millis(300));
}

#[test]
fn g4c_fake_codex_check_sends_empty_params_and_commits_only_valid_answers() {
    for (answer, expected) in [
        (r#"{"signedIn":true,"authMethod":"chatgpt"}"#, rf_code_state::CodexAuth::SignedIn),
        (r#"{"signedIn":false,"authMethod":"none"}"#, rf_code_state::CodexAuth::SignedOut),
        (r#"{"signedIn":false,"authMethod":"chatgpt"}"#, rf_code_state::CodexAuth::Unchecked),
        (r#"{"signedIn":true,"authMethod":"api_key"}"#, rf_code_state::CodexAuth::Unchecked),
    ] {
        let mut harness = Harness::start("g4c-check", &sign_in_script_with(answer), EngineLimits::default());
        harness.pump_until(Duration::from_secs(3), idle);
        harness.send_input(Input::CheckCodex);
        pump_app(&mut harness, Duration::from_secs(3), |s| s.connection_task() == rf_code_state::ConnectionTask::Idle);
        assert_eq!(harness.state.codex_auth(), expected, "{answer}");
        assert_eq!(harness.state.phase(), &EnginePhase::Ready, "a refused result is not a protocol stop");
        let lines = wire(&harness);
        let check: Vec<_> = lines.iter().filter(|l| l["method"] == "_rf/codex/status").collect();
        assert_eq!(check.len(), 1, "one check, no polling");
        assert_eq!(check[0]["params"], serde_json::json!({}));
        harness.client.shutdown(Duration::from_millis(300));
    }
}

#[test]
fn g4c_fake_deprecated_notification_turns_connection_features_off() {
    for note in [
        r#"{"jsonrpc":"2.0","method":"_rf/chatgpt/openUrl","params":{"attemptId":"__ATTEMPT__","url":"https://auth.openai.com/x"}}"#,
        r#"{"jsonrpc":"2.0","method":"_rf/chatgpt/login/ended","params":{"attemptId":"__ATTEMPT__","ok":true,"localId":"acc_1"}}"#,
        r#"{"jsonrpc":"2.0","method":"_rf/chatgpt/login/ended","params":[1,2]}"#,
    ] {
        let note = note.replace("__ATTEMPT__", ATTEMPT);
        let arms = format!(
            r#"case "$line" in
    *'"method":"_rf/login"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"attemptId":"{ATTEMPT}"}}}}\n' "$id"
      printf '%s\n' '{note}'
      ;;
    *'"method":"_rf/codex/login/cancel"'*)
      id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":([0-9]+).*/\1/')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;"#
        );
        let script = RECORDING.replacen("case \"$line\" in", &arms, 1);
        let mut harness = Harness::start("g4c-deprecated", &script, EngineLimits::default());
        harness.pump_until(Duration::from_secs(3), idle);
        harness.send_input(Input::SignIn(rf_code_state::Provider::Codex));
        let mut app = pump_app(&mut harness, Duration::from_secs(3), |s| {
            s.capabilities() == &rf_code_state::Capabilities::Incompatible
        });
        app.extend(drain(&mut harness, Duration::from_millis(300)));
        assert!(app.is_empty(), "nothing opened: {app:?}");
        assert_eq!(harness.state.signing_in(), None);
        assert_eq!(harness.state.phase(), &EnginePhase::Ready, "features off, not a crash");
        harness.send_input(Input::SetDraft("q".into()));
        assert!(!harness.state.can_send(), "Send is blocked");
        let lines = wire(&harness);
        assert_eq!(lines.iter().filter(|l| l["method"] == "_rf/codex/login/cancel").count(), 1, "{note}");
        harness.client.shutdown(Duration::from_millis(300));
    }
}

#[test]
fn g4c_fake_window_close_cancels_the_sign_in_and_leaves_no_child() {
    let mut harness = Harness::start("g4c-close", &sign_in_script(), EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), idle);
    harness.send_input(Input::SignIn(rf_code_state::Provider::ClaudeCode));
    harness.pump_until(Duration::from_secs(3), |s| {
        s.connection_task() == rf_code_state::ConnectionTask::SigningIn(rf_code_state::Provider::ClaudeCode)
    });
    drain(&mut harness, Duration::from_millis(100));
    let pid = harness.client.pid();
    harness.send_input(Input::WindowClosing);
    assert_eq!(harness.state.signing_in(), None);
    harness.client.shutdown(Duration::from_millis(500));
    assert_gone(pid);
    let cancels = wire(&harness).iter().filter(|l| l["method"] == "_rf/claude/login/cancel").count();
    assert_eq!(cancels, 1, "the attempt was cancelled before the engine stopped");
}

#[test]
fn g4c_fake_malformed_connection_notification_fails_closed() {
    let body = RECORDING.replacen(
        "printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"sessionId\":\"s\"}}\\n' \"$id\"",
        "printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"sessionId\":\"s\"}}\\n' \"$id\"\n      printf '{\"jsonrpc\":\"2.0\",\"method\":\"_rf/connection\",\"params\":{\"seq\":1,\"kind\":\"claude_code\",\"state\":\"ready\",\"token\":\"x\"}}\\n'",
        1,
    );
    assert_ne!(body, RECORDING);
    let mut harness = Harness::start("g4c-malformed", &body, EngineLimits::default());
    harness.pump_until(Duration::from_secs(3), |s| matches!(s.phase(), EnginePhase::Failed(_)));
    assert!(matches!(harness.state.phase(), EnginePhase::Failed(Failure::Stopped(EngineStop::ProtocolViolation))));
    assert!(!harness.state.can_send());
}
