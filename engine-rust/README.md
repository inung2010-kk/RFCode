# engine-rust — rf-engine (Rust)

Rust implementation of the RF Code engine (CEO-approved switch, RF-CODE-RUST-MIGRATION-WO).
Same wire contract as the Bun engine in `../engine` (RF-ENGINE-ARCH v1.5.2 §2), which stays as
the reference until a feature-parity table and a separate review PR remove it.

- Transport: line-delimited JSON-RPC 2.0 on stdin/stdout; stdout carries protocol messages only
  (clippy `print_stdout = deny`), diagnostics go to stderr as `rf-engine: …` lines (200 chars, control chars replaced).
- Exit: stdin EOF or a closed stdout → 0; a line over 8 MiB or a read failure → 2.
- Backpressure: single-threaded blocking loop; a full stdout blocks the write, so stdin is not read meanwhile.
- Contract: `tests/contract.rs` replays `../engine/protocol-examples/*.json`; `tests/stdio.rs` runs the binary over pipes.

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
cargo build --release                               # target/release/rf-engine
cargo build --release --target x86_64-apple-darwin
```

Dependencies: `serde`, `serde_json` only. No network, no ports, no `unsafe`.
