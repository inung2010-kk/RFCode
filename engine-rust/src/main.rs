// rf-engine entry: stdio JSON-RPC, no ports, no UI (RF-ENGINE-ARCH §2, §2.4; ADR-0001 §4.2).
// stdout is written only by the io writer task; diagnostics go to stderr (§5.1 M2).

use std::io::Write;

fn diag(msg: &str) {
    let _ = std::io::stderr().write_all(rf_engine::server::diag_line(msg).as_bytes());
}

fn main() {
    // `claude` starts the engine again as its hook and permission bridge (ADR-0002 §4).
    #[cfg(unix)]
    {
        use rf_engine::provider::claude_code::child;
        let (stdin, stdout) = (std::io::stdin, std::io::stdout);
        match std::env::args().nth(1).as_deref() {
            Some("bridge-hook") => std::process::exit(child::hook_main(stdin().lock(), stdout(), std::io::stderr())),
            Some("bridge-mcp") => std::process::exit(child::mcp_main(stdin().lock(), stdout().lock())),
            _ => {}
        }
    }
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_time().build() else {
        diag("runtime start failed");
        std::process::exit(rf_engine::EXIT_PEER);
    };
    use rf_engine::connection::{default_store, register_with_sessions, Connections, Unwired};
    // Terminal mode (E17a, RF-ENGINE-ARCH §3.3): same connection layer, no protocol on stdout.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| rf_engine::cli::COMMANDS.contains(&a.as_str())) {
        let c = Connections::new(Box::new(Unwired), default_store());
        std::process::exit(rf_engine::cli::stdio_main(&args, &c));
    }
    let mut engine = rf_engine::io::Engine::new(env!("CARGO_PKG_VERSION"), Default::default(), diag);
    // ADR 0005: session/prompt and the connection methods; every turn goes through the lock check (§5.1).
    // G2-E adds the one-session guard and session/new; no provider is opened by session creation.
    let connections = Connections::new(Box::new(Unwired), default_store());
    let sessions = rf_engine::session::Sessions::new();
    let workspace = rf_engine::workspace::WorkspaceState::new();
    register_with_sessions(&mut engine, &connections, sessions.clone(), Some(workspace.clone()));
    rf_engine::session::register(&mut engine, sessions.clone());
    rf_engine::workspace::register(&mut engine, workspace, sessions);
    let input = tokio::io::BufReader::with_capacity(64 * 1024, tokio::io::stdin());
    let code = rt.block_on(engine.serve(input, tokio::io::stdout()));
    // Exit without dropping the runtime: a blocking stdin read may still be parked on its thread.
    std::process::exit(code);
}
