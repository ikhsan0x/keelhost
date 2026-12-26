//! Invariants the helper enforces on its own, whatever the panel says.
//!
//! `kh-protocol` already rejects malformed values during parsing. These
//! checks are the second, independent layer: they encode policy that must
//! hold even if a compromised panel sends well-formed requests.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use kh_protocol::{
    AllowRule, AppName, ApplyRoute, BuildImage, CleanImages, DestroyVolume, EnsureVolume, EnvVar,
    FirewallRules, Hostname, ImageRef, IpNet, Limits, ListDir, MountPath, PortRange, ReadDump,
    ReadLogs, RenamePath, RunApp, RunCache, RunDatabase, RunTask, SetPublicApi, Upstream,
    VolumePath, WebProtection, WriteFile,
};

use crate::docker::normalize_repo;

/// App names that would be confusing or collide with Keelhost's own routes.
pub const RESERVED_APP_NAMES: &[&str] = &["keelhost", "caddy", "helper", "panel", "admin"];

/// Prefix of every route id the helper manages. The helper never creates,
/// replaces, removes or reads back a route outside this namespace.
pub const ROUTE_ID_PREFIX: &str = "kh-route-";

/// Prefix of every container the helper creates or removes.
pub const CONTAINER_PREFIX: &str = "kh-app-";

/// Prefix of every task container. It cannot begin an app container's name.
pub const TASK_PREFIX: &str = "kh-task-";

/// Prefix of every database container.
pub const DATABASE_PREFIX: &str = "kh-db-";

/// Prefix of every Redis container.
pub const CACHE_PREFIX: &str = "kh-cache-";

/// Prefix of every network the helper creates.
pub const NETWORK_PREFIX: &str = "kh-net-";

/// Label that marks a Docker object as created by the helper.
pub const MANAGED_LABEL: &str = "keelhost.managed";

pub const MEMORY_MIB: RangeInclusive<u32> = 32..=65_536;
pub const CPU_MILLIS: RangeInclusive<u32> = 10..=64_000;
pub const PIDS: RangeInclusive<u32> = 16..=32_768;
/// Total bytes of environment names and values per container.
pub const MAX_ENV_BYTES: usize = 48 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation(pub String);

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn violation(msg: impl Into<String>) -> Result<(), Violation> {
    Err(Violation(msg.into()))
}

pub fn check_app(app: &AppName) -> Result<(), Violation> {
    if RESERVED_APP_NAMES.contains(&app.as_str()) {
        return violation(format!("app name {:?} is reserved", app.as_str()));
    }
    Ok(())
}

pub fn check_apply_route(
    req: &ApplyRoute,
    allow_wildcard_hosts: bool,
    app_ports: &RangeInclusive<u16>,
) -> Result<(), Violation> {
    check_app(&req.app)?;
    if req.hosts.is_empty() {
        return violation("a route needs at least one host");
    }
    if req.hosts.len() > ApplyRoute::MAX_HOSTS {
        return violation(format!(
            "{} hosts exceeds the limit of {}",
            req.hosts.len(),
            ApplyRoute::MAX_HOSTS
        ));
    }
    let unique: BTreeSet<_> = req.hosts.iter().collect();
    if unique.len() != req.hosts.len() {
        return violation("duplicate host in route");
    }
    if !allow_wildcard_hosts && req.hosts.iter().any(|h| h.is_wildcard()) {
        return violation("wildcard hosts need the DNS-01 Caddy build, which is not enabled");
    }
    if req.protection.allow_from.len() > WebProtection::MAX_FROM {
        return violation(format!(
            "at most {} addresses may be named for an app",
            WebProtection::MAX_FROM
        ));
    }
    match req.upstream {
        Upstream::Loopback { port } => {
            // Only app ports: a route may never expose the panel, SSH, the
            // Caddy admin API or any other local service.
            if !app_ports.contains(&port) {
                return violation(format!(
                    "loopback upstream port {port} is outside the app port range {}-{}",
                    app_ports.start(),
                    app_ports.end()
                ));
            }
        }
        Upstream::AppContainer { port } => {
            if port == 0 {
                return violation("container upstream port must be non-zero");
            }
        }
    }
    Ok(())
}

/// The paths and the port behind the name are the helper's own
/// (`public_api`). A wildcard would also catch names of apps.
pub fn check_public_api(req: &SetPublicApi) -> Result<(), Violation> {
    if req.host.as_ref().is_some_and(Hostname::is_wildcard) {
        return violation("the public address must be one name, not a wildcard");
    }
    Ok(())
}

pub fn check_pull(image: &ImageRef) -> Result<(), Violation> {
    // Parsing already refused IP-literal and loopback registries. The only
    // other rule: the local build namespace is never pulled, so nothing
    // from outside can be made to look like one of our builds.
    if image.is_built() {
        return violation("local build images cannot be pulled");
    }
    Ok(())
}

/// Builds may use less than containers: a build on a 1 GB VPS must leave
/// room for the apps that keep running beside it.
pub const BUILD_MEMORY_MIB: RangeInclusive<u32> = 128..=16_384;

pub fn check_build(req: &BuildImage) -> Result<(), Violation> {
    check_app(&req.app)?;
    check_deployment(req.build)?;
    if !BUILD_MEMORY_MIB.contains(&req.limits.memory_mib) {
        return violation(format!(
            "build memory limit {} MiB is out of range",
            req.limits.memory_mib
        ));
    }
    if !CPU_MILLIS.contains(&req.limits.cpu_millis) {
        return violation(format!(
            "build CPU limit {} millicores is out of range",
            req.limits.cpu_millis
        ));
    }
    Ok(())
}

/// Volume sizes the helper creates: 64 MiB to 1 TiB.
pub const VOLUME_MIB: RangeInclusive<u32> = EnsureVolume::SIZE_MIB;

pub fn check_ensure_volume(req: &EnsureVolume) -> Result<(), Violation> {
    check_app(&req.app)?;
    if !VOLUME_MIB.contains(&req.size_mib) {
        return violation(format!(
            "volume size {} MiB is outside {}-{} MiB",
            req.size_mib,
            VOLUME_MIB.start(),
            VOLUME_MIB.end()
        ));
    }
    Ok(())
}

pub fn check_mount_path(path: &MountPath) -> Result<(), Violation> {
    if path.is_reserved() {
        return violation(format!("a volume cannot be mounted at {}", path.as_str()));
    }
    Ok(())
}

/// That no container has the volume depends on Docker, so the server checks
/// it right before the volume goes.
pub fn check_destroy_volume(req: &DestroyVolume) -> Result<(), Violation> {
    check_app(&req.app)
}

/// Which images may go at all is decided in `images`. A build of our own is
/// never dropped by name: the panel says which ones to keep instead.
pub fn check_clean_images(req: &CleanImages) -> Result<(), Violation> {
    if req.keep.len() > CleanImages::MAX_KEEP || req.drop.len() > CleanImages::MAX_DROP {
        return violation("too many images in one request");
    }
    if !req.drop.iter().all(|i| i.is_pinned() && !i.is_built()) {
        return violation("only pulled images can be dropped, and only by digest");
    }
    Ok(())
}

/// `volume.list` takes no arguments and only reads files the helper
/// names itself.
pub fn check_volume_list() {}

/// `docker.stats` takes no arguments and only reads. What keeps it safe is
/// in `docker::parse_managed_list`: only containers whose labels and name
/// both say they are Keelhost's are ever inspected.
pub fn check_stats() {}

/// The volume's own directory can be listed, but not read as a file,
/// replaced, renamed or removed.
pub fn check_file(app: &AppName, path: &VolumePath) -> Result<(), Violation> {
    check_app(app)?;
    if path.is_root() {
        return violation("the path must name something inside the volume");
    }
    Ok(())
}

pub fn check_list_dir(req: &ListDir) -> Result<(), Violation> {
    check_app(&req.app)
}

pub fn check_write_file(req: &WriteFile) -> Result<(), Violation> {
    check_file(&req.app, &req.path)?;
    if req.upload == 0 {
        return violation("upload number must be non-zero");
    }
    Ok(())
}

pub fn check_rename(req: &RenamePath) -> Result<(), Violation> {
    check_file(&req.app, &req.from)?;
    check_file(&req.app, &req.to)
}

/// `volume.export` and `volume.import` name an app and nothing else. That
/// no container uses the volume during an import depends on Docker, so the
/// server checks it when it starts one.
pub fn check_transfer(app: &AppName) -> Result<(), Violation> {
    check_app(app)
}

pub fn check_deployment(deployment: u64) -> Result<(), Violation> {
    if deployment == 0 || deployment > 999_999_999 {
        return violation("deployment number must be between 1 and 999999999");
    }
    Ok(())
}

pub fn check_read_logs(req: &ReadLogs) -> Result<(), Violation> {
    check_app(&req.app)?;
    check_deployment(req.deployment)?;
    if !ReadLogs::LINES.contains(&req.lines) {
        return violation(format!(
            "log lines must be {} to {}",
            ReadLogs::LINES.start(),
            ReadLogs::LINES.end()
        ));
    }
    Ok(())
}

pub fn check_run_app(req: &RunApp, app_ports: &RangeInclusive<u16>) -> Result<(), Violation> {
    check_deployment(req.deployment)?;
    if req.container_port == 0 {
        return violation("container port must be non-zero");
    }
    if !app_ports.contains(&req.host_port) {
        return violation(format!(
            "host port {} is outside the app port range {}-{}",
            req.host_port,
            app_ports.start(),
            app_ports.end()
        ));
    }
    check_container(
        &req.app,
        &req.image,
        req.limits,
        &req.env,
        req.volume.as_ref(),
    )
}

pub fn check_run_task(req: &RunTask) -> Result<(), Violation> {
    check_deployment(req.schedule)?;
    if !RunTask::TIMEOUT_SECS.contains(&req.timeout_secs) {
        return violation(format!(
            "a task may run for {} to {} seconds",
            RunTask::TIMEOUT_SECS.start(),
            RunTask::TIMEOUT_SECS.end()
        ));
    }
    check_container(
        &req.app,
        &req.image,
        req.limits,
        &req.env,
        req.volume.as_ref(),
    )
}

/// Only the official image, and only with a digest: whatever runs as a
/// database or cache holds the app's data and its password.
fn check_official(image: &ImageRef, repository: &str) -> Result<(), Violation> {
    if !image.is_pinned() {
        return violation("image must be pinned by digest (pull it first)");
    }
    if normalize_repo(image.repository()) != repository {
        return violation(format!("only the official {repository} image runs here"));
    }
    Ok(())
}

pub fn check_run_cache(req: &RunCache) -> Result<(), Violation> {
    check_app(&req.app)?;
    check_official(&req.image, RunCache::REPOSITORY)?;
    if !RunCache::MEMORY_MIB.contains(&req.memory_mib) {
        return violation(format!(
            "cache memory {} MiB is out of range",
            req.memory_mib
        ));
    }
    Ok(())
}

pub fn check_run_database(req: &RunDatabase) -> Result<(), Violation> {
    check_app(&req.app)?;
    check_official(&req.image, req.engine.as_str())?;
    if !RunDatabase::MEMORY_MIB.contains(&req.memory_mib) {
        return violation(format!(
            "database memory {} MiB is out of range",
            req.memory_mib
        ));
    }
    Ok(())
}

pub fn check_read_dump(req: &ReadDump) -> Result<(), Violation> {
    check_app(&req.app)
}

/// Ports that never open to the outside, whoever asks: the Caddy admin
/// API, the Docker API and the panel itself. App ports are refused too;
/// apps are reached through Caddy.
pub const CLOSED_PORTS: &[(u16, &str)] = &[
    (2019, "Caddy's admin API"),
    (2375, "the Docker API"),
    (2376, "the Docker API"),
    (8470, "the Keelhost panel"),
    (8471, "the Keelhost panel"),
];

/// Services that are taken over within hours when the whole internet can
/// reach them. They only open to addresses the owner names.
pub const PRIVATE_PORTS: &[(u16, &str)] = &[
    (111, "rpcbind"),
    (445, "SMB"),
    (1433, "SQL Server"),
    (2049, "NFS"),
    (2379, "etcd"),
    (3306, "MySQL"),
    (5432, "PostgreSQL"),
    (5984, "CouchDB"),
    (6379, "Redis"),
    (9200, "Elasticsearch"),
    (11211, "Memcached"),
    (27017, "MongoDB"),
];

/// The widest network a rule may name. A wider one is a mistake, or a way
/// around the rules above.
pub const WIDEST_IPV4: u8 = 8;
pub const WIDEST_IPV6: u8 = 16;

/// `firewall.status` takes no arguments and only reads.
pub fn check_firewall_status() {}

/// `ssh_guard.status` and `ssh_guard.set` have no way to name an address,
/// least of all one to block.
pub fn check_ssh_guard() {}

/// Lifts one block at a time: an IPv4 address, or an IPv6 address or /64.
pub fn check_ssh_release(net: &IpNet) -> Result<(), Violation> {
    if net.prefix() < if net.is_ipv4() { 32 } else { 64 } {
        return violation(format!("{net} is more than one blocked address"));
    }
    Ok(())
}

/// Rules that are switched off are checked like the others, so nothing
/// waits in the file for the day the firewall is turned on.
pub fn check_firewall(
    rules: &FirewallRules,
    app_ports: &RangeInclusive<u16>,
) -> Result<(), Violation> {
    if rules.allow.len() > FirewallRules::MAX_ALLOW {
        return violation(format!(
            "at most {} open ports or port ranges",
            FirewallRules::MAX_ALLOW
        ));
    }
    if rules.block.len() > FirewallRules::MAX_BLOCK {
        return violation(format!(
            "at most {} blocked addresses",
            FirewallRules::MAX_BLOCK
        ));
    }
    for (i, rule) in rules.allow.iter().enumerate() {
        check_allow(rule, app_ports)?;
        let same = |r: &AllowRule| r.transport == rule.transport && r.ports == rule.ports;
        if rules.allow[..i].iter().any(same) {
            return violation(format!(
                "{} {} is listed twice",
                rule.transport.as_str(),
                rule.ports
            ));
        }
    }
    for (i, rule) in rules.block.iter().enumerate() {
        check_net(&rule.net)?;
        if rules.block[..i].iter().any(|b| b.net == rule.net) {
            return violation(format!("{} is blocked twice", rule.net));
        }
    }
    Ok(())
}

fn check_allow(rule: &AllowRule, app_ports: &RangeInclusive<u16>) -> Result<(), Violation> {
    let PortRange { first, last } = rule.ports;
    if first == 0 || last < first {
        return violation(format!("{first}-{last} is not a port range"));
    }
    if first <= *app_ports.end() && last >= *app_ports.start() {
        return violation(format!(
            "ports {}-{} belong to apps, which are reached through their domains",
            app_ports.start(),
            app_ports.end()
        ));
    }
    if let Some((port, what)) = CLOSED_PORTS.iter().find(|(p, _)| rule.ports.contains(*p)) {
        return violation(format!("port {port} is {what} and stays closed"));
    }
    if rule.from.len() > AllowRule::MAX_FROM {
        return violation(format!(
            "at most {} addresses per open port",
            AllowRule::MAX_FROM
        ));
    }
    rule.from.iter().try_for_each(check_net)?;
    if rule.from.is_empty()
        && let Some((port, what)) = PRIVATE_PORTS.iter().find(|(p, _)| rule.ports.contains(*p))
    {
        return violation(format!(
            "port {port} is {what}; name the addresses that may reach it"
        ));
    }
    Ok(())
}

fn check_net(net: &IpNet) -> Result<(), Violation> {
    let widest = if net.is_ipv4() {
        WIDEST_IPV4
    } else {
        WIDEST_IPV6
    };
    if net.prefix() < widest {
        return violation(format!("{net} covers too much of the internet"));
    }
    let special = match net.addr() {
        std::net::IpAddr::V4(a) => {
            a.octets()[0] == 0
                || a.is_loopback()
                || a.is_link_local()
                || a.is_multicast()
                || a.is_broadcast()
        }
        std::net::IpAddr::V6(a) => {
            a.is_unspecified() || a.is_loopback() || a.is_unicast_link_local() || a.is_multicast()
        }
    };
    if special {
        return violation(format!("{net} is not an address of another machine"));
    }
    Ok(())
}

/// What holds for every container the helper starts.
fn check_container(
    app: &AppName,
    image: &ImageRef,
    l: Limits,
    env: &[EnvVar],
    volume: Option<&MountPath>,
) -> Result<(), Violation> {
    check_app(app)?;
    if !image.is_pinned() {
        return violation("image must be pinned by digest (pull it first)");
    }
    // An app may run its own builds, never another app's.
    if image.is_built() && image.repository() != ImageRef::built_repository(app) {
        return violation("an app can only run images built for it");
    }
    if !MEMORY_MIB.contains(&l.memory_mib) {
        return violation(format!("memory limit {} MiB is out of range", l.memory_mib));
    }
    if !CPU_MILLIS.contains(&l.cpu_millis) {
        return violation(format!(
            "CPU limit {} millicores is out of range",
            l.cpu_millis
        ));
    }
    if !PIDS.contains(&l.pids) {
        return violation(format!("pids limit {} is out of range", l.pids));
    }
    if env.len() > RunApp::MAX_ENV {
        return violation(format!(
            "{} environment variables exceeds the limit of {}",
            env.len(),
            RunApp::MAX_ENV
        ));
    }
    let names: BTreeSet<_> = env.iter().map(|e| e.name.as_str()).collect();
    if names.len() != env.len() {
        return violation("duplicate environment variable name");
    }
    let total: usize = env
        .iter()
        .map(|e| e.name.as_str().len() + e.value.expose().len())
        .sum();
    if total > MAX_ENV_BYTES {
        return violation("environment is too large");
    }
    if let Some(path) = volume {
        check_mount_path(path)?;
    }
    Ok(())
}

/// Caddy route id for an app. Derived here, never taken from the request.
pub fn route_id(app: &AppName) -> String {
    format!("{ROUTE_ID_PREFIX}{}", app.as_str())
}

/// Container name for one deployment. Derived here, never taken from the
/// request, so the helper can only ever touch its own containers.
pub fn container_name(app: &AppName, deployment: u64) -> String {
    format!("{CONTAINER_PREFIX}{}-d{deployment}", app.as_str())
}

/// Container name for the runs of one schedule: one name, one run at a time.
pub fn task_name(app: &AppName, schedule: u64) -> String {
    format!("{TASK_PREFIX}{}-s{schedule}", app.as_str())
}

/// Container name of the app's database.
pub fn database_name(app: &AppName) -> String {
    format!("{DATABASE_PREFIX}{}", app.as_str())
}

/// Container name of the app's Redis.
pub fn cache_name(app: &AppName) -> String {
    format!("{CACHE_PREFIX}{}", app.as_str())
}

/// The app's own bridge network.
pub fn network_name(app: &AppName) -> String {
    format!("{NETWORK_PREFIX}{}", app.as_str())
}

/// Dial target for an upstream. Containers are reached by their name on the
/// app's own network; loopback targets are always 127.0.0.1, never 0.0.0.0.
pub fn dial_target(app: &AppName, upstream: &Upstream) -> String {
    match upstream {
        Upstream::Loopback { port } => format!("127.0.0.1:{port}"),
        Upstream::AppContainer { port } => format!("{CONTAINER_PREFIX}{}:{port}", app.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_APP_PORT_RANGE as PORTS;
    use kh_protocol::{EnvName, EnvValue, EnvVar, Limits};

    fn req(app: &str, hosts: &[&str], upstream: Upstream) -> ApplyRoute {
        ApplyRoute {
            app: AppName::parse(app).unwrap(),
            hosts: hosts.iter().map(|h| Hostname::parse(h).unwrap()).collect(),
            upstream,
            protection: WebProtection::default(),
        }
    }

    const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn run(app: &str) -> RunApp {
        RunApp {
            app: AppName::parse(app).unwrap(),
            deployment: 1,
            image: ImageRef::parse(&format!("nginx@{DIGEST}")).unwrap(),
            container_port: 8080,
            host_port: 20001,
            limits: Limits {
                memory_mib: 256,
                cpu_millis: 500,
                pids: 256,
            },
            env: vec![],
            volume: None,
        }
    }

    #[test]
    fn volume_sizes_and_mount_paths() {
        let ensure = |app: &str, size_mib| EnsureVolume {
            app: AppName::parse(app).unwrap(),
            kind: Default::default(),
            size_mib,
        };
        assert!(check_ensure_volume(&ensure("blog", 1024)).is_ok());
        for bad in [
            ensure("blog", 0),
            ensure("blog", 63),
            ensure("blog", 1_048_577),
            ensure("keelhost", 1024),
        ] {
            assert!(check_ensure_volume(&bad).is_err(), "{bad:?}");
        }
        let with = |path: &str| RunApp {
            volume: Some(MountPath::parse(path).unwrap()),
            ..run("blog")
        };
        for ok in [
            "/data",
            "/var/lib/postgresql/data",
            "/etc/app",
            "/procfs",
            "/tmpdata",
        ] {
            assert!(check_run_app(&with(ok), &PORTS).is_ok(), "{ok}");
        }
        for bad in [
            "/proc",
            "/proc/sys",
            "/sys/fs/cgroup",
            "/dev",
            "/dev/shm",
            "/tmp",
            "/tmp/x",
            "/etc",
            "/etc/hosts",
            "/etc/resolv.conf",
        ] {
            assert!(check_run_app(&with(bad), &PORTS).is_err(), "{bad}");
        }
    }

    #[test]
    fn accepts_a_normal_route() {
        let r = req(
            "blog",
            &["blog.example.com"],
            Upstream::AppContainer { port: 80 },
        );
        assert_eq!(check_apply_route(&r, false, &PORTS), Ok(()));
        let r = req(
            "blog",
            &["blog.example.com"],
            Upstream::Loopback { port: 20001 },
        );
        assert_eq!(check_apply_route(&r, false, &PORTS), Ok(()));
    }

    #[test]
    fn rejects_policy_violations() {
        let cases = [
            req(
                "keelhost",
                &["a.example.com"],
                Upstream::Loopback { port: 20001 },
            ),
            req("blog", &[], Upstream::Loopback { port: 20001 }),
            req(
                "blog",
                &["a.example.com", "a.example.com"],
                Upstream::Loopback { port: 20001 },
            ),
            req(
                "blog",
                &["*.example.com"],
                Upstream::Loopback { port: 20001 },
            ),
            req("blog", &["a.example.com"], Upstream::Loopback { port: 22 }),
            req(
                "blog",
                &["a.example.com"],
                Upstream::Loopback { port: 2019 },
            ),
            req(
                "blog",
                &["a.example.com"],
                Upstream::Loopback { port: 8470 },
            ),
            req(
                "blog",
                &["a.example.com"],
                Upstream::Loopback { port: 3000 },
            ),
            req(
                "blog",
                &["a.example.com"],
                Upstream::AppContainer { port: 0 },
            ),
        ];
        for c in cases {
            assert!(check_apply_route(&c, false, &PORTS).is_err(), "{c:?}");
        }
    }

    #[test]
    fn the_public_address_is_one_name() {
        let at = |host: Option<&str>| SetPublicApi {
            host: host.map(|h| Hostname::parse(h).unwrap()),
        };
        assert_eq!(check_public_api(&at(Some("hooks.example.com"))), Ok(()));
        assert_eq!(check_public_api(&at(None)), Ok(()));
        assert!(check_public_api(&at(Some("*.example.com"))).is_err());
    }

    #[test]
    fn too_many_hosts_is_rejected() {
        let hosts: Vec<String> = (0..17).map(|i| format!("h{i}.example.com")).collect();
        let refs: Vec<&str> = hosts.iter().map(String::as_str).collect();
        let r = req("blog", &refs, Upstream::Loopback { port: 20001 });
        assert!(check_apply_route(&r, false, &PORTS).is_err());
    }

    #[test]
    fn wildcard_allowed_only_when_enabled() {
        let r = req(
            "blog",
            &["*.example.com"],
            Upstream::Loopback { port: 20001 },
        );
        assert_eq!(check_apply_route(&r, true, &PORTS), Ok(()));
    }

    #[test]
    fn run_app_accepts_a_normal_request() {
        assert_eq!(check_run_app(&run("blog"), &PORTS), Ok(()));
    }

    #[test]
    fn run_app_rejects_policy_violations() {
        let mut cases = Vec::new();
        cases.push(run("keelhost"));
        let mut r = run("blog");
        r.image = ImageRef::parse("nginx:latest").unwrap();
        cases.push(r);
        let mut r = run("blog");
        r.deployment = 0;
        cases.push(r);
        let mut r = run("blog");
        r.container_port = 0;
        cases.push(r);
        for port in [22, 80, 443, 2019, 8470, 19999, 30000] {
            let mut r = run("blog");
            r.host_port = port;
            cases.push(r);
        }
        for limits in [
            Limits {
                memory_mib: 0,
                cpu_millis: 500,
                pids: 256,
            },
            Limits {
                memory_mib: 256,
                cpu_millis: 0,
                pids: 256,
            },
            Limits {
                memory_mib: 256,
                cpu_millis: 500,
                pids: 0,
            },
            Limits {
                memory_mib: u32::MAX,
                cpu_millis: 500,
                pids: 256,
            },
        ] {
            let mut r = run("blog");
            r.limits = limits;
            cases.push(r);
        }
        let var = |n: &str, v: &str| EnvVar {
            name: EnvName::parse(n).unwrap(),
            value: EnvValue::parse(v).unwrap(),
        };
        let mut r = run("blog");
        r.env = vec![var("A", "1"), var("A", "2")];
        cases.push(r);
        let mut r = run("blog");
        r.env = (0..65).map(|i| var(&format!("V{i}"), "x")).collect();
        cases.push(r);
        let mut r = run("blog");
        let big = "x".repeat(EnvValue::MAX_LEN);
        r.env = (0..7).map(|i| var(&format!("V{i}"), &big)).collect();
        cases.push(r);
        for c in cases {
            assert!(check_run_app(&c, &PORTS).is_err(), "{c:?}");
        }
    }

    #[test]
    fn built_images_stay_with_their_app() {
        let id = kh_protocol::ImageDigest::parse(&format!("sha256:{}", "c".repeat(64))).unwrap();
        let blog = AppName::parse("blog").unwrap();
        let shop = AppName::parse("shop").unwrap();
        let mut r = run("blog");
        r.image = ImageRef::built(&blog, &id);
        assert_eq!(check_run_app(&r, &PORTS), Ok(()));
        r.image = ImageRef::built(&shop, &id);
        assert!(check_run_app(&r, &PORTS).is_err());
        // A built name is never pulled, pinned or not.
        assert!(check_pull(&ImageRef::built(&blog, &id)).is_err());
        assert!(check_pull(&ImageRef::parse("keelhost.invalid/blog:b1").unwrap()).is_err());
        assert_eq!(check_pull(&ImageRef::parse("nginx:1.27").unwrap()), Ok(()));
    }

    #[test]
    fn build_limits_and_numbers() {
        use kh_protocol::{BuildLimits, ContextPath};
        let ok = BuildImage {
            app: AppName::parse("blog").unwrap(),
            build: 3,
            dockerfile: ContextPath::parse("Dockerfile").unwrap(),
            limits: BuildLimits {
                memory_mib: 1024,
                cpu_millis: 1000,
            },
        };
        assert_eq!(check_build(&ok), Ok(()));
        let mut bad = ok.clone();
        bad.build = 0;
        assert!(check_build(&bad).is_err());
        let mut bad = ok.clone();
        bad.limits.memory_mib = 64;
        assert!(check_build(&bad).is_err());
        let mut bad = ok.clone();
        bad.limits.cpu_millis = 0;
        assert!(check_build(&bad).is_err());
        let mut bad = ok;
        bad.app = AppName::parse("keelhost").unwrap();
        assert!(check_build(&bad).is_err());
    }

    #[test]
    fn derived_names_stay_in_namespace() {
        let app = AppName::parse("blog").unwrap();
        assert_eq!(
            dial_target(&app, &Upstream::Loopback { port: 20001 }),
            "127.0.0.1:20001"
        );
        assert_eq!(
            dial_target(&app, &Upstream::AppContainer { port: 80 }),
            "kh-app-blog:80"
        );
        assert_eq!(route_id(&app), "kh-route-blog");
        assert_eq!(container_name(&app, 7), "kh-app-blog-d7");
        assert_eq!(network_name(&app), "kh-net-blog");
    }
}
