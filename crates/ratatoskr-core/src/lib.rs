//! Ratatoskr core: configuration, persisted state, DNAT, actions, STUN
//! sessions and the daemon.

pub mod actions;
pub mod apps;
pub mod config;
pub mod ctl;
pub mod daemon;
pub mod diag;
pub mod fw;
pub mod lan;
pub mod log;
pub mod maint;
pub mod notice;
pub mod paths;
pub mod pipeline;
pub mod router;
pub mod session;
pub mod state;
pub mod template;
pub mod time;
pub mod tlsx;
pub mod url;

/// Version of this build.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Commit of this build (`RATATOSKR_COMMIT`, `unknown` in development).
pub const COMMIT: &str = env!("RATATOSKR_COMMIT");
