// Claude Agent provider, step 1: stream-json lines from a fake CLI (synthetic bytes, no process, no
// real CLI, no network) decoded into Deltas. Leak regression: init, result and error text never pass.

use rf_engine::provider::claude_agent::{Stream, MAX_LINE_BYTES};
use rf_engine::provider::{Delta, StreamError};
use serde_json::{json, Value};

const SECRET: &str = "SECRET-sk-ant-test-0000 /Users/x";

fn line(v: Value) -> String {
    format!("{v}\n")
}
fn ev(e: Value) -> String {
    line(json!({"type":"stream_event","parent_tool_use_id":null,"event":e}))
}
fn text(t: &str) -> String {
    ev(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":t}}))
}
fn stop(r: &str) -> String {
    ev(json!({"type":"message_delta","delta":{"stop_reason":r},"usage":{"output_tokens":2}}))
}
fn ok_result() -> String {
    line(json!({"type":"result","subtype":"success","is_error":false,"result":SECRET,
                "usage":{"input_tokens":5,"output_tokens":7}}))
}
fn init() -> String {
    line(json!({"type":"system","subtype":"init","cwd":SECRET,"apiKeySource":"ANTHROPIC_API_KEY","tools":[SECRET]}))
}

/// Feeds the bytes in pieces of `n`, then `finish`.
fn run(bytes: &[u8], n: usize) -> (Vec<Delta>, Result<(), StreamError>) {
    let (mut s, mut out) = (Stream::new(), vec![]);
    for c in bytes.chunks(n.max(1)) {
        if let Err(e) = s.push(c, &mut out) {
            return (out, Err(e));
        }
    }
    let r = s.finish();
    (out, r)
}

/// The same result for every split point (and byte by byte).
fn every_split(bytes: &[u8]) -> (Vec<Delta>, Result<(), StreamError>) {
    let whole = run(bytes, bytes.len());
    for n in [1, 2, 3, 7, 64] {
        assert_eq!(run(bytes, n), whole, "piece {n}");
    }
    let (mut s, mut out) = (Stream::new(), vec![]);
    let (a, b) = bytes.split_at(bytes.len() / 2);
    let r = s.push(a, &mut out).and_then(|()| s.push(b, &mut out)).and_then(|()| s.finish());
    assert_eq!((out, r), whole, "halves");
    whole
}

#[test]
fn text_usage_finish_done() {
    let start = ev(json!({"type":"message_start","message":{"usage":{"input_tokens":5}}}));
    let block = ev(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}));
    let full = line(json!({"type":"assistant","message":{"content":[{"type":"text","text":"Hello"}]}}));
    let s = [init(), start, block, text("Hel"), text(""), text("lo"), stop("end_turn"), full, ok_result()].concat();
    let want = vec![
        Delta::Text("Hel".into()),
        Delta::Text("lo".into()),
        Delta::Usage { input: 5, output: 7 },
        Delta::Finish("stop".into()),
        Delta::Done,
    ];
    assert_eq!(every_split(s.as_bytes()), (want, Ok(())));
}

#[test]
fn stop_reasons_map_to_finish_reasons() {
    for (r, f) in
        [("max_tokens", "length"), ("tool_use", "tool_calls"), ("refusal", "content_filter"), (SECRET, "unknown")]
    {
        let s = [stop(r), ok_result()].concat();
        let (out, end) = run(s.as_bytes(), 5);
        assert_eq!(end, Ok(()));
        assert_eq!(out[1], Delta::Finish(f.into()), "{r}");
    }
}

#[test]
fn tool_use_blocks_are_skipped() {
    let start = ev(
        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":SECRET,"name":SECRET}}),
    );
    let args =
        ev(json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":SECRET}}));
    let s = [start, args, stop("tool_use"), ok_result()].concat();
    let (out, end) = every_split(s.as_bytes());
    assert_eq!(end, Ok(()));
    assert_eq!(out[1..], [Delta::Finish("tool_calls".into()), Delta::Done]);
    assert!(!format!("{out:?}").contains("SECRET"));
}

#[test]
fn subagent_and_other_lines_are_skipped() {
    let sub = line(json!({"type":"stream_event","parent_tool_use_id":"t1","event":
        {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":SECRET}}}));
    let other = [
        line(json!({"type":"rate_limit_event","info":SECRET})),
        line(json!({"type":"user","message":{"content":[{"type":"tool_result","content":SECRET}]}})),
        ev(json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":SECRET,"text":SECRET}})),
        "\n".to_string(),
        "\r\n".to_string(),
    ]
    .concat();
    let crlf = text("ok").replace('\n', "\r\n");
    let s = [sub, other, crlf, ok_result()].concat();
    let (out, end) = every_split(s.as_bytes());
    assert_eq!(end, Ok(()));
    assert_eq!(out[0], Delta::Text("ok".into()));
    assert!(!format!("{out:?}").contains("SECRET"));
}

/// The leak regression: no error text, result text or path reaches a Delta.
#[test]
fn errors_carry_codes_only() {
    let cases = [
        (
            line(json!({"type":"result","subtype":"error_during_execution","is_error":true,"result":SECRET})),
            "error_during_execution",
        ),
        (line(json!({"type":"result","subtype":"success","is_error":true,"result":SECRET})), "unknown"),
        (line(json!({"type":"result","subtype":SECRET,"is_error":true})), "unknown"),
        (line(json!({"type":"result","subtype":{"x":SECRET}})), "unknown"),
        (line(json!({"type":"result","subtype":"success","error":SECRET})), "unknown"),
        (ev(json!({"type":"error","error":{"type":"overloaded_error","message":SECRET}})), "overloaded_error"),
        (ev(json!({"type":"error","error":{"type":SECRET,"message":SECRET}})), "unknown"),
        (ev(json!({"type":"error"})), "unknown"),
    ];
    for (i, (l, code)) in cases.into_iter().enumerate() {
        let s = [init(), text("a"), l, text("after")].concat();
        let (out, end) = every_split(s.as_bytes());
        assert_eq!(end, Ok(()), "case {i}");
        assert_eq!(out, vec![Delta::Text("a".into()), Delta::Error { code: Some(code.into()) }], "case {i}");
    }
}

#[test]
fn cut_bad_and_oversized_runs_fail() {
    // No result line: the CLI died, was killed or cancelled.
    assert_eq!(every_split(text("a").as_bytes()), (vec![Delta::Text("a".into())], Err(StreamError::Truncated)));
    // A last line without its newline is not a line.
    let half = ok_result();
    assert_eq!(run(half.trim_end().as_bytes(), 4).1, Err(StreamError::Truncated));
    let no_delta = ev(json!({"type":"content_block_delta","index":0}));
    for bad in [format!("{SECRET}\n"), "{\"no_type\":1}\n".into(), line(json!({"type":"stream_event"})), no_delta] {
        let s = [text("a"), bad].concat();
        assert_eq!(every_split(s.as_bytes()), (vec![Delta::Text("a".into())], Err(StreamError::BadChunk)));
    }
    // A bad byte inside a JSON string is refused, not replaced.
    let mut not_utf8 = text("a").into_bytes();
    not_utf8.extend_from_slice(text("b~").as_bytes());
    let at = not_utf8.iter().rposition(|b| *b == b'~').unwrap();
    not_utf8[at] = 0xff;
    assert_eq!(run(&not_utf8, 3), (vec![Delta::Text("a".into())], Err(StreamError::BadChunk)));
    // Exactly MAX_LINE_BYTES is fine, one more byte is not.
    let pad = |n: usize| {
        let base = line(json!({"type":"x","p":""}));
        let fill = n - (base.len() - 1);
        line(json!({"type":"x","p":"p".repeat(fill)}))
    };
    let max = pad(MAX_LINE_BYTES);
    assert_eq!(max.len(), MAX_LINE_BYTES + 1);
    assert_eq!(run([max, ok_result()].concat().as_bytes(), 1 << 16).1, Ok(()));
    assert_eq!(run(pad(MAX_LINE_BYTES + 1).as_bytes(), 1 << 16).1, Err(StreamError::EventTooLong));
    // After the result, nothing more is read, even garbage.
    let s = [ok_result(), "garbage\n".into(), text("late")].concat();
    assert_eq!(run(s.as_bytes(), 5).1, Ok(()));
}
