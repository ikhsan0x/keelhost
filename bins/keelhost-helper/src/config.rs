use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::time::Duration;

use crate::firewall::FirewallConfig;
use crate::volume::VolumeConfig;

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
    /// Caddy admin API Unix socket (mode 0600, owned by the `caddy` user).
    pub caddy_admin_socket: PathBuf,
    /// Name of the Caddy HTTP server that holds Keelhost routes.
    pub caddy_server: String,
    /// Wildcard hosts need the DNS-01 Caddy build; off until that ships.
    pub allow_wildcard_hosts: bool,
    /// Docker Engine API socket. Only the helper ever opens it.
    pub docker_socket: PathBuf,
    /// Loopback ports app containers may be published on, and the only
    /// loopback ports a Caddy route may target.
    pub app_port_range: RangeInclusive<u16>,
    /// Per-connection read/write timeout towards the panel and Caddy.
    pub io_timeout: Duration,
    /// Per-read timeout while Docker streams an image pull.
    pub pull_timeout: Duration,
    /// Requests served on one connection before it is closed.
    pub max_requests_per_connection: usize,
    /// Where the panel leaves build contexts as `<app>/<build>.tar`. The
    /// helper opens files here without following any symlink.
    pub build_dir: PathBuf,
    /// Where the panel leaves uploads for a volume as `<upload>.bin`.
    pub upload_dir: PathBuf,
    /// Largest build context the helper will send to Docker.
    pub max_build_context_bytes: u64,
    /// Per-read timeout while Docker streams a build.
    pub build_timeout: Duration,
    /// Connections served at the same time. Builds are long, so they run
    /// beside other requests; everything else is still one at a time.
    pub max_connections: usize,
    /// App volumes; `None` turns `volume.*` and volume mounts off.
    pub volumes: Option<VolumeConfig>,
    /// The host firewall; `None` turns `firewall.*` off.
    pub firewall: Option<FirewallConfig>,
}

/// Default range for app ports on 127.0.0.1.
pub const DEFAULT_APP_PORT_RANGE: RangeInclusive<u16> = 20000..=29999;

impl Default for Config {
    fn default() -> Self {
        Self {
            socket_path: PathBuf::from("/run/keelhost/helper.sock"),
            socket_mode: 0o660,
            socket_gid: None,
            allowed_uids: Vec::new(),
            caddy_admin_socket: PathBuf::from("/run/caddy/admin.sock"),
            caddy_server: "keelhost".to_owned(),
            allow_wildcard_hosts: false,
            docker_socket: PathBuf::from("/run/docker.sock"),
            app_port_range: DEFAULT_APP_PORT_RANGE,
            io_timeout: Duration::from_secs(5),
            pull_timeout: Duration::from_secs(120),
            max_requests_per_connection: 32,
            build_dir: PathBuf::from("/var/lib/keelhost/builds"),
            upload_dir: PathBuf::from("/var/lib/keelhost/uploads"),
            max_build_context_bytes: 512 * 1024 * 1024,
            build_timeout: Duration::from_secs(20 * 60),
            max_connections: 8,
            volumes: None,
            firewall: None,
        }
    }
}
