//! sophia-mcp — library surface.
//!
//! The `sophia-mcp` binary is a thin wrapper over this crate. Exposed so integration
//! tests (and any future embedders) can drive the proxy core directly.

pub mod app;
pub mod backend;
pub mod cli_state;
pub mod config;
pub mod engines;
pub mod mcp;
pub mod server;
pub mod sophia;
pub mod update;
