# ADR 0007 — G4-A multi-session engine contract

- Status: accepted for G4-A (2026-12-11)
- Scope: `rf-engine` stdio JSON-RPC only. The GPUI app and conversation storage are separate.

## Context

G2-E allowed one session per process. G4-A needs a conversation list in one app window, so one
engine process must hold several independent turns. The app already supplies a single temporary cwd
when it starts the engine; G4-B will add user folders later.

## Contract

### Sessions

- `session/new {cwd}` creates a session while the process holds fewer than **32** sessions.
  `cwd` must be the engine's canonical startup directory, as before. The result is
  `{sessionId}` (`s_` + 32 lowercase hex).
- At the limit the request fails with JSON-RPC `code: -32003`, `message: "Session limit reached"`,
  `data: {"code": "session_limit"}`. The engine and existing sessions stay usable.
- A well-formed session id that the process does not hold fails with `code: -32602`,
  `message: "Invalid params"`, `data: {"code": "session_not_found"}` for `session/prompt` and
  `_rf/session/close`. Missing or malformed parameters stay `-32602` without `data.code`.
- Each session has one prompt slot (a second concurrent prompt on the same session is `-32001`),
  its own cancel channel and at most one pending permission request. A cancel, error or permission
  timeout in one session never changes another.
- All sessions use the startup cwd. The engine writes no conversation data to disk and opens no
  provider, Keychain or network connection while creating a session.

### List

`_rf/session/list` takes `{}` or no params. The result is:

```json
{"sessions":[{"sessionId":"s_…","createdAt":1733900000000,"state":"idle"}]}
```

- `createdAt` is Unix epoch milliseconds (UTC), an integer.
- `state` is `idle`, `running` or `awaiting_permission`.
- Rows are in creation order. The array is empty when no session exists.
- Any other params shape is `-32602`.

### Close

`_rf/session/close {sessionId}` returns `{}` and removes the session. A running turn is cancelled;
an awaiting permission request is dropped. The cancelled `session/prompt` receives exactly one
terminal result `{"stopReason":"cancelled"}` (or `-32602 session_not_found` if close won before the
prompt reserved its slot). A late app response to the dropped permission id is ignored. Closing an
unknown id is `-32602 session_not_found`; closing the same id twice therefore fails the second time.

## Compatibility

- Existing G2-E text, permission and cancel behaviour is unchanged for one session.
- The synthetic provider remains a non-default debug feature; release builds and the release gate
  are unchanged. Allow still executes no tool.
- No new crate dependency and no engine `Cargo.lock` change.
