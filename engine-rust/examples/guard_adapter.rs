//! Test-only line adapter for `node contracts/shell-guard/verify.mjs --adapter`. Not part of the release binary.
//! Reads one JSON string per stdin line, writes `null` or the refusal as a JSON string per line.

use std::io::{BufRead, Write};

fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for line in stdin.lock().lines() {
        let cmd: String = serde_json::from_str(&line.expect("stdin")).expect("JSON string");
        let verdict = rf_engine::tools::guard::shell::shell_refusal(&cmd);
        writeln!(out, "{}", serde_json::to_string(&verdict).expect("encode")).expect("stdout");
    }
}
