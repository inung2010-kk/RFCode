//! rf-engine (Rust). Wire contract: RF-ENGINE-ARCH v1.5.2 §2, identical to the Bun engine in engine/.

pub mod jsonrpc;
pub mod provider;
pub mod server;
pub mod sse;

use std::io::{self, BufRead, Write};

/// Exit codes the app relies on (§2.4): 0 = stdin EOF or the app closed our stdout, 2 = broken peer.
pub const EXIT_OK: i32 = 0;
pub const EXIT_PEER: i32 = 2;

/// The stdio loop. Single-threaded and blocking on purpose: a write to a full stdout pipe blocks,
/// so the engine stops reading stdin and nothing piles up in memory (GUARD #3 MEDIUM-1).
pub fn run<R: BufRead, W: Write>(input: &mut R, output: &mut W, diag: fn(&str)) -> i32 {
    let mut conn = server::Connection::new(env!("CARGO_PKG_VERSION"), Box::new(diag));
    let mut line = Vec::new();
    let code = loop {
        let step = jsonrpc::read_line(input, jsonrpc::MAX_LINE_BYTES, &mut line);
        let out = match step {
            Ok(jsonrpc::ReadLine::Line(l)) => conn.handle(&l),
            Ok(jsonrpc::ReadLine::Eof) => break EXIT_OK,
            Ok(jsonrpc::ReadLine::TooLong) => {
                diag(&format!("line exceeds {} bytes", jsonrpc::MAX_LINE_BYTES));
                break EXIT_PEER;
            }
            Err(_) => {
                diag("stdin read failed");
                break EXIT_PEER;
            }
        };
        if let Some(text) = out {
            if let Err(e) = output.write_all(text.as_bytes()).and_then(|_| output.flush()) {
                // The app closed our stdout: it went away, same as EOF. Anything else is a broken pipe setup.
                if e.kind() == io::ErrorKind::BrokenPipe {
                    break EXIT_OK;
                }
                diag("stdout write failed");
                break EXIT_PEER;
            }
        }
    };
    code
}
