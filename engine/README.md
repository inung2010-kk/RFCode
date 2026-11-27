# rf-engine

RF Code's agent engine: a headless program the Mac app (and ACP editors) talk to over stdio.
Design: RF-ENGINE-ARCH v1.5.2 (§2, §7 E1).

- Transport: line-delimited JSON-RPC 2.0 on stdin/stdout. stdout carries protocol messages only;
  diagnostics go to stderr. A line over 8 MiB ends the engine (exit 2). stdin EOF ends it (exit 0).
- Messages: ACP protocol v1. E1 implements `initialize`; a second `initialize` and any other request
  before it are refused. Capabilities are reported as `false` until the milestone that builds them.
- `protocol-examples/*.json`: contract files. The engine test replays them; the Swift client decodes them (S3).

```sh
bun install
bun test            # unit + stdio tests
bun run typecheck
bun run build:darwin-arm64   # also darwin-x64, windows-x64 → dist/<target>/
```
