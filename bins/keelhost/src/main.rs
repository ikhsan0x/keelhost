//! `keelhost`: the non-root control plane.
//!
//! Listens on loopback only. The panel is reached through an SSH tunnel,
//! Cloudflare Access or WireGuard; it is never public by default.

use std::net::SocketAddr;

use anyhow::Context;

const DEFAULT_LISTEN: &str = "127.0.0.1:8470";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let listen: SocketAddr = std::env::var("KEELHOST_LISTEN")
        .unwrap_or_else(|_| DEFAULT_LISTEN.to_owned())
        .parse()
        .context("KEELHOST_LISTEN must be an ip:port")?;
    anyhow::ensure!(
        listen.ip().is_loopback(),
        "refusing to listen on non-loopback address {listen}; expose the panel through a tunnel or Cloudflare Access"
    );

    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding {listen}"))?;
    tracing::info!(%listen, "keelhost listening");
    axum_serve(listener).await
}

async fn axum_serve(listener: tokio::net::TcpListener) -> anyhow::Result<()> {
    kh_api::serve(listener, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
    .context("serving the API")
}
