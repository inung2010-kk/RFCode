# Pin source fixtures

openai/codex `rust-v0.177.1`, commit `68bee04c62461278e97c4b88a9b04770aaa8539b`.
Apache-2.0 upstream (`codex-rs/Cargo.toml` workspace license, inherited by
app-server-protocol). The upstream root license is retained as `LICENSE.codex`.

Extracted string bytes from the `json_schema` map of
`codex-rs/app-server-protocol/schema/precomputed/app-server-exports-experimental.json.zst`
using the already installed zstd decoder and Python JSON parser, WITHOUT executing/building Codex.
The ordinary schema/json directory is stable-only and is deliberately not used.
Source compressed archive SHA-256: e1bcb9e0dcd6034d2f05b342c34033b10728124f2d1b0d9ef029c668fcc148b0

Root JSON files retain upstream strings, not a reserialization. v1/InitializeResponse and
v2/ThreadStartResponse, v2/TurnStartResponse have their directory prefix stripped only.
SHA256SUMS identifies every extracted fixture.

These are source-derived test/decoder fixtures. They are NOT the canonical installed runtime
schema artifact, and are NOT a permission to launch Codex. The production schema digest
remains absent until the separately approved CEO account gate.
