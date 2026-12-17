//! `keelhost-helper` entry point. Runs as root under systemd.
//!
//! Usage:
//!   keelhost-helper --allow-uid <uid> [--allow-uid <uid>...]
//!                   [--socket <path>] [--socket-gid <gid>]
//!                   [--caddy-admin <path>] [--caddy-server <name>]
//!                   [--docker-socket <path>] [--app-ports <first>-<last>]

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
            "--docker-socket" => config.docker_socket = PathBuf::from(value()?),
            "--app-ports" => config.app_port_range = parse_port_range(&value()?)?,
            other => bail!("unknown argument {other:?}"),
        }
    }
    if config.allowed_uids.is_empty() {
        bail!("at least one --allow-uid is required (normally the keelhost user)");
    }
    Ok(config)
}

/// Parses `20000-29999`. Ports below 1024 are refused.
fn parse_port_range(s: &str) -> anyhow::Result<std::ops::RangeInclusive<u16>> {
    let (a, b) = s
        .split_once('-')
        .context("--app-ports expects <first>-<last>")?;
    let (a, b): (u16, u16) = (a.parse()?, b.parse()?);
    if a < 1024 || b < a {
        bail!("--app-ports must be an increasing range above 1023");
    }
    Ok(a..=b)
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
