//! `keelhost-helper` entry point. Runs as root under systemd.
//!
//! Usage:
//!   keelhost-helper --allow-uid <uid> [--allow-uid <uid>...]
//!                   [--socket <path>] [--socket-gid <gid>]
//!                   [--caddy-admin <path>] [--caddy-server <name>]

use std::path::PathBuf;

use anyhow::{Context, bail};
use keelhost_helper::{Config, Server};

fn parse_args(args: impl Iterator<Item = String>) -> anyhow::Result<Config> {
    let mut config = Config::default();
    let mut args = args.peekable();
    while let Some(flag) = args.next() {
        let mut value = || args.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--socket" => config.socket_path = PathBuf::from(value()?),
            "--socket-gid" => config.socket_gid = Some(value()?.parse().context("--socket-gid")?),
            "--allow-uid" => config
                .allowed_uids
                .push(value()?.parse().context("--allow-uid")?),
            "--caddy-admin" => config.caddy_admin_socket = PathBuf::from(value()?),
            "--caddy-server" => config.caddy_server = value()?,
            other => bail!("unknown argument {other:?}"),
        }
    }
    if config.allowed_uids.is_empty() {
        bail!("at least one --allow-uid is required (normally the keelhost user)");
    }
    Ok(config)
}

fn main() -> anyhow::Result<()> {
    let config = parse_args(std::env::args().skip(1))?;
    let server = Server::new(config);
    let listener = server
        .bind()
        .with_context(|| format!("binding {}", server.config().socket_path.display()))?;
    eprintln!(
        "keelhost-helper: listening on {} for uids {:?}",
        server.config().socket_path.display(),
        server.config().allowed_uids
    );
    server.serve(&listener).context("accept loop failed")
}
