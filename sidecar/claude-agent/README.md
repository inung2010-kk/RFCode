# Claude Agent sidecar (TypeScript)

RF Code's "Claude Agent" provider. The Rust engine starts this process and drives it over stdio JSON lines
(protocol: ADR-0002, not written yet). The official `@anthropic-ai/claude-agent-sdk` is used directly here;
sessions, ACP, shell-guard, permissions and error normalisation stay in the Rust core.

Status: S1 scaffold only. No protocol, no `query()` call, no network.

## Rules
- Exact versions in `package.json`, `bun.lock` committed, `bun install --frozen-lockfile --ignore-scripts`.
  `trustedDependencies` stays empty: no dependency runs install scripts.
- `THIRD_PARTY_NOTICES.md` names the proprietary Anthropic parts (not MIT).
- `THIRD_PARTY_LICENSES.md` is generated (`bun run licenses`); a test fails if it is stale.
- Never: a real API call in tests, claude.ai/subscription login, `bypassPermissions`, a tool allowed without
  the Rust round trip, a key or provider text in logs or errors.

## What the SDK package brings (0.3.332, checked 2026-11-30)
- `@anthropic-ai/claude-agent-sdk`: JS only, 5.2 MB unpacked, no dependencies, no install scripts.
  License: "© Anthropic PBC. All rights reserved", use under Anthropic's legal agreements. Not open source.
- The Claude Code native binary comes as an optional dependency per platform
  (`@anthropic-ai/claude-agent-sdk-darwin-arm64` etc., same version). darwin-arm64: 383.8 MB, darwin-x64:
  397.3 MB. Signed "Developer ID Application: Anthropic PBC". Same proprietary license. Claude Code 2.1.332.
- Peer dependencies we pin: `@anthropic-ai/sdk` (Apache-2.0), `@modelcontextprotocol/sdk` (MIT, pulls in
  express, hono, ajv, …), `zod` (MIT). 113 packages in all; all but the two Anthropic packages are MIT, ISC,
  BSD or Apache-2.0.

## Commands
    bun install --frozen-lockfile --ignore-scripts
    bun run typecheck && bun test
