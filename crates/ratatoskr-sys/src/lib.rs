//! Router adapters. Everything that touches the system outside the process
//! goes through here, so the core can be tested with fakes:
//! commands with a deadline (the router has no `timeout`), atomic private
//! files, and file locks.

pub mod cmd;
pub mod fsx;
pub mod lock;

pub use cmd::{Cmd, Output, Runner, SystemRunner};
