//! HTTP API: Axum routes, auth, sessions and the OpenAPI document.
//! This is the only crate allowed to depend on HTTP server crates
//! (`cargo xtask lint-arch` enforces it).

use axum::{Json, Router, routing::get};
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("not implemented yet: {0}")]
    NotImplemented(&'static str),
}

#[derive(Debug, Serialize)]
struct Health {
    status: &'static str,
    version: &'static str,
}

async fn healthz() -> Json<Health> {
    Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}

/// The panel's router. Auth, sessions and the OpenAPI routes land here in
/// the MVP phase.
pub fn router() -> Router {
    Router::new().route("/api/healthz", get(healthz))
}

/// Serves [`router`] on an already-bound listener until `shutdown` resolves.
/// Keeping `axum::serve` here means the binary never depends on axum itself.
pub async fn serve(
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, router())
        .with_graceful_shutdown(shutdown)
        .await
}
