//! AI layer: deterministic runbooks first, LLM diagnosis second. Produces `kh_core::Plan` values only; by construction it cannot reach the helper (no dependency on kh-deploy or kh-protocol).
//!
//! Phase 0 skeleton: the public surface is intentionally small until the
//! MVP work for this crate starts.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AiError {
    #[error("not implemented yet: {0}")]
    NotImplemented(&'static str),
}
