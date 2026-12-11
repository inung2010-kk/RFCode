//! rf-engine (Rust). Wire contract: RF-ENGINE-ARCH v1.5.2 §2, identical to the Bun engine in engine/.

pub mod auth;
pub mod cli;
pub mod connection;
#[cfg(feature = "test-provider")]
pub mod connection_fixture;
mod connection_url;
pub mod io;
pub mod jsonrpc;
pub mod permission;
pub mod presets;
pub mod prompt;
pub mod provider;
pub mod redact;
pub mod server;
pub mod session;
pub mod sse;
#[cfg(feature = "test-provider")]
pub mod test_provider;
pub mod tools;
pub mod workspace;

/// Exit codes the app relies on (§2.4): 0 = stdin EOF or the app closed our stdout, 2 = broken peer.
pub const EXIT_OK: i32 = 0;
pub const EXIT_PEER: i32 = 2;
