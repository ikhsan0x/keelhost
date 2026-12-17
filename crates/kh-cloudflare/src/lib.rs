//! Cloudflare REST adapter: DNS records with per-zone, least-privilege tokens.
//!
//! Phase 0 skeleton: the public surface is intentionally small until the
//! MVP work for this crate starts.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CloudflareError {
    #[error("not implemented yet: {0}")]
    NotImplemented(&'static str),
}
