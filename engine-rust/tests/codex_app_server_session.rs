//! ADR-0003 §5.2, §5.3, T6 and T10 (session side) against the mock in `common/mock_codex.rs`.
#![cfg(unix)]

mod common;

use common::mock_codex::{file, leaks, parent_env, setup, Tok, TOKEN};
use rf_engine::connection::{Kind, Unlocked};
use rf_engine::provider::codex_app_server::{AppServer, Error};
use rf_engine::provider::Delta;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const HELLO: &str = "on initialize\n> {\"id\":{ID},\"result\":{}}\n\
    on thread/start\n> {\"id\":{ID},\"result\":{\"thread\":{\"id\":\"th_1\"}}}\n\
    on turn/start\n> {\"id\":{ID},\"result\":{\"turn\":{\"id\":\"tu_1\"}}}\n";

fn codex() -> Unlocked {
    Unlocked::for_tests(Kind::CodexAppServer)
}

/// Starts, opens a thread, runs one turn after `HELLO` + `script`: (text deltas, result, exe).
fn run(name: &str, script: &str) -> (Vec<String>, Result<(), Error>, PathBuf) {
    let (exe, pin, home) = setup(name, &format!("{HELLO}{script}"));
    let mut s = AppServer::start(&codex(), &exe, &pin, &home, &Tok, parent_env()).unwrap();
    s.set_turn_idle_timeout(Duration::from_secs(5)); // a missed stop fails, not hangs (GUARD3 L5)
    let th = s.thread_start("gpt-test", &home).unwrap();
    assert_eq!(th, "th_1");
    let mut text = Vec::new();
    let r = s.turn(&th, "hi", &mut |d| match d {
        Delta::Text(t) => text.push(t),
        other => panic!("{other:?}"),
    });
    s.shutdown();
    (text, r, exe)
}

fn item(method: &str, item: &str) -> String {
    format!("> {{\"method\":\"item/{method}\",\"params\":{{\"item\":{item}}}}}\n")
}

/// Runs `turn` on another thread and gives up after `limit`, so a missing timeout or `broken` mark
/// fails the test instead of hanging the run (GUARD3 #60 L2).
fn turn_within(mut s: AppServer, th: &str, limit: Duration) -> (Result<(), Error>, AppServer) {
    let (tx, rx) = std::sync::mpsc::channel();
    let th = th.to_owned();
    std::thread::spawn(move || tx.send((s.turn(&th, "hi", &mut |_| {}), s)).unwrap());
    rx.recv_timeout(limit).expect("turn did not end in time")
}

fn end(status: &str, err: &str) -> String {
    format!("> {{\"method\":\"turn/completed\",\"params\":{{\"turn\":{{\"status\":\"{status}\"{err}}}}}}}\n")
}

#[test]
fn handshake_then_text_deltas_and_nothing_else() {
    let s = format!(
        "> {{\"method\":\"item/started\",\"params\":{{\"item\":{{\"type\":\"reasoning\"}}}}}}\n\
         > {{\"method\":\"item/started\",\"params\":{{\"item\":{{\"type\":\"agentMessage\"}}}}}}\n\
         > {{\"method\":\"item/agentMessage/delta\",\"params\":{{\"delta\":\"Hel\"}}}}\n\
         > {{\"method\":\"item/reasoning/textDelta\",\"params\":{{\"delta\":\"x\"}}}}\n\
         > {{\"method\":\"item/agentMessage/delta\",\"params\":{{\"delta\":\"lo\"}}}}\n\
         > {{\"method\":\"item/completed\",\"params\":{{\"item\":{{\"type\":\"agentMessage\"}}}}}}\n{}",
        end("completed", "")
    );
    let (text, r, exe) = run("ok", &s);
    assert_eq!((text, r), (vec!["Hel".to_owned(), "lo".to_owned()], Ok(())));
    let sent = file(&exe, "in");
    let l: Vec<&str> = sent.lines().collect();
    assert!(l[0].contains("\"method\":\"initialize\"") && l[0].contains("\"experimentalApi\":true"));
    assert_eq!(l[1], "{\"method\":\"initialized\"}");
    assert!(l[2].contains("\"method\":\"thread/start\"") && l[3].contains("\"method\":\"turn/start\""));
}

#[test]
fn only_completed_is_success() {
    assert_eq!(run("int", &end("interrupted", "")).1, Err(Error::Cancelled));
    let lim = end("failed", ",\"error\":{\"message\":\"m\",\"codexErrorInfo\":\"usageLimitExceeded\"}");
    assert_eq!(run("lim", &lim).1, Err(Error::Turn("chatgpt_usage_limit")));
    let auth = end("failed", ",\"error\":{\"codexErrorInfo\":{\"unauthorized\":{}}}");
    assert_eq!(run("auth", &auth).1, Err(Error::Turn("chatgpt_auth_expired")));
    assert_eq!(run("odd", &end("failed", "")).1, Err(Error::Turn("unknown")));
    assert_eq!(run("bad", &end("inProgress", "")).1, Err(Error::Unavailable));
    assert_eq!(run("exit", "> not json\n").1, Err(Error::Unavailable));
}

/// T6: a built-in tool item stops the turn; approval requests are declined and stop it too.
#[test]
fn t6_builtin_tools_are_declined_and_stop_the_session() {
    let types = ["commandExecution", "collabAgentToolCall", "subAgentActivity", "imageView", "imageGeneration"];
    let mut items: Vec<String> =
        types.iter().chain(&["futureTool", ""]).map(|t| format!("{{\"type\":\"{t}\"}}")).collect();
    let dynamic = ["", ",\"namespace\":null", ",\"namespace\":\"RFCODE\"", ",\"namespace\":\"other\""];
    items.extend(dynamic.map(|n| format!("{{\"type\":\"dynamicToolCall\"{n}}}")));
    // GUARD3 L-C: `item/completed` alone must stop the turn as well as `item/started`.
    for (i, (method, it)) in items.iter().flat_map(|it| [("started", it), ("completed", it)]).enumerate() {
        let (_, r, exe) = run(&format!("t6-item-{i}"), &item(method, it));
        assert_eq!(r, Err(Error::ToolsNotIsolated), "{method} {it}");
        assert!(file(&exe, "in").contains("\"method\":\"turn/interrupt\""), "{method} {it}");
    }
    for (n, m, want) in [
        ("cmd", "item/commandExecution/requestApproval", "{\"decision\":\"decline\"}"),
        ("file", "item/fileChange/requestApproval", "{\"decision\":\"decline\"}"),
        ("perm", "item/permissions/requestApproval", "{\"permissions\":{}}"),
        ("v1exec", "execCommandApproval", "{\"decision\":\"denied\"}"),
        ("v1patch", "applyPatchApproval", "{\"decision\":\"denied\"}"),
        ("case", "item/future/requestAPPROVAL", "{\"decision\":\"denied\"}"), // GUARD3 L-E
    ] {
        let (_, r, exe) = run(&format!("t6-{n}"), &format!("> {{\"id\":900,\"method\":\"{m}\",\"params\":{{}}}}\n"));
        assert_eq!(r, Err(Error::ToolsNotIsolated), "{m}");
        let sent = file(&exe, "in");
        assert!(sent.contains(&format!("{{\"id\":900,\"result\":{want}}}")), "{m}: {sent}");
        assert!(!sent.contains("accept"), "{m}");
    }
}

#[test]
fn other_server_requests_get_fixed_answers_and_the_turn_goes_on() {
    let s = format!(
        "> {{\"id\":901,\"method\":\"item/tool/call\",\"params\":{{\"tool\":\"shell\"}}}}\n\
         > {{\"id\":902,\"method\":\"item/tool/requestUserInput\",\"params\":{{}}}}\n\
         > {{\"id\":903,\"method\":\"something/new\",\"params\":{{}}}}\n\
         on reply\n{}",
        end("completed", "")
    );
    let (_, r, exe) = run("other", &s);
    assert_eq!(r, Ok(()));
    let sent = file(&exe, "in");
    let items = "[{\"text\":\"This tool is not available.\",\"type\":\"inputText\"}]";
    assert!(sent.contains(&format!("{{\"id\":901,\"result\":{{\"contentItems\":{items},\"success\":false}}}}")));
    assert!(sent.contains("{\"id\":902,\"result\":{\"action\":\"cancel\"}}"));
    assert!(sent.contains("{\"error\":{\"code\":-32601,\"message\":\"Method not found\"},\"id\":903}"));
}

/// T10 (session side): a failed turn whose message is the token gives back a code without it.
#[test]
fn t10_child_text_never_reaches_an_error() {
    let s = end("failed", &format!(",\"error\":{{\"message\":\"{TOKEN}\",\"codexErrorInfo\":\"{TOKEN}\"}}"));
    let (_, r, exe) = run("t10s", &s);
    let e = r.unwrap_err();
    assert_eq!(e, Error::Turn("unknown"));
    assert_eq!(leaks(&format!("{e:?} {}", e.code())), 0);
    assert_eq!(leaks(&file(&exe, "in")), 0);
}

/// `dynamicToolCall` in the `rfcode` namespace passes; the turn ends normally.
#[test]
fn t6_rfcode_dynamic_tool_items_pass() {
    let it = "{\"type\":\"dynamicToolCall\",\"namespace\":\"rfcode\"}";
    let s = format!("{}{}{}", item("started", it), item("completed", it), end("completed", ""));
    assert_eq!(run("t6-rfcode", &s).1, Ok(()));
}

/// GUARD3 L-D: a forbidden item before the turn (while waiting on `thread/start`, or inside its
/// result) ends the session too.
#[test]
fn t6_items_outside_a_turn_are_checked() {
    let early = "on initialize\n> {\"id\":{ID},\"result\":{}}\non thread/start\n\
        > {\"method\":\"item/started\",\"params\":{\"item\":{\"type\":\"commandExecution\"}}}\n\
        > {\"id\":{ID},\"result\":{\"thread\":{\"id\":\"th_1\"}}}\n";
    let stored = "on initialize\n> {\"id\":{ID},\"result\":{}}\non thread/start\n\
        > {\"id\":{ID},\"result\":{\"thread\":{\"id\":\"th_1\",\"turns\":[{\"items\":[{\"type\":\"imageView\"}]}]}}}\n";
    for (name, script) in [("early", early), ("stored", stored)] {
        let (exe, pin, home) = setup(&format!("t6-pre-{name}"), script);
        let mut s = AppServer::start(&codex(), &exe, &pin, &home, &Tok, parent_env()).unwrap();
        assert_eq!(s.thread_start("gpt-test", &home), Err(Error::ToolsNotIsolated), "{name}");
        let (got, s) = turn_within(s, "th_1", Duration::from_secs(5));
        assert_eq!(got, Err(Error::Unavailable), "{name}: still usable");
        s.shutdown();
    }
}

/// GUARD3 L5: a child that goes silent mid-turn ends the turn after the idle timeout.
#[test]
fn a_silent_turn_times_out() {
    let (exe, pin, home) = setup("idle", &format!("{HELLO}hang\n"));
    let mut s = AppServer::start(&codex(), &exe, &pin, &home, &Tok, parent_env()).unwrap();
    let th = s.thread_start("gpt-test", &home).unwrap();
    s.set_turn_idle_timeout(Duration::from_millis(500));
    let t = Instant::now();
    let (r, s) = turn_within(s, &th, Duration::from_secs(5));
    assert_eq!(r, Err(Error::Unavailable), "{:?}", t.elapsed());
    s.shutdown();
}

/// GUARD3 1c L1: unknown notifications do not reset the idle limit; item deltas do.
#[test]
fn only_progress_resets_the_turn_idle_limit() {
    let noise = "> {\"method\":\"something/else\",\"params\":{}}\nnap\n".repeat(6);
    let delta = "> {\"method\":\"item/agentMessage/delta\",\"params\":{\"delta\":\"x\"}}\nnap\n".repeat(6);
    for (name, script, want) in
        [("noise", format!("{noise}hang\n"), Err(Error::Unavailable)), ("delta", delta + &end("completed", ""), Ok(()))]
    {
        let (exe, pin, home) = setup(&format!("idle-{name}"), &format!("{HELLO}{script}"));
        let mut s = AppServer::start(&codex(), &exe, &pin, &home, &Tok, parent_env()).unwrap();
        let th = s.thread_start("gpt-test", &home).unwrap();
        s.set_turn_idle_timeout(Duration::from_millis(700));
        let t = Instant::now();
        let (r, s) = turn_within(s, &th, Duration::from_secs(10));
        assert_eq!(r, want, "{name}");
        if name == "noise" {
            assert!(t.elapsed() < Duration::from_millis(1500), "noise kept the turn alive: {:?}", t.elapsed());
        }
        s.shutdown();
    }
}

/// GUARD3 1c L2: a `thread/start` result of the wrong shape is `BadReply` and ends the session;
/// missing or null `turns` and `items` are fine.
#[test]
fn thread_start_reply_shape_is_checked() {
    let bad = [
        "{}",
        "{\"thread\":\"th_1\"}",
        "{\"thread\":{\"id\":\"\"}}",
        "{\"thread\":{\"id\":7}}",
        "{\"thread\":{\"id\":\"th_1\",\"turns\":{}}}",
        "{\"thread\":{\"id\":\"th_1\",\"turns\":[\"t\"]}}",
        "{\"thread\":{\"id\":\"th_1\",\"turns\":[{\"items\":\"i\"}]}}",
        "{\"thread\":{\"id\":\"th_1\",\"turns\":[{\"items\":[3]}]}}",
    ];
    let good = ["{\"thread\":{\"id\":\"th_1\",\"turns\":null}}", "{\"thread\":{\"id\":\"th_1\",\"turns\":[{}]}}"];
    for (i, (r, ok)) in bad.iter().map(|r| (r, false)).chain(good.iter().map(|r| (r, true))).enumerate() {
        let script = format!(
            "on initialize\n> {{\"id\":{{ID}},\"result\":{{}}}}\non thread/start\n> {{\"id\":{{ID}},\"result\":{r}}}\n"
        );
        let (exe, pin, home) = setup(&format!("shape-{i}"), &script);
        let mut s = AppServer::start(&codex(), &exe, &pin, &home, &Tok, parent_env()).unwrap();
        let got = s.thread_start("gpt-test", &home);
        if ok {
            assert_eq!(got, Ok("th_1".to_owned()), "{r}");
        } else {
            assert_eq!(got, Err(Error::BadReply("thread/start")), "{r}");
            assert_eq!(Error::BadReply("thread/start").code(), "codex_unavailable");
            let (got, back) = turn_within(s, "th_1", Duration::from_secs(5));
            assert_eq!(got, Err(Error::Unavailable), "{r}: still usable");
            s = back;
        }
        s.shutdown();
    }
}

/// GUARD3 #60 L1: the `turn/start` reply counts as progress. 0.6 s of noise, the reply, 0.6 s more
/// noise, then `completed`: done at 1.2 s under a 1 s limit only if the reply reset it.
#[test]
fn the_turn_start_reply_resets_the_idle_limit() {
    let noise = "> {\"method\":\"something/else\",\"params\":{}}\nnap\n".repeat(2);
    let script = format!(
        "on initialize\n> {{\"id\":{{ID}},\"result\":{{}}}}\non thread/start\n\
         > {{\"id\":{{ID}},\"result\":{{\"thread\":{{\"id\":\"th_1\"}}}}}}\non turn/start\n{noise}\
         > {{\"id\":{{ID}},\"result\":{{\"turn\":{{\"id\":\"tu_1\"}}}}}}\n{noise}{}",
        end("completed", "")
    );
    let (exe, pin, home) = setup("idle-reply", &script);
    let mut s = AppServer::start(&codex(), &exe, &pin, &home, &Tok, parent_env()).unwrap();
    let th = s.thread_start("gpt-test", &home).unwrap();
    s.set_turn_idle_timeout(Duration::from_secs(1));
    let (r, s) = turn_within(s, &th, Duration::from_secs(10));
    assert_eq!(r, Ok(()));
    s.shutdown();
}
