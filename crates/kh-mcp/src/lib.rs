//! MCP server (P1). Exposes the same tools as the UI; approval stays in the Keelhost backend and can never be granted over MCP.
//!
//! Phase 0 skeleton: the public surface is intentionally small until the
//! MVP work for this crate starts.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum McpError {
    #[error("not implemented yet: {0}")]
    NotImplemented(&'static str),
}
