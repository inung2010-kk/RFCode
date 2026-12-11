// R3c: session/prompt end to end over the stdio loop, with a fake model server (synthetic SSE bytes,
// no network, no real provider). Leak regression: provider text other than the answer never reaches stdout.

use rf_engine::connection::{register, Connections, Opener, Unlocked};
use rf_engine::io::{Engine, Limits};
use rf_engine::prompt::{Body, Model, OpenError, Opening, MAX_PROMPT_BYTES};
use serde_json::{json, Map, Value};
use std::{cell::RefCell, rc::Rc, time::Duration};
use tokio::io::{duplex, AsyncBufReadExt, AsyncWriteExt, BufReader};

const INIT: &str = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}"#;
const SECRET: &str = "SECRET-sk-test-0000 /Users/x";

/// What the fake server does with the next prompt.
#[derive(Clone)]
enum Reply {
    /// Stream these bytes, `piece` bytes per read, then end the body.
    Sse {
        bytes: Vec<u8>,
        piece: usize,
    },
    /// Send the first bytes, then never send more and never close.
    Hang(Vec<u8>),
    /// Never answer the request at all (no headers).
    Silent,
    Fail(OpenError),
}

struct Fake {
    reply: Reply,
    seen: RefCell<Vec<String>>,
}

impl Model for Fake {
    fn open(&self, text: &str) -> Opening {
        self.seen.borrow_mut().push(text.to_owned());
        let reply = self.reply.clone();
        Box::pin(async move {
            let (bytes, piece, hang) = match reply {
                Reply::Sse { bytes, piece } => (bytes, piece, false),
                Reply::Hang(bytes) => (bytes, 1 << 20, true),
                Reply::Fail(e) => return Err(e),
                Reply::Silent => std::future::pending().await,
            };
            let (mut tx, rx) = duplex(64);
            tokio::task::spawn_local(async move {
                for c in bytes.chunks(piece) {
                    if tx.write_all(c).await.is_err() {
                        return;
                    }
                }
                if hang {
                    std::future::pending::<()>().await;
                }
            });
            Ok(Box::pin(rx) as Body)
        })
    }
}

fn text_chunk(t: &str) -> String {
    format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{"content":t}}]}))
}
fn finish(r: &str) -> String {
    format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{},"finish_reason":r}]}))
}
fn tool_call(index: usize, id: &str, name: &str, args: &str) -> String {
    format!(
        "data: {}\n\n",
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{
            "index":index,"id":id,"function":{"name":name,"arguments":args}
        }]}}]})
    )
}
fn prompt(id: u64, text: &str) -> String {
    json!({"jsonrpc":"2.0","id":id,"method":"session/prompt",
           "params":{"sessionId":"s1","prompt":[{"type":"text","text":text}]}})
    .to_string()
}

/// The connection layer with one BYOK connection whose model is the fake (`None`: no connection chosen).
struct FakeOpener(Rc<Fake>);
impl Opener for FakeOpener {
    fn build(&self, _: &Unlocked, _: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str> {
        Ok(self.0.clone())
    }
}

/// Runs the engine with `model`, sends INIT and `lines`, reads until the response to the last id, and
/// returns every line the engine wrote after initialize. `cancel_after` sends session/cancel after that
/// many output lines (0: right after `lines`).
async fn talk(model: Option<Rc<Fake>>, lines: &[String], cancel_after: Option<usize>) -> Vec<String> {
    let mut e = Engine::new("9.9.9", Limits::default(), |_| {});
    let fake = model.clone().unwrap_or_else(|| Rc::new(Fake { reply: Reply::Silent, seen: RefCell::default() }));
    let c = Connections::new(Box::new(FakeOpener(fake)), None);
    if model.is_some() {
        let (s, _, _) =
            c.set(Some(json!({"kind": "byok", "params": {"baseUrl": "https://api.example.com/v1", "model": "m"}})));
        assert_eq!(s["state"], "ready");
    }
    register(&mut e, &c);
    let (mut w, ein) = duplex(4096);
    let (eout, cout) = duplex(4096);
    let mut r = BufReader::new(cout).lines();
    let client = async {
        w.write_all(format!("{INIT}\n").as_bytes()).await.unwrap();
        r.next_line().await.unwrap().unwrap();
        for l in lines {
            w.write_all(format!("{l}\n").as_bytes()).await.unwrap();
        }
        let mut got = vec![];
        let c = r#"{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"s1"}}"#;
        if cancel_after == Some(0) {
            w.write_all(format!("{c}\n").as_bytes()).await.unwrap();
        }
        loop {
            let line = r.next_line().await.unwrap().expect("a line");
            let v: Value = serde_json::from_str(&line).unwrap();
            got.push(line);
            if Some(got.len()) == cancel_after {
                w.write_all(format!("{c}\n").as_bytes()).await.unwrap();
            }
            if v.get("id").is_some() {
                break;
            }
        }
        drop(w);
        got
    };
    // A hang (say, cancel not reaching the read) fails the test instead of stalling the suite.
    let both = async { tokio::join!(e.serve(BufReader::new(ein), eout), client).1 };
    tokio::time::timeout(Duration::from_secs(10), both).await.expect("engine answered within 10 s")
}

fn json_of(lines: &[String]) -> Vec<Value> {
    lines.iter().map(|l| serde_json::from_str(l).unwrap()).collect()
}

async fn local<F: std::future::Future>(f: F) -> F::Output {
    tokio::task::LocalSet::new().run_until(f).await
}

fn fake(reply: Reply) -> Rc<Fake> {
    Rc::new(Fake { reply, seen: RefCell::new(vec![]) })
}

#[tokio::test(flavor = "current_thread")]
async fn text_streams_as_updates_then_stop_reason() {
    let bytes = [text_chunk("Hel"), text_chunk("lo"), finish("stop"), "data: [DONE]\n\n".into()].concat();
    for piece in [1, 3, 7, bytes.len()] {
        let m = fake(Reply::Sse { bytes: bytes.clone().into_bytes(), piece });
        let got = json_of(&local(talk(Some(m.clone()), &[prompt(1, "hi")], None)).await);
        let chunk = |t: &str| {
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":
                {"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":t}}}})
        };
        let end = json!({"jsonrpc":"2.0","id":1,"result":{"stopReason":"end_turn"}});
        assert_eq!(got, vec![chunk("Hel"), chunk("lo"), end], "one event is one chunk, piece {piece}");
        assert_eq!(*m.seen.borrow(), vec!["hi".to_string()]);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn finish_reasons_map_to_acp_stop_reasons() {
    for (finish_reason, stop) in [("length", "max_tokens"), ("content_filter", "refusal"), ("tool_calls", "end_turn")] {
        let m = fake(Reply::Sse { bytes: finish(finish_reason).into_bytes(), piece: 5 });
        let got = json_of(&local(talk(Some(m), &[prompt(1, "x")], None)).await);
        assert_eq!(got, vec![json!({"jsonrpc":"2.0","id":1,"result":{"stopReason":stop}})]);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn cancel_before_the_server_answers_ends_with_cancelled() {
    let got = json_of(&local(talk(Some(fake(Reply::Silent)), &[prompt(1, "x")], Some(0))).await);
    assert_eq!(got, vec![json!({"jsonrpc":"2.0","id":1,"result":{"stopReason":"cancelled"}})]);
}

#[tokio::test(flavor = "current_thread")]
async fn cancel_mid_stream_ends_with_cancelled() {
    let m = fake(Reply::Hang(text_chunk("partial").into_bytes()));
    let got = json_of(&local(talk(Some(m), &[prompt(1, "x")], Some(1))).await);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0]["params"]["update"]["content"]["text"], "partial");
    assert_eq!(got[1], json!({"jsonrpc":"2.0","id":1,"result":{"stopReason":"cancelled"}}));
}

/// The leak regression: provider error bodies, messages, codes and garbage never reach the app.
#[tokio::test(flavor = "current_thread")]
async fn provider_text_never_reaches_the_app() {
    let err = |code: Value| format!("data: {}\n\n", json!({"error":{"message":SECRET,"type":SECRET,"code":code}}));
    let cases: Vec<(Reply, Value)> = vec![
        (
            Reply::Sse { bytes: err(json!({"detail":SECRET})).into_bytes(), piece: 3 },
            json!({"code":"provider_error","providerCode":"unknown"}),
        ),
        (
            Reply::Sse { bytes: err(json!(SECRET)).into_bytes(), piece: 3 },
            json!({"code":"provider_error","providerCode":"unknown"}),
        ),
        (
            Reply::Sse { bytes: err(json!("rate_limit_exceeded")).into_bytes(), piece: 3 },
            json!({"code":"provider_error","providerCode":"rate_limit_exceeded"}),
        ),
        (
            Reply::Sse { bytes: format!("data: {{\"choices\":\"{SECRET}\"\n\n").into_bytes(), piece: 2 },
            json!({"code":"stream_malformed"}),
        ),
        (
            Reply::Sse { bytes: format!("data: {SECRET}\n\n").into_bytes(), piece: 4 },
            json!({"code":"stream_malformed"}),
        ),
        (Reply::Sse { bytes: text_chunk("ok").into_bytes(), piece: 2 }, json!({"code":"stream_truncated"})),
        (Reply::Fail(OpenError::Status(401)), json!({"code":"provider_status","status":401})),
        (Reply::Fail(OpenError::Status(9999)), json!({"code":"provider_status","status":0})),
        (Reply::Fail(OpenError::Unreachable), json!({"code":"provider_unreachable"})),
        (Reply::Fail(OpenError::NotWired), json!({"code":"unsupported"})),
    ];
    for (i, (reply, want)) in cases.into_iter().enumerate() {
        let lines = local(talk(Some(fake(reply)), &[prompt(1, "x")], None)).await;
        let all = lines.concat();
        assert!(!all.contains("SECRET") && !all.contains("sk-") && !all.contains("/Users"), "case {i}: {all}");
        let got = json_of(&lines);
        let last = got.last().unwrap();
        assert_eq!(last["error"]["code"], -32603, "case {i}");
        assert_eq!(last["error"]["message"], "Internal error", "case {i}");
        let mut want = want;
        want["sessionId"] = json!("s1");
        let error = got.iter().find(|v| v["method"] == "_rf/error").expect("an _rf/error");
        assert_eq!(error["params"], want, "case {i}");
    }
}

/// G2E-M2 (MT7): a real-provider build must fail a ToolCall closed, with no approval request.
#[cfg(not(feature = "test-provider"))]
#[tokio::test(flavor = "current_thread")]
async fn a_real_provider_tool_call_fails_closed_without_permission() {
    let sse =
        [text_chunk("x"), tool_call(0, "call_1", "write_file", "{}"), finish("tool_calls"), "data: [DONE]\n\n".into()]
            .concat();
    let got = json_of(
        &local(talk(Some(fake(Reply::Sse { bytes: sse.into_bytes(), piece: 7 })), &[prompt(1, "x")], None)).await,
    );
    assert!(!got.iter().any(|v| v["method"] == "session/request_permission"), "{got:?}");
    assert!(
        got.iter().any(|v| v["method"] == "_rf/error" && v["params"]["code"] == "tool_execution_unavailable"),
        "{got:?}"
    );
    assert_eq!(got.last().unwrap()["error"]["code"], -32603, "{got:?}");
}

/// G2E-M2 (MT8/MT9 + call id/args): a synthetic approval is only reachable for exactly one
/// complete call that ends with `tool_calls` and a valid, duplicate-free JSON object.
#[cfg(feature = "test-provider")]
#[tokio::test(flavor = "current_thread")]
async fn malformed_or_multiple_tool_calls_never_emit_a_permission_request() {
    let done = "data: [DONE]\n\n";
    let cases = [
        (
            "two calls",
            [tool_call(0, "a", "write", "{}"), tool_call(1, "b", "write", "{}"), finish("tool_calls"), done.into()]
                .concat(),
        ),
        ("finish stop", [tool_call(0, "a", "write", "{}"), finish("stop"), done.into()].concat()),
        ("empty call id", [tool_call(0, "", "write", "{}"), finish("tool_calls"), done.into()].concat()),
        (
            "duplicate args key",
            [tool_call(0, "a", "write", r#"{"path":"a","path":"b"}"#), finish("tool_calls"), done.into()].concat(),
        ),
    ];
    for (label, sse) in cases {
        let got = json_of(
            &local(talk(Some(fake(Reply::Sse { bytes: sse.into_bytes(), piece: 9 })), &[prompt(1, "x")], None)).await,
        );
        assert!(!got.iter().any(|v| v["method"] == "session/request_permission"), "{label}: {got:?}");
        assert!(
            got.iter().any(|v| v["method"] == "_rf/error" && v["params"]["code"] == "tool_execution_unavailable"),
            "{label}: {got:?}"
        );
        assert_eq!(got.last().unwrap()["error"]["code"], -32603, "{label}: {got:?}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn no_connection_never_calls_a_model() {
    let got = json_of(&local(talk(None, &[prompt(1, "x")], None)).await);
    assert_eq!(
        got[0],
        json!({"jsonrpc":"2.0","method":"_rf/error","params":{"code":"no_connection","sessionId":"s1"}})
    );
    assert_eq!(got[1]["error"]["code"], -32603);
}

#[tokio::test(flavor = "current_thread")]
async fn bad_prompts_are_refused_before_the_model() {
    let big = "a".repeat(MAX_PROMPT_BYTES + 1);
    let p = |params: Value| json!({"jsonrpc":"2.0","id":1,"method":"session/prompt","params":params}).to_string();
    for bad in [
        p(json!({"sessionId":"s1","text":"old draft shape"})),
        p(json!({"sessionId":"s1","prompt":[]})),
        p(json!({"sessionId":"s1","prompt":[{"type":"image","data":"x"}]})),
        p(json!({"sessionId":"s1","prompt":[{"type":"resource_link","text":"x"}]})),
        p(json!({"sessionId":"","prompt":[{"type":"text","text":"x"}]})),
        p(json!({"sessionId":"s1","prompt":[{"type":"text","text":big}]})),
    ] {
        let m = fake(Reply::Sse { bytes: vec![], piece: 1 });
        let got = json_of(&local(talk(Some(m.clone()), &[bad], None)).await);
        assert!(got.iter().any(|v| v["params"]["code"] == "invalid_params"));
        assert!(m.seen.borrow().is_empty());
    }
    // Two text blocks are joined with a newline.
    let m = fake(Reply::Sse { bytes: finish("stop").into_bytes(), piece: 9 });
    let two = p(json!({"sessionId":"s1","prompt":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}));
    local(talk(Some(m.clone()), &[two], None)).await;
    assert_eq!(*m.seen.borrow(), vec!["a\nb".to_string()]);
}
