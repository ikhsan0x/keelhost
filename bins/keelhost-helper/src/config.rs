use std::path::PathBuf;
use std::time::Duration;

/// Runtime configuration. Defaults match the packaged systemd unit.
#[derive(Debug, Clone)]
pub struct Config {
    /// Socket the panel connects to.
    pub socket_path: PathBuf,
    /// Mode applied to the socket after bind (the panel's group needs rw).
    pub socket_mode: u32,
    /// Group that owns the socket (the `keelhost` group), if set.
    pub socket_gid: Option<u32>,
    /// Peer UIDs allowed to send requests (normally only the `keelhost` user).
    pub allowed_uids: Vec<u32>,
    /// Caddy admin API Unix socket (mode 0600, owned by the helper's user).
    pub caddy_admin_socket: PathBuf,
    /// Name of the Caddy HTTP server that holds Keelhost routes.
    pub caddy_server: String,
    /// Wildcard hosts need the DNS-01 Caddy build; off until that ships.
    pub allow_wildcard_hosts: bool,
    /// Per-connection read/write timeout.
    pub io_timeout: Duration,
    /// Requests served on one connection before it is closed.
    pub max_requests_per_connection: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            socket_path: PathBuf::from("/run/keelhost/helper.sock"),
            socket_mode: 0o660,
            socket_gid: None,
            allowed_uids: Vec::new(),
            caddy_admin_socket: PathBuf::from("/run/keelhost/caddy-admin.sock"),
            caddy_server: "keelhost".to_owned(),
            allow_wildcard_hosts: false,
            io_timeout: Duration::from_secs(5),
            max_requests_per_connection: 32,
        }
    }
}
