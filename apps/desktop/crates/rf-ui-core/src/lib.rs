//! Rust owns application state, operation admission and native choices. No raw RPC enters a DTO.
#![forbid(unsafe_code)]
pub mod control;
pub mod controller;
pub mod credit;
pub mod dto;
pub mod folders;
mod io_worker;
pub mod ledger;
pub mod links;
pub mod projection;
pub mod recovery;
pub mod runtime;
pub mod store;

pub use controller::Controller;
pub use dto::*;
#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "connection_test_support.rs"]
mod connection_view;
