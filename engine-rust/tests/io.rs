// The async stdio loop (ADR-0001 §4.2): I1, I2, and a full in-flight gate never blocks the reader (P1, P2).
// Cancel, T1 and T3 details follow in R2c.
// In-process over small duplex pipes so a slow or absent reader really pushes back.

use rf_engine::io::{Ctx, Engine, Limits};
use serde_json::{json, Value};
use std::{rc::Rc, time::Duration};
use tokio::io::{duplex, AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};

const INIT: &str = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}"#;

fn engine(limits: Limits) -> Engine {
    let mut e = Engine::new("9.9.9", limits, |_| {});
    // test/stream {sessionId, n}: n session/update notifications, then a stopReason.
    e.register(
        "test/stream",
        Rc::new(|p: Option<Value>, ctx: Ctx| {
            Box::pin(async move {
                let p = p.unwrap_or_default();
                for i in 0..p["n"].as_u64().unwrap_or(0) {
                    let update = json!({"sessionId": p["sessionId"], "i": i});
                    if ctx.notify("session/update", &update).await.is_err() {
                        return Ok(json!({"stopReason": "cancelled"}));
                    }
                    tokio::task::yield_now().await;
                }
                Ok(json!({"stopReason": "end_turn"}))
            })
        }),
    );
    e
}

type Client = (DuplexStream, Lines<BufReader<DuplexStream>>);

/// Starts `e` on 4 KiB pipes and returns (stdin writer, stdout lines, exit-code future).
fn start(e: Engine) -> (Client, impl std::future::Future<Output = i32>) {
    let (cin, ein) = duplex(4096);
    let (eout, cout) = duplex(4096);
    ((cin, BufReader::new(cout).lines()), e.serve(BufReader::new(ein), eout))
}

async fn send(w: &mut DuplexStream, line: &str) {
    w.write_all(format!("{line}\n").as_bytes()).await.unwrap();
}

async fn next(r: &mut Lines<BufReader<DuplexStream>>) -> Value {
    serde_json::from_str(&r.next_line().await.unwrap().expect("a line")).unwrap()
}

fn req(id: u64, method: &str, params: Value) -> String {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string()
}

#[tokio::test(flavor = "current_thread")]
async fn i2_ten_thousand_notifications_arrive_complete_and_in_order() {
    let ((mut w, mut r), run) = start(engine(Limits::default()));
    let client = async {
        send(&mut w, INIT).await;
        next(&mut r).await;
        send(&mut w, &req(1, "test/stream", json!({"sessionId":"s","n":10_000}))).await;
        for i in 0..10_000u64 {
            if i % 500 == 0 {
                tokio::time::sleep(Duration::from_millis(2)).await; // a slow reader
            }
            let m = next(&mut r).await;
            assert_eq!((m["method"].as_str(), m["params"]["i"].as_u64()), (Some("session/update"), Some(i)));
        }
        assert_eq!(next(&mut r).await, json!({"jsonrpc":"2.0","id":1,"result":{"stopReason":"end_turn"}}));
        drop(w);
        assert!(r.next_line().await.unwrap().is_none());
    };
    let (code, ()) = tokio::join!(run, client);
    assert_eq!(code, 0);
}

#[tokio::test(flavor = "current_thread")]
async fn i1_unread_stdout_does_not_deadlock_requests() {
    let ((mut w, mut r), run) = start(engine(Limits::default()));
    let writer = async move {
        send(&mut w, INIT).await;
        for id in 1..=10_000u64 {
            send(&mut w, &req(id, "test/stream", json!({"sessionId":"s","n":0}))).await;
        }
    };
    let reader = async move {
        tokio::time::sleep(Duration::from_millis(300)).await; // nobody reads stdout meanwhile
        next(&mut r).await;
        let mut seen = vec![false; 10_001];
        for _ in 0..10_000 {
            seen[next(&mut r).await["id"].as_u64().unwrap() as usize] = true;
        }
        assert!(seen[1..].iter().all(|s| *s));
        assert!(r.next_line().await.unwrap().is_none());
    };
    let (code, (), ()) = tokio::join!(run, writer, reader);
    assert_eq!(code, 0);
}

/// GUARD probe setup: in_flight 1, a handler that waits for its cancel, grace 300 ms.
fn full_gate() -> Engine {
    let mut e = engine(Limits { in_flight: 1, shutdown_grace: Duration::from_millis(300), ..Limits::default() });
    e.register(
        "test/wait",
        Rc::new(|_, ctx: Ctx| {
            Box::pin(async move {
                ctx.cancelled().await;
                Ok(json!({"stopReason": "cancelled"}))
            })
        }),
    );
    e
}

#[tokio::test(flavor = "current_thread")]
async fn p1_full_gate_still_reads_cancel_and_refuses_the_overflow() {
    let ((mut w, mut r), run) = start(full_gate());
    let client = async move {
        send(&mut w, INIT).await;
        next(&mut r).await;
        send(&mut w, &req(1, "test/wait", json!({"sessionId":"a"}))).await;
        send(&mut w, &req(2, "test/wait", json!({"sessionId":"b"}))).await;
        let over = tokio::time::timeout(Duration::from_millis(500), next(&mut r)).await.expect("overflow answered");
        assert_eq!(over, json!({"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"Too many requests"}}));
        send(&mut w, r#"{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"a"}}"#).await;
        let done = tokio::time::timeout(Duration::from_millis(500), next(&mut r)).await.expect("cancel handled");
        assert_eq!(done, json!({"jsonrpc":"2.0","id":1,"result":{"stopReason":"cancelled"}}));
        // The slot is free again.
        send(&mut w, &req(3, "test/stream", json!({"sessionId":"a","n":0}))).await;
        assert_eq!(next(&mut r).await["id"], 3);
        drop(w);
        assert!(r.next_line().await.unwrap().is_none());
    };
    let (code, ()) = tokio::join!(run, client);
    assert_eq!(code, 0);
}

#[tokio::test(flavor = "current_thread")]
async fn p2_full_gate_stdin_eof_exits_within_the_grace() {
    let ((mut w, mut r), run) = start(full_gate());
    let client = async move {
        send(&mut w, INIT).await;
        next(&mut r).await;
        send(&mut w, &req(1, "test/wait", json!({"sessionId":"a"}))).await;
        send(&mut w, &req(2, "test/wait", json!({"sessionId":"b"}))).await;
        drop(w);
        let mut out = vec![];
        while let Some(l) = r.next_line().await.unwrap() {
            out.push(serde_json::from_str::<Value>(&l).unwrap());
        }
        out
    };
    let t = std::time::Instant::now();
    let (code, out) = tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(run, client) })
        .await
        .expect("engine exits after stdin EOF even with a full gate");
    assert_eq!(code, 0);
    assert!(t.elapsed() < Duration::from_millis(300), "a cooperative request needs no grace: {:?}", t.elapsed());
    assert_eq!(out.len(), 2, "{out:?}");
    assert_eq!(out[0]["error"]["message"], "Too many requests");
    assert_eq!(out[1], json!({"jsonrpc":"2.0","id":1,"result":{"stopReason":"cancelled"}}));
}

#[tokio::test(flavor = "current_thread")]
async fn cancel_with_empty_session_id_does_not_reach_requests_without_one() {
    let ((mut w, mut r), run) = start(full_gate());
    let client = async move {
        send(&mut w, INIT).await;
        next(&mut r).await;
        send(&mut w, &req(1, "test/wait", json!({}))).await;
        send(&mut w, r#"{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":""}}"#).await;
        let quiet = tokio::time::timeout(Duration::from_millis(200), next(&mut r)).await;
        assert!(quiet.is_err(), "nothing may answer: {quiet:?}");
        drop(w);
        assert_eq!(next(&mut r).await["result"]["stopReason"], "cancelled"); // shutdown reaches it
    };
    let (code, ()) = tokio::join!(run, client);
    assert_eq!(code, 0);
}
