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
    use rf_engine::connection_fixture::{register as register_fixture, Fixture};
    use rf_engine::session::Sessions;
    use rf_engine::test_provider::TestOpener;

    // No store, no byok selection, no user HOME: the fixture owns all account state in memory.
    let connections = Connections::with_presets(Box::new(TestOpener), None, None);
    let mut engine = rf_engine::io::Engine::new(env!("CARGO_PKG_VERSION"), Default::default(), diag);
    let sessions = Sessions::new();
    let workspace = rf_engine::workspace::WorkspaceState::new();
    register_with_sessions(&mut engine, &connections, sessions.clone(), Some(workspace.clone()));
    rf_engine::session::register(&mut engine, sessions.clone());
    rf_engine::workspace::register(&mut engine, workspace, sessions.clone());
    register_fixture(&mut engine, Fixture::new(connections, sessions));

    let input = tokio::io::BufReader::with_capacity(64 * 1024, tokio::io::stdin());
    let code = rt.block_on(engine.serve(input, tokio::io::stdout()));
    std::process::exit(code);
}
