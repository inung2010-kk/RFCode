// The async stdio loop (ADR-0001 §4.2–4.3): I1, I2, cancel, T1 in-flight cap (full gate refuses, never blocks
// the reader: GUARD #14 P1, P2), T3 shutdown grace.
// In-process over small duplex pipes so a slow or absent reader really pushes back.

use rf_engine::io::{Ctx, Engine, Limits};
use serde_json::{json, Value};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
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

#[tokio::test(flavor = "current_thread")]
async fn cancel_stops_updates_and_answers_cancelled_other_session_keeps_going() {
    let ((mut w, mut r), run) = start(engine(Limits::default()));
    let client = async move {
        send(&mut w, INIT).await;
        next(&mut r).await;
        send(&mut w, &req(1, "test/stream", json!({"sessionId":"a","n":1_000_000}))).await;
        while next(&mut r).await["params"]["i"] != 5 {}
        send(&mut w, r#"{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"b"}}"#).await;
        send(&mut w, r#"{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"a"}}"#).await;
        let mut updates = 6;
        let last = loop {
            let m = next(&mut r).await;
            if m.get("id").is_some() {
                break m;
            }
            updates += 1;
        };
        assert_eq!(last, json!({"jsonrpc":"2.0","id":1,"result":{"stopReason":"cancelled"}}));
        assert!(updates < 6 + 64 + 2, "only what was already queued may follow the cancel: {updates}");
        send(&mut w, &req(2, "test/stream", json!({"sessionId":"a","n":3}))).await;
        for _ in 0..3 {
            assert_eq!(next(&mut r).await["method"], "session/update");
        }
        assert_eq!(next(&mut r).await["result"]["stopReason"], "end_turn");
        drop(w);
        assert!(r.next_line().await.unwrap().is_none());
    };
    let (code, ()) = tokio::join!(run, client);
    assert_eq!(code, 0);
}

#[tokio::test(flavor = "current_thread")]
async fn t1_in_flight_cap_holds_and_overflow_is_refused_not_queued() {
    let (now, peak) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let mut e = engine(Limits { in_flight: 3, ..Limits::default() });
    let (n, p) = (now.clone(), peak.clone());
    e.register(
        "test/slow",
        Rc::new(move |_, _| {
            let (n, p) = (n.clone(), p.clone());
            Box::pin(async move {
                n.set(n.get() + 1);
                p.set(p.get().max(n.get()));
                tokio::time::sleep(Duration::from_millis(10)).await;
                n.set(n.get() - 1);
                Ok(json!({}))
            })
        }),
    );
    let ((mut w, mut r), run) = start(e);
    let client = async move {
        send(&mut w, INIT).await;
        next(&mut r).await;
        for id in 1..=100 {
            send(&mut w, &req(id, "test/slow", json!({}))).await;
        }
        // Every request gets exactly one answer: a result, or the T1 refusal while the gate is full.
        let (mut ok, mut refused) = (0, 0);
        for _ in 0..100 {
            let m = next(&mut r).await;
            if m["result"].is_object() {
                ok += 1;
            } else {
                assert_eq!(m["error"], json!({"code":-32001,"message":"Server busy"}));
                refused += 1;
            }
        }
        assert!(ok >= 3 && ok + refused == 100, "ok {ok} refused {refused}");
    };
    let (code, ()) = tokio::join!(run, client);
    assert_eq!((code, peak.get()), (0, 3));
}

#[tokio::test(flavor = "current_thread")]
async fn t3_shutdown_waits_the_grace_period_then_exits_0_after_flushing() {
    let grace = Duration::from_millis(300);
    let mut e = engine(Limits { shutdown_grace: grace, ..Limits::default() });
    e.register("test/stuck", Rc::new(|_, _| Box::pin(std::future::pending())));
    let ((mut w, mut r), run) = start(e);
    let client = async move {
        send(&mut w, INIT).await;
        send(&mut w, &req(1, "test/stuck", json!({}))).await;
        send(&mut w, &req(2, "test/stream", json!({"sessionId":"s","n":1_000_000}))).await;
        drop(w); // stdin EOF with one stuck and one cooperative request running
        let mut out = vec![];
        while let Some(l) = r.next_line().await.unwrap() {
            out.push(serde_json::from_str::<Value>(&l).unwrap());
        }
        out
    };
    let t = std::time::Instant::now();
    let (code, out) = tokio::join!(run, client);
    let took = t.elapsed();
    assert_eq!(code, 0);
    assert!(took >= grace && took < grace + Duration::from_millis(500), "{took:?}");
    assert_eq!(out[0]["id"], 0);
    let last = out.iter().rfind(|m| m.get("id").is_some()).unwrap();
    assert_eq!(*last, json!({"jsonrpc":"2.0","id":2,"result":{"stopReason":"cancelled"}}));
    assert!(out.iter().all(|m| m["id"] != 1), "the stuck request is dropped at shutdown, never answered late");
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
        assert_eq!(over, json!({"jsonrpc":"2.0","id":2,"error":{"code":-32001,"message":"Server busy"}}));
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

/// G4-A: list/close are control calls and are not refused when every prompt slot is used.
#[tokio::test(flavor = "current_thread")]
async fn control_methods_work_when_all_prompt_slots_are_used() {
    let mut e = full_gate();
    e.register("_rf/session/list", Rc::new(|_, _| Box::pin(async { Ok(json!({"sessions": []})) })));
    let ((mut w, mut r), run) = start(e);
    let client = async move {
        send(&mut w, INIT).await;
        next(&mut r).await;
        send(&mut w, &req(1, "test/wait", json!({"sessionId":"a"}))).await;
        send(&mut w, &req(2, "_rf/session/list", json!({}))).await;
        let listed = tokio::time::timeout(Duration::from_millis(500), next(&mut r)).await.expect("list answered");
        assert_eq!(listed, json!({"jsonrpc":"2.0","id":2,"result":{"sessions":[]}}));
        send(&mut w, r#"{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"a"}}"#).await;
        let done = tokio::time::timeout(Duration::from_millis(500), next(&mut r)).await.expect("cancel handled");
        assert_eq!(done["id"], 1);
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
    assert_eq!(out[0]["error"]["message"], "Server busy");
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

thread_local! {
    // Per test thread (each current_thread test has its own), so parallel tests never share it.
    static BUSY_LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}
fn count_busy(line: &str) {
    if line.starts_with("in-flight limit") {
        BUSY_LINES.with(|l| l.borrow_mut().push(line.to_string()));
    }
}
fn busy_lines() -> Vec<String> {
    BUSY_LINES.with(|l| l.borrow().clone())
}

/// GUARD #14 LOW-5: a burst of refusals writes one stderr line, plus one count line, not one per request.
#[tokio::test(flavor = "current_thread")]
async fn busy_diagnostics_are_one_line_per_burst() {
    let mut e = Engine::new("9.9.9", Limits { in_flight: 1, ..Limits::default() }, count_busy);
    e.register(
        "test/wait",
        Rc::new(|_, ctx: Ctx| {
            Box::pin(async move {
                ctx.cancelled().await;
                Ok(json!({"stopReason": "cancelled"}))
            })
        }),
    );
    let ((mut w, mut r), run) = start(e);
    let client = async move {
        send(&mut w, INIT).await;
        next(&mut r).await;
        send(&mut w, &req(1, "test/wait", json!({"sessionId":"a"}))).await;
        for id in 2..=51 {
            send(&mut w, &req(id, "test/wait", json!({"sessionId":"b"}))).await;
            assert_eq!(next(&mut r).await["error"]["code"], -32001);
        }
        assert_eq!(busy_lines().len(), 1, "one line for the whole burst");
        // GUARD #21 LOW-1: the count line comes when a slot is taken again, not only at EOF.
        let cancel =
            |s: &str| format!(r#"{{"jsonrpc":"2.0","method":"session/cancel","params":{{"sessionId":"{s}"}}}}"#);
        send(&mut w, &cancel("a")).await;
        assert_eq!(next(&mut r).await["id"], 1);
        send(&mut w, &req(52, "test/wait", json!({"sessionId":"c"}))).await;
        send(&mut w, &cancel("c")).await;
        assert_eq!(next(&mut r).await["id"], 52);
        assert_eq!(busy_lines().len(), 2, "count line before EOF");
        assert!(busy_lines()[1].contains("50 requests refused"), "{:?}", busy_lines());
        drop(w);
    };
    let (code, ()) = tokio::join!(run, client);
    assert_eq!(code, 0);
    assert_eq!(busy_lines().len(), 2, "nothing more at EOF: the burst was already counted");
}
