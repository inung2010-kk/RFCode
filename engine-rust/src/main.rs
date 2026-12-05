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
    use rf_engine::connection::{default_store, register, Connections, Unwired};
    // Terminal mode (E17a, RF-ENGINE-ARCH §3.3): same connection layer, no protocol on stdout.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| rf_engine::cli::COMMANDS.contains(&a.as_str())) {
        use std::io::IsTerminal;
        let c = Connections::new(Box::new(Unwired), default_store());
        let tty = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        let (mut input, mut out, mut err) = (std::io::stdin().lock(), std::io::stdout(), std::io::stderr());
        let out_tty = std::io::stdout().is_terminal();
        let presets = std::env::current_exe().ok().and_then(|e| rf_engine::presets::bundle_path(&e));
        let t = rf_engine::cli::Term {
            input: &mut input,
            out: &mut out,
            err: &mut err,
            tty,
            out_tty,
            presets: presets.as_deref(),
        };
        std::process::exit(rf_engine::cli::main(&args, &c, t));
    }
    let mut engine = rf_engine::io::Engine::new(env!("CARGO_PKG_VERSION"), Default::default(), diag);
    // ADR 0005: session/prompt and the connection methods; every turn goes through the lock check (§5.1).
    register(&mut engine, &Connections::new(Box::new(Unwired), default_store()));
    let input = tokio::io::BufReader::with_capacity(64 * 1024, tokio::io::stdin());
    let code = rt.block_on(engine.serve(input, tokio::io::stdout()));
    // Exit without dropping the runtime: a blocking stdin read may still be parked on its thread.
    std::process::exit(code);
}
