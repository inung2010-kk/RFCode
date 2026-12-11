//! Test-only synthetic provider (G2-E). It is compiled only with the non-default `test-provider`
//! feature and only in debug builds; the separate `rf-engine-g2-test` binary uses it. It never
//! opens a socket, reads a credential or writes a file. Scenarios are fixed prompt strings.

#[cfg(not(debug_assertions))]
compile_error!("the test-provider feature is not allowed without debug assertions");

use std::rc::Rc;

use serde_json::{json, Value};
use tokio::io::{duplex, AsyncWriteExt};

use crate::connection::{Opener, Unlocked};
use crate::prompt::{Body, Model, OpenError, Opening};

pub struct TestOpener;

impl Opener for TestOpener {
    fn build(
        &self,
        _unlocked: &Unlocked,
        _params: &serde_json::Map<String, Value>,
    ) -> Result<Rc<dyn Model>, &'static str> {
        Ok(Rc::new(TestModel))
    }
}

struct TestModel;

impl Model for TestModel {
    fn open(&self, text: &str) -> Opening {
        let scenario = match text {
            "[g2:stream]" => Scenario::Stream,
            "[g2:permission]" => Scenario::Permission,
            "[g2:slow]" => Scenario::Slow,
            "[g2:load]" => Scenario::Load,
            "[g4b:simulation]" => Scenario::G4b,
            _ => return Box::pin(async { Err(OpenError::InvalidParams) }),
        };
        Box::pin(async move {
            let (bytes, chunk_size, delay) = scenario.bytes();
            let (mut tx, rx) = duplex(64 * 1024);
            tokio::task::spawn_local(async move {
                for chunk in bytes.chunks(chunk_size) {
                    if tx.write_all(chunk).await.is_err() {
                        return;
                    }
                    if let Some(delay) = delay {
                        tokio::time::sleep(delay).await;
                    }
                }
            });
            Ok(Box::pin(rx) as Body)
        })
    }
}

enum Scenario {
    Stream,
    Permission,
    Slow,
    Load,
    G4b,
}

impl Scenario {
    fn bytes(&self) -> (Vec<u8>, usize, Option<std::time::Duration>) {
        match self {
            Self::Stream => (sse([text("Hello"), text(" from G2."), finish("stop"), done()]), 16 * 1024, None),
            Self::Permission => (
                sse([
                    text("Preparing simulated tool."),
                    tool_call("g2_demo_1", "write_file", r#"{"path":"/tmp/rf-g2-simulation.txt"}"#),
                    finish("tool_calls"),
                    done(),
                ]),
                16 * 1024,
                None,
            ),
            Self::G4b => (
                sse([
                    text("Preparing simulated write."),
                    tool_call("g4b_demo_1", "write_file", r#"{"path":"g4b-simulation.txt"}"#),
                    finish("tool_calls"),
                    done(),
                ]),
                16 * 1024,
                None,
            ),
            Self::Slow => {
                let mut events = Vec::new();
                for i in 0..40 {
                    events.push(text(&format!("slow {i}")));
                }
                events.push(finish("stop"));
                events.push(done());
                (sse(events), 128, Some(std::time::Duration::from_millis(100)))
            }
            Self::Load => {
                let mut events = Vec::with_capacity(10_002);
                let chunk = "x".repeat(1024);
                for _ in 0..10_000 {
                    events.push(text(&chunk));
                }
                events.push(finish("stop"));
                events.push(done());
                (sse(events), 16 * 1024, None)
            }
        }
    }
}

fn sse(events: impl IntoIterator<Item = String>) -> Vec<u8> {
    let mut out = String::new();
    for event in events {
        out.push_str(&event);
    }
    out.into_bytes()
}

fn text(text: &str) -> String {
    data(json!({"choices":[{"index":0,"delta":{"content":text}}]}))
}

fn tool_call(id: &str, name: &str, args: &str) -> String {
    data(json!({"choices":[{"index":0,"delta":{"tool_calls":[{
        "index":0,
        "id":id,
        "function":{"name":name,"arguments":args}
    }]}}]}))
}

fn finish(reason: &str) -> String {
    data(json!({"choices":[{"index":0,"delta":{},"finish_reason":reason}]}))
}

fn done() -> String {
    "data: [DONE]\n\n".to_owned()
}

fn data(value: Value) -> String {
    format!("data: {value}\n\n")
}
