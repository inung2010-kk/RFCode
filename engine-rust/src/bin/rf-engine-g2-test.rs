//! G2-E test engine: the real stdio loop, session guard, prompt and permission code with a
//! synthetic provider. Built only with `--features test-provider` in a debug profile; it is not a
//! release artifact and never opens a network connection or reads a credential.

use std::io::Write;

use serde_json::json;

fn diag(msg: &str) {
    let _ = std::io::stderr().write_all(rf_engine::server::diag_line(msg).as_bytes());
}

fn main() {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_time().build() else {
        diag("runtime start failed");
        std::process::exit(rf_engine::EXIT_PEER);
    };
    use rf_engine::connection::{register_with_sessions, Connections};
    use rf_engine::session::Sessions;
    use rf_engine::test_provider::TestOpener;

    let connections = Connections::with_presets(Box::new(TestOpener), None, None);
    // BUG-G4C1-3: the app blocks Send unless capabilities say this synthetic connection can chat.
    connections.use_fixture_capabilities();
    let (status, _, _) = connections.set(Some(json!({
        "kind": "byok",
        "params": {"baseUrl": "https://synthetic.invalid/v1", "model": "g2-synthetic"}
    })));
    if status["state"] != "ready" {
        diag("synthetic connection is not ready");
        std::process::exit(rf_engine::EXIT_PEER);
    }

    let mut engine = rf_engine::io::Engine::new(env!("CARGO_PKG_VERSION"), Default::default(), diag);
    let sessions = Sessions::new();
    let workspace = rf_engine::workspace::WorkspaceState::new();
    register_with_sessions(&mut engine, &connections, sessions.clone(), Some(workspace.clone()));
    rf_engine::session::register(&mut engine, sessions.clone());
    rf_engine::workspace::register(&mut engine, workspace, sessions);

    let input = tokio::io::BufReader::with_capacity(64 * 1024, tokio::io::stdin());
    let code = rt.block_on(engine.serve(input, tokio::io::stdout()));
    std::process::exit(code);
}
