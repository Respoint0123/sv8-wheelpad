//! Testable core of `sv8-wheelpad`.
//!
//! Pure policy (`config`, `filter`, `fsm`, `ipc_protocol`) is deliberately
//! independent of OS I/O.  The I/O adapters (`input`, `uinput`, `ipc`) and
//! the binary orchestration in `main.rs` depend on it, never the reverse.

pub mod config;
pub mod error;
pub mod filter;
pub mod fsm;
pub mod input;
pub mod ipc;
pub mod ipc_protocol;
pub mod uinput;
