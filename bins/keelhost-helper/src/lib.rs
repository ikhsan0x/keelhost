//! `keelhost-helper`: the root helper.
//!
//! It accepts typed `kh-protocol` requests on a Unix socket, checks the
//! peer's UID with `SO_PEERCRED`, re-validates every argument against its
//! own invariants (it does not trust the panel), and only then acts.
//!
//! Operations: Caddy routes and hardened app containers through the Docker
//! Engine API (protocol v2, see ADR-0007).

pub mod caddy;
pub mod config;
pub mod docker;
pub mod http1;
pub mod invariants;
pub mod peer;
pub mod server;

pub use config::Config;
pub use server::Server;
