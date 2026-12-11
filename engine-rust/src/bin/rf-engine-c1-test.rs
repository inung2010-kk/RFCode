//! G4-C1 engine entry: the real stdio loop, sessions, workspace and the *synthetic* connection
//! coordinator (fake browser/CLI and in-memory SecretStore). It is built only with the non-default
//! `test-provider` feature in a debug profile; release builds are refused by build.rs.

use std::io::Write;

fn diag(msg: &str) {
    let _ = std::io::stderr().write_all(rf_engine::server::diag_line(msg).as_bytes());
}

fn main() {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_time().build() else {
        diag("runtime start failed");
        std::process::exit(rf_engine::EXIT_PEER);
    };
    use rf_engine::connection::{register_with_sessions, Connections};
    use rf_engine::connection_fixture::{register as register_fixture, Fixture, Scenario};
    use rf_engine::session::Sessions;
    use rf_engine::test_provider::TestOpener;

    // The test binary takes one optional scenario argument (never an env switch). No store, no
    // byok selection, no user HOME: the fake CLI owns all state in memory.
    let scenario = std::env::args().nth(1).as_deref().and_then(Scenario::parse).unwrap_or(Scenario::SignedOut);
    let connections = Connections::with_presets(Box::new(TestOpener), None, None);
    let mut engine = rf_engine::io::Engine::new(env!("CARGO_PKG_VERSION"), Default::default(), diag);
    let sessions = Sessions::new();
    let workspace = rf_engine::workspace::WorkspaceState::new();
    register_with_sessions(&mut engine, &connections, sessions.clone(), Some(workspace.clone()));
    rf_engine::session::register(&mut engine, sessions.clone());
    rf_engine::workspace::register(&mut engine, workspace.clone(), sessions.clone());
    register_fixture(&mut engine, Fixture::with_workspace(connections, sessions, scenario, Some(workspace)));

    let input = tokio::io::BufReader::with_capacity(64 * 1024, tokio::io::stdin());
    let code = rt.block_on(engine.serve(input, tokio::io::stdout()));
    std::process::exit(code);
}
