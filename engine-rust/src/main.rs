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
        if std::env::args().nth(1).as_deref() == Some("bridge-hook") {
            let stdin = std::io::stdin().lock();
            std::process::exit(child::hook_main(stdin, std::io::stdout(), std::io::stderr()));
        }
    }
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_time().build() else {
        diag("runtime start failed");
        std::process::exit(rf_engine::EXIT_PEER);
    };
    let mut engine = rf_engine::io::Engine::new(env!("CARGO_PKG_VERSION"), Default::default(), diag);
    // No connection can be chosen yet (E13), so a prompt answers `_rf/error {code: "no_connection"}`.
    engine.register("session/prompt", rf_engine::prompt::handler(None));
    let input = tokio::io::BufReader::with_capacity(64 * 1024, tokio::io::stdin());
    let code = rt.block_on(engine.serve(input, tokio::io::stdout()));
    // Exit without dropping the runtime: a blocking stdin read may still be parked on its thread.
    std::process::exit(code);
}
