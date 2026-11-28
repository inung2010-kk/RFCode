// rf-engine entry: stdio JSON-RPC, no ports, no UI (RF-ENGINE-ARCH §2, §2.4).
// stdout is written only by rf_engine::run; diagnostics go to stderr (§5.1 M2).

use std::io::{self, Write};

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let code = rf_engine::run(&mut stdin.lock(), &mut stdout.lock(), |msg| {
        let _ = io::stderr().write_all(rf_engine::server::diag_line(msg).as_bytes());
    });
    std::process::exit(code);
}
