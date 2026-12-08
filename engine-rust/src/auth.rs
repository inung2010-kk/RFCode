//! Sign-in for providers that need it (ADR-0003). Tokens stay inside the engine.

#[cfg(unix)]
pub mod accounts;
pub mod chatgpt;
pub mod loopback;
