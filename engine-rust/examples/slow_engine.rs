//! Test-only engine for the app's consumer tests (`RF_ENGINE_SLOW_BINARY`). Not part of the release binary.
//! The real stdio loop (`io::Engine`, default `Limits`) plus one slow handler: `session/prompt` holds
//! its in-flight slot until `session/cancel` for its session, so the cap (-32001, ADR-0001 amend 1) and
//! "engine killed while requests are pending" can be reached from outside.
//! Build: cargo build --release --locked --example slow_engine

use std::{io::Write, rc::Rc};

fn diag(msg: &str) {
    let _ = std::io::stderr().write_all(rf_engine::server::diag_line(msg).as_bytes());
}

fn main() {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_time().build() else {
        std::process::exit(rf_engine::EXIT_PEER);
    };
    let mut engine = rf_engine::io::Engine::new(env!("CARGO_PKG_VERSION"), Default::default(), diag);
    engine.register(
        "session/prompt",
        Rc::new(|_, ctx| {
            Box::pin(async move {
                ctx.cancelled().await;
                Ok(serde_json::json!({ "stopReason": "cancelled" }))
            })
        }),
    );
    let input = tokio::io::BufReader::with_capacity(64 * 1024, tokio::io::stdin());
    std::process::exit(rt.block_on(engine.serve(input, tokio::io::stdout())));
}
