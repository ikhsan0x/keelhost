//! `keelhost-helper` entry point. Runs as root under systemd.
//!
//! Usage:
//!   keelhost-helper --allow-uid <uid> [--allow-uid <uid>...]
//!                   [--socket <path>] [--socket-gid <gid>]
//!                   [--caddy-admin <path>] [--caddy-server <name>]
//!                   [--docker-socket <path>] [--app-ports <first>-<last>]
//!                   [--build-dir <path>] [--build-timeout-secs <n>]
//!                   [--upload-dir <path>]
//!                   [--volume-dir <path>] [--volume-owner remap|<uid>:<gid>]
//!                   [--firewall-dir <path>]
//!   keelhost-helper mount-volumes --volume-dir <path>
//!
//!   keelhost-helper firewall load|on|off|status|unblock <address> --firewall-dir <path>
//!
//! `mount-volumes` is run by `keelhost-volumes.service`, in the host's
//! mount namespace, not by the helper service (ADR-0012). `firewall` works
//! without the service: at boot, and for `keel firewall` (ADR-0022).

use std::path::PathBuf;

use anyhow::{Context, bail};
use keelhost_helper::firewall::command::FirewallCommand;
use keelhost_helper::firewall::{Firewall, FirewallConfig};
use keelhost_helper::volume::{VolumeConfig, VolumeOwner};
use keelhost_helper::{Config, Server};

fn parse_args(args: impl Iterator<Item = String>) -> anyhow::Result<Config> {
    let mut config = Config::default();
    let mut volume_owner = None;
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
            "--build-dir" => config.build_dir = PathBuf::from(value()?),
            "--upload-dir" => config.upload_dir = absolute(&value()?)?,
            "--build-timeout-secs" => {
                let secs: u64 = value()?.parse().context("--build-timeout-secs")?;
                if !(60..=7200).contains(&secs) {
                    bail!("--build-timeout-secs must be between 60 and 7200");
                }
                config.build_timeout = std::time::Duration::from_secs(secs);
            }
            "--volume-dir" => config.volumes = Some(VolumeConfig::new(absolute(&value()?)?)),
            "--firewall-dir" => config.firewall = Some(FirewallConfig::new(absolute(&value()?)?)),
            "--volume-owner" => volume_owner = Some(parse_owner(&value()?)?),
            other => bail!("unknown argument {other:?}"),
        }
    }
    if let Some(owner) = volume_owner {
        config
            .volumes
            .as_mut()
            .context("--volume-owner needs --volume-dir")?
            .owner = owner;
    }
    if config.allowed_uids.is_empty() {
        bail!("at least one --allow-uid is required (normally the keelhost user)");
    }
    Ok(config)
}

fn absolute(raw: &str) -> anyhow::Result<PathBuf> {
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        bail!("{raw:?} must be an absolute path");
    }
    Ok(path)
}

/// `remap` (Docker's `dockremap` range) or a fixed `<uid>:<gid>`.
fn parse_owner(raw: &str) -> anyhow::Result<VolumeOwner> {
    if raw == "remap" {
        return Ok(VolumeOwner::default());
    }
    let (uid, gid) = raw
        .split_once(':')
        .context("--volume-owner expects remap or <uid>:<gid>")?;
    Ok(VolumeOwner::Fixed {
        uid: uid.parse().context("--volume-owner uid")?,
        gid: gid.parse().context("--volume-owner gid")?,
    })
}

/// `keelhost-helper mount-volumes --volume-dir <path> [--mount <path>]`.
fn mount_volumes(args: impl Iterator<Item = String>) -> anyhow::Result<()> {
    let mut dir = None;
    let mut tools = keelhost_helper::volume::Tools::default();
    let mut args = args.peekable();
    while let Some(flag) = args.next() {
        let mut value = || args.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--volume-dir" => dir = Some(absolute(&value()?)?),
            "--mount" => tools.mount = absolute(&value()?)?,
            other => bail!("unknown argument {other:?}"),
        }
    }
    let config = VolumeConfig::new(dir.context("--volume-dir is required")?);
    let failed =
        keelhost_helper::volume::mount_all(&config, &tools).map_err(|e| anyhow::anyhow!("{e}"))?;
    if failed > 0 {
        bail!("{failed} volume(s) are not as they should be");
    }
    Ok(())
}

/// `keelhost-helper firewall <command> --firewall-dir <path>`.
#[allow(clippy::print_stdout, reason = "the answer is this command's output")]
fn firewall(mut args: impl Iterator<Item = String>) -> anyhow::Result<()> {
    let word = args.next().unwrap_or_default();
    let command = if word == "unblock" {
        let address = args.next().context("which address?")?;
        FirewallCommand::unblock(&address).map_err(anyhow::Error::msg)?
    } else {
        FirewallCommand::parse(&word)
            .with_context(|| format!("expected load, on, off, status or unblock, not {word:?}"))?
    };
    let (Some("--firewall-dir"), Some(dir), None) =
        (args.next().as_deref(), args.next(), args.next())
    else {
        bail!("--firewall-dir <path> is required");
    };
    let firewall = Firewall::new(FirewallConfig::new(absolute(&dir)?));
    print!("{}", firewall.run(command)?);
    Ok(())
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
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().map(String::as_str) == Some("mount-volumes") {
        args.next();
        return mount_volumes(args);
    }
    if args.peek().map(String::as_str) == Some("firewall") {
        args.next();
        return firewall(args);
    }
    let config = parse_args(args)?;
    if !config.build_dir.is_absolute() {
        bail!("--build-dir must be an absolute path");
    }
    let server = std::sync::Arc::new(Server::new(config));
    let listener = server
        .bind()
        .with_context(|| format!("binding {}", server.config().socket_path.display()))?;
    eprintln!(
        "keelhost-helper: listening on {} for uids {:?}",
        server.config().socket_path.display(),
        server.config().allowed_uids
    );
    server.sweep_tasks();
    if server.config().firewall.is_some() {
        let guard = std::sync::Arc::clone(&server);
        let server = std::sync::Arc::clone(&server);
        std::thread::Builder::new()
            .name("firewall".into())
            .spawn(move || server.watch_firewall())
            .context("starting the firewall thread")?;
        std::thread::Builder::new()
            .name("ssh-guard".into())
            .spawn(move || guard.watch_ssh())
            .context("starting the SSH guard thread")?;
    }
    server.resume_paused();
    server.serve(&listener).context("accept loop failed")
}
