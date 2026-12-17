//! `keelhost-helper`: the root helper.
//!
//! It accepts typed `kh-protocol` requests on a Unix socket, checks the
//! peer's UID with `SO_PEERCRED`, re-validates every argument against its
//! own invariants (it does not trust the panel), and only then acts.
//!
//! Phase 0 spike: one operation, `caddy.apply_route`.

pub mod caddy;
pub mod config;
pub mod http1;
pub mod invariants;
pub mod peer;
pub mod server;

pub use config::Config;
pub use server::Server;
