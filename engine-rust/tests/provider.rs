// OpenAI Chat Completions stream decoding (RF-ENGINE-ARCH §3.6). Synthetic streams only: no network,
// no real provider output copied. Each stream is also fed split at every byte, since sockets cut anywhere.

use rf_engine::provider::{
    Delta, Stream, StreamError, ERROR_CODES, FINISH_REASONS, MAX_EVENT_BYTES, MAX_TOOL_ARGS_BYTES, MAX_TOOL_ID_BYTES,
    UNKNOWN,
};
// SSE framing itself (cuts, CRLF, BOM, limits) is tested in tests/sse.rs.

fn all(chunks: &[&[u8]]) -> (Vec<Delta>, Result<(), StreamError>) {
    let mut s = Stream::new();
    let mut out = vec![];
    for c in chunks {
        if let Err(e) = s.push(c, &mut out) {
            return (out, Err(e));
        }
    }
    (out, s.finish())
}

fn every_split(stream: &[u8]) -> (Vec<Delta>, Result<(), StreamError>) {
    let whole = all(&[stream]);
    for cut in 0..=stream.len() {
        assert_eq!(all(&[&stream[..cut], &stream[cut..]]), whole, "cut at {cut}");
    }
    let bytes: Vec<&[u8]> = stream.chunks(1).collect();
    assert_eq!(all(&bytes), whole, "byte by byte");
    whole
}

const TEXT: &str = concat!(
    ": keep-alive\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"안녕\"}}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\" 🙂\"}}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3}}\n\n",
    "data: [DONE]\n\n",
);

fn text_deltas() -> Vec<Delta> {
    vec![
        Delta::Text("안녕".into()),
        Delta::Text(" 🙂".into()),
        Delta::Finish("stop".into()),
        Delta::Usage { input: 12, output: 3 },
        Delta::Done,
    ]
}

#[test]
fn text_stream_survives_any_split_including_inside_utf8() {
    assert_eq!(every_split(TEXT.as_bytes()), (text_deltas(), Ok(())));
}

#[test]
fn tool_call_pieces_keep_index_id_name_and_args() {
    let s = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"type\":\"function\",\"function\":{\"name\":\"read\",\"arguments\":\"\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"c2\",\"function\":{\"name\":\"glob\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let tc = |index, id: Option<&str>, name: Option<&str>, args: &str| Delta::ToolCall {
        index,
        id: id.map(Into::into),
        name: name.map(Into::into),
        args: args.into(),
    };
    let want = vec![
        tc(0, Some("c1"), Some("read"), ""),
        tc(0, None, None, "{\"path\":"),
        tc(1, Some("c2"), Some("glob"), ""),
        Delta::Finish("tool_calls".into()),
        Delta::Done,
    ];
    assert_eq!(every_split(s.as_bytes()), (want, Ok(())));
}

#[test]
fn other_choices_are_not_shown() {
    let s = "data: {\"choices\":[{\"index\":1,\"delta\":{\"content\":\"x\"}},{\"index\":0,\"delta\":{\"content\":\"y\"}}]}\n\ndata: [DONE]\n\n";
    assert_eq!(all(&[s.as_bytes()]).0, vec![Delta::Text("y".into()), Delta::Done]);
}

#[test]
fn stream_error_keeps_only_a_short_code_never_the_provider_text() {
    let s = "data: {\"error\":{\"message\":\"secret detail sk-test-0000 /Users/x\",\"code\":\"rate_limit_exceeded\"}}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"late\"}}]}\n\n";
    let (d, end) = every_split(s.as_bytes());
    assert_eq!(d, vec![Delta::Error { code: Some("rate_limit_exceeded".into()) }]);
    assert_eq!(end, Ok(()));
    assert!(!format!("{d:?}").contains("secret"));
    let numeric = "data: {\"error\":{\"message\":\"m\",\"code\":429}}\n\n";
    assert_eq!(all(&[numeric.as_bytes()]).0, vec![Delta::Error { code: Some("429".into()) }]);
}

#[test]
fn nothing_after_done_is_read() {
    let s = "data: [DONE]\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"}}]}\n\ngarbage\n\n";
    assert_eq!(every_split(s.as_bytes()), (vec![Delta::Done], Ok(())));
}

#[test]
fn cut_connection_is_truncated_unless_a_finish_reason_came() {
    let cut = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"a\"}}]}\n\ndata: {\"choi";
    assert_eq!(all(&[cut.as_bytes()]), (vec![Delta::Text("a".into())], Err(StreamError::Truncated)));
    let finished = "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n";
    assert_eq!(all(&[finished.as_bytes()]), (vec![Delta::Finish("length".into())], Ok(())));
    // An event with no blank line after it is not dispatched (SSE rule).
    let undispatched = "data: [DONE]";
    assert_eq!(all(&[undispatched.as_bytes()]), (vec![], Err(StreamError::Truncated)));
}

#[test]
fn bad_payload_is_an_error_and_stops_the_stream() {
    let s = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"a\"}}]}\n\ndata: not json\n\n";
    let mut st = Stream::new();
    let mut out = vec![];
    assert_eq!(st.push(s.as_bytes(), &mut out), Err(StreamError::BadChunk));
    // GUARD #23 LOW-1 (probe Q2): the text before the bad event in the same bytes is kept.
    assert_eq!(out, vec![Delta::Text("a".into())]);
    assert_eq!(st.push(b"data: [DONE]\n\n", &mut out), Ok(()));
    assert_eq!(out.len(), 1);
    assert_eq!(st.finish(), Ok(()), "the end was already reported by the error");
    let bad_utf8 = b"data: \xff\xfe\n\n";
    assert_eq!(all(&[bad_utf8]).1, Err(StreamError::BadChunk));
    let huge = format!("data: {}\n", "x".repeat(MAX_EVENT_BYTES + 1));
    assert_eq!(all(&[huge.as_bytes()]).1, Err(StreamError::EventTooLong));
}

#[test]
fn tool_call_limits() {
    let at = |i: usize| {
        format!(
            "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"tool_calls\":[{{\"index\":{i},\"id\":\"c\"}}]}}}}]}}\n\n"
        )
    };
    assert!(all(&[at(63).as_bytes()]).0.len() == 1);
    assert_eq!(all(&[at(64).as_bytes()]).1, Err(StreamError::TooManyToolCalls));
    let piece = "x".repeat(512 * 1024);
    let args = format!("data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"tool_calls\":[{{\"index\":0,\"function\":{{\"arguments\":\"{piece}\"}}}}]}}}}]}}\n\n");
    let mut st = Stream::new();
    let mut out = vec![];
    assert!(st.push(args.as_bytes(), &mut out).is_ok());
    assert!(st.push(args.as_bytes(), &mut out).is_ok()); // exactly 1 MiB
    assert!(MAX_TOOL_ARGS_BYTES == 2 * piece.len());
    let one_more = "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"y\"}}]}}]}\n\n";
    assert_eq!(st.push(one_more.as_bytes(), &mut out), Err(StreamError::ToolArgsTooLong));
}

fn error_of(code_json: &str) -> Vec<Delta> {
    let s = format!("data: {{\"error\":{{\"message\":\"secret-message\",\"code\":{code_json}}}}}\n\n");
    all(&[s.as_bytes()]).0
}

/// GUARD #23 MEDIUM-1 probe Q1 and its relatives: no provider text survives in `code`.
#[test]
fn error_code_is_from_our_list_or_a_fixed_value() {
    let unknown = || vec![Delta::Error { code: Some(UNKNOWN.into()) }];
    for leaky in [
        r#"{"detail":"secret-token-abc /Users/x"}"#,
        r#"["secret-token-abc","/Users/x"]"#,
        r#""secret-token-abc /Users/x""#,
        r#""rate_limit_exceeded secret""#,
        r#""RATE_LIMIT_EXCEEDED""#,
        r#""secret_code_123""#,
        "true",
        "-1",
        "1.5",
        "4290",
        "99",
    ] {
        let d = error_of(leaky);
        assert_eq!(d, unknown(), "code {leaky}");
        assert!(!format!("{d:?}").contains("secret"), "code {leaky}");
    }
    for ok in ERROR_CODES {
        assert_eq!(error_of(&format!("\"{ok}\"")), vec![Delta::Error { code: Some(ok.to_string()) }]);
    }
    assert_eq!(error_of("429"), vec![Delta::Error { code: Some("429".into()) }]);
    assert_eq!(error_of("null"), vec![Delta::Error { code: None }]);
    let no_code = "data: {\"error\":{\"message\":\"secret\"}}\n\n";
    assert_eq!(all(&[no_code.as_bytes()]).0, vec![Delta::Error { code: None }]);
}

#[test]
fn finish_reason_is_from_our_list_or_a_fixed_value() {
    let fin = |r: &str| {
        let s = format!("data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"{r}\"}}]}}\n\n");
        all(&[s.as_bytes()]).0
    };
    for ok in FINISH_REASONS {
        assert_eq!(fin(ok), vec![Delta::Finish(ok.to_string())]);
    }
    assert_eq!(fin("secret /Users/x"), vec![Delta::Finish(UNKNOWN.into())]);
}

/// GUARD #23 LOW-2 (probe Q5): id and name are bounded on their own, not only by the event cap.
#[test]
fn tool_call_id_and_name_are_bounded() {
    let call = |id: &str, name: &str| {
        let s = format!("data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"{id}\",\"function\":{{\"name\":\"{name}\"}}}}]}}}}]}}\n\n");
        all(&[s.as_bytes()])
    };
    let max = "i".repeat(MAX_TOOL_ID_BYTES);
    let over = "i".repeat(MAX_TOOL_ID_BYTES + 1);
    assert_eq!(call(&max, &max).0.len(), 1);
    assert_eq!(call(&over, "read").1, Err(StreamError::ToolIdTooLong));
    assert_eq!(call("c1", &over).1, Err(StreamError::ToolIdTooLong));
}

/// GUARD #23 LOW-3: after finish_reason, content and tool calls are dropped; usage and [DONE] still count.
#[test]
fn nothing_but_usage_and_done_after_finish() {
    let s = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"a\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"late\",\"tool_calls\":[{\"index\":0,\"id\":\"c\"}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );
    let want =
        vec![Delta::Text("a".into()), Delta::Finish("stop".into()), Delta::Usage { input: 1, output: 2 }, Delta::Done];
    assert_eq!(every_split(s.as_bytes()), (want, Ok(())));
}
