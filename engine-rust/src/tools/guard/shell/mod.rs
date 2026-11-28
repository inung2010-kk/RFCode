//! E4 shell guard (RF-ENGINE-ARCH §5.1): refuses shell commands the approval card would not show truthfully.
//!
//! A port of `shellRefusal` (verdicts: E4b) in rf-code `packages/rf-code/src/guards.mjs` (a0ae9e1). The decisions and the
//! refusal sentences are kept exactly; `contracts/shell-guard/cases.jsonl` pins them (tests/shell_guard.rs).
//! The opencode-only parts (`SHELL_MARKER`, `onlyMarker`, `prepareShell`) are not ported.
//! JavaScript semantics kept on purpose: length counts UTF-16 units, `\s` and `trim()` use the JavaScript
//! whitespace set, `.` does not cross line terminators. No regex crate: every pattern is spelled out below.

mod lex;

pub use lex::{is_invisible, js_space};
