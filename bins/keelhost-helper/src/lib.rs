//! `keelhost-helper`: the root helper.
//!
//! It accepts typed `kh-protocol` requests on a Unix socket, checks the
//! peer's UID with `SO_PEERCRED`, re-validates every argument against its
//! own invariants (it does not trust the panel), and only then acts.
//!
//! Operations: Caddy routes and hardened app containers through the Docker
//! Engine API, and image builds from contexts the panel prepares (protocol
//! v4, see ADR-0007 and ADR-0010), and per-app volume images that a
//! separate unit mounts (protocol v5, ADR-0012), and stopping, starting and
//! reading the logs of an app container (protocol v6, ADR-0016), and
//! the files inside an app's volume (protocol v7, ADR-0017), and one-shot
//! task containers for schedules (protocol v8, ADR-0018), and each app's
//! database (protocol v9, ADR-0019), and the server's own firewall
//! (protocol v10, ADR-0022) with the SSH guard (v12, ADR-0028), and
//! the web protection of an app (v13, ADR-0029), and whole volumes for
//! backups (v14, ADR-0023), and growing and deleting volumes and cleaning
//! up images (v16, ADR-0030 and ADR-0031), and the public address for
//! webhooks and deploys (v18, ADR-0035).

pub mod archive;
pub mod cache;
pub mod caddy;
pub mod config;
pub mod container;
pub mod context;
pub mod database;
pub mod docker;
pub mod dumps;
pub mod files;
pub mod firewall;
pub mod http1;
pub mod images;
pub mod invariants;
pub mod lifecycle;
pub mod logs;
pub mod pause;
pub mod peer;
pub mod public_api;
pub mod restore;
pub mod server;
pub mod tar;
pub mod task;
pub mod volume;
pub mod web_protection;

pub use config::Config;
pub use server::Server;
