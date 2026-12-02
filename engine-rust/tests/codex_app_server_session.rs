//! ADR-0003 §5.2, §5.3, T6 and T10 (session side) against the mock in `common/mock_codex.rs`.
#![cfg(unix)]

mod common;

use common::mock_codex::{file, leaks, parent_env, setup, Tok, TOKEN};
use rf_engine::provider::codex_app_server::{AppServer, Error};
use rf_engine::provider::Delta;
use std::path::PathBuf;

const HELLO: &str = "on initialize\n> {\"id\":{ID},\"result\":{}}\n\
    on thread/start\n> {\"id\":{ID},\"result\":{\"thread\":{\"id\":\"th_1\"}}}\n\
    on turn/start\n> {\"id\":{ID},\"result\":{\"turn\":{\"id\":\"tu_1\"}}}\n";

/// Starts, opens a thread, runs one turn after `HELLO` + `script`: (text deltas, result, exe).
fn run(name: &str, script: &str) -> (Vec<String>, Result<(), Error>, PathBuf) {
    let (exe, pin, home) = setup(name, &format!("{HELLO}{script}"));
    let mut s = AppServer::start(&exe, &pin, &home, &Tok, parent_env()).unwrap();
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
    for t in ["commandExecution", "collabAgentToolCall", "subAgentActivity", "imageView", "futureTool", ""] {
        let item = format!("> {{\"method\":\"item/started\",\"params\":{{\"item\":{{\"type\":\"{t}\"}}}}}}\n");
        let (_, r, exe) = run(&format!("t6-item-{t}"), &item);
        assert_eq!(r, Err(Error::ToolsNotIsolated), "{t}");
        assert!(file(&exe, "in").contains("\"method\":\"turn/interrupt\""), "{t}");
    }
    for (n, m, want) in [
        ("cmd", "item/commandExecution/requestApproval", "{\"decision\":\"decline\"}"),
        ("file", "item/fileChange/requestApproval", "{\"decision\":\"decline\"}"),
        ("perm", "item/permissions/requestApproval", "{\"permissions\":{}}"),
        ("v1exec", "execCommandApproval", "{\"decision\":\"denied\"}"),
        ("v1patch", "applyPatchApproval", "{\"decision\":\"denied\"}"),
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
