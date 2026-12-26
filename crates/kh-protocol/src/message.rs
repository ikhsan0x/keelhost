use serde::{Deserialize, Serialize};

use crate::{
    AppName, ApplyFirewall, BuildLimits, CleanImages, ContextPath, DestroyVolume, EnvVar,
    FileEntry, FileVersion, FirewallState, HexBytes, Hostname, ImageDigest, ImageRef, ImportVolume,
    IpNet, LeftOut, Limits, ListDir, MakeDir, MountPath, ProtocolError, ReadDump, ReadFile,
    ReleaseSsh, RemovePath, RenamePath, RunCache, RunDatabase, RunTask, SetSshGuard, SshGuardState,
    TrialRef, Upstream, WriteFile,
};

/// Bumped on any incompatible change. Both sides must match exactly.
pub const PROTOCOL_VERSION: u16 = 18;

/// Panel -> helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u16,
    /// Correlation id chosen by the caller; echoed in the response.
    pub id: u64,
    pub op: Operation,
}

impl Request {
    pub fn new(id: u64, op: Operation) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
            op,
        }
    }
}

/// The helper's allowlist. Adding an operation means adding a variant here,
/// an invariant check in the helper, and a regression test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", content = "args", deny_unknown_fields)]
pub enum Operation {
    /// Liveness check; touches nothing.
    #[serde(rename = "helper.ping")]
    Ping,
    /// Create or replace the Caddy route for one app.
    #[serde(rename = "caddy.apply_route")]
    CaddyApplyRoute(ApplyRoute),
    /// Remove one app's Caddy route.
    #[serde(rename = "caddy.remove_route")]
    CaddyRemoveRoute(AppRef),
    /// Open the panel's public address, move it, or close it (ADR-0035).
    #[serde(rename = "caddy.set_public_api")]
    CaddySetPublicApi(SetPublicApi),
    /// Pull an image and report the digest it resolved to.
    #[serde(rename = "docker.pull_image")]
    DockerPullImage(PullImage),
    /// Create the app's own bridge network if it does not exist.
    #[serde(rename = "docker.ensure_network")]
    DockerEnsureNetwork(AppRef),
    /// Create and start one deployment's container with the P0 hardening.
    #[serde(rename = "docker.run_app")]
    DockerRunApp(RunApp),
    /// Stop and remove one deployment's container (never volumes).
    #[serde(rename = "docker.remove_app_container")]
    DockerRemoveAppContainer(AppDeployment),
    /// Read one deployment container's state.
    #[serde(rename = "docker.app_status")]
    DockerAppStatus(AppDeployment),
    /// Stop one deployment's container and keep it.
    #[serde(rename = "docker.stop_app")]
    DockerStopApp(AppDeployment),
    /// Start one deployment's stopped container again, unchanged.
    #[serde(rename = "docker.start_app")]
    DockerStartApp(AppDeployment),
    /// Read the last log lines of one deployment's container. Values from
    /// its environment are replaced by the helper.
    #[serde(rename = "docker.app_logs")]
    DockerAppLogs(ReadLogs),
    /// Run one command in a container of its own from the app's image, wait
    /// for it to end and remove the container.
    #[serde(rename = "docker.run_task")]
    DockerRunTask(RunTask),
    /// Resource counters of every Keelhost-managed container. Read-only.
    #[serde(rename = "docker.stats")]
    DockerStats,
    /// Build an image from a context tarball the panel left at a path the
    /// helper derives from the app and build number.
    #[serde(rename = "docker.build_image")]
    DockerBuildImage(BuildImage),
    /// Remove images that nothing needs, or count them.
    #[serde(rename = "docker.clean_images")]
    DockerCleanImages(CleanImages),
    /// Create the app's volume image if it does not exist, and make sure
    /// it is mounted. The helper derives every path from the app name.
    #[serde(rename = "volume.ensure")]
    VolumeEnsure(EnsureVolume),
    /// Make a volume larger while it is in use. Never smaller.
    #[serde(rename = "volume.grow")]
    VolumeGrow(EnsureVolume),
    /// Delete a volume and all its data. Only one that no container has.
    #[serde(rename = "volume.destroy")]
    VolumeDestroy(DestroyVolume),
    /// Size and usage of every app volume. Read-only.
    #[serde(rename = "volume.list")]
    VolumeList,
    /// One page of a directory in the app's volume. Read-only.
    #[serde(rename = "volume.list_dir")]
    VolumeListDir(ListDir),
    /// A piece of a regular file in the app's volume. Read-only.
    #[serde(rename = "volume.read_file")]
    VolumeReadFile(ReadFile),
    /// Copy a file the panel left at a derived path into the app's volume.
    #[serde(rename = "volume.write_file")]
    VolumeWriteFile(WriteFile),
    #[serde(rename = "volume.make_dir")]
    VolumeMakeDir(MakeDir),
    /// Rename or move inside the app's volume, never over something.
    #[serde(rename = "volume.rename")]
    VolumeRename(RenamePath),
    #[serde(rename = "volume.remove")]
    VolumeRemove(RemovePath),
    /// Send everything in the app's volume as a tar archive. The data
    /// follows the answer (see `stream`). Read-only.
    #[serde(rename = "volume.export")]
    VolumeExport(AppRef),
    /// Replace everything in the app's volume with such an archive. Only
    /// while no container uses it.
    #[serde(rename = "volume.import")]
    VolumeImport(ImportVolume),
    /// Start the app's database server, in place of an earlier one.
    #[serde(rename = "database.run")]
    DatabaseRun(RunDatabase),
    /// Read how the app's database is doing.
    #[serde(rename = "database.status")]
    DatabaseStatus(AppRef),
    /// Remove the app's database container and its dump, never the volume.
    #[serde(rename = "database.remove")]
    DatabaseRemove(AppRef),
    /// Dump the app's database into a file the helper keeps.
    #[serde(rename = "database.dump")]
    DatabaseDump(AppRef),
    /// A piece of that file. Read-only.
    #[serde(rename = "database.read_dump")]
    DatabaseReadDump(ReadDump),
    /// The host firewall's rules and what listens on the server. Read-only.
    #[serde(rename = "firewall.status")]
    FirewallStatus,
    /// Use new host firewall rules, on trial until they are confirmed.
    #[serde(rename = "firewall.apply")]
    FirewallApply(ApplyFirewall),
    /// Keep the rules that are on trial.
    #[serde(rename = "firewall.confirm")]
    FirewallConfirm(TrialRef),
    /// Go back to the saved rules now.
    #[serde(rename = "firewall.revert")]
    FirewallRevert(TrialRef),
    /// Addresses blocked after failed SSH logins. Read-only.
    #[serde(rename = "ssh_guard.status")]
    SshGuardStatus,
    /// Turn the blocking of such addresses on or off.
    #[serde(rename = "ssh_guard.set")]
    SshGuardSet(SetSshGuard),
    /// Lift the block of one address.
    #[serde(rename = "ssh_guard.release")]
    SshGuardRelease(ReleaseSsh),
    /// Start the app's Redis, in place of an earlier one.
    #[serde(rename = "cache.run")]
    CacheRun(RunCache),
    /// Read how the app's Redis is doing; answered like `database.status`.
    #[serde(rename = "cache.status")]
    CacheStatus(AppRef),
    /// Remove the app's Redis container.
    #[serde(rename = "cache.remove")]
    CacheRemove(AppRef),
}

impl Operation {
    pub fn name(&self) -> &'static str {
        match self {
            Operation::Ping => "helper.ping",
            Operation::CaddyApplyRoute(_) => "caddy.apply_route",
            Operation::CaddyRemoveRoute(_) => "caddy.remove_route",
            Operation::CaddySetPublicApi(_) => "caddy.set_public_api",
            Operation::DockerPullImage(_) => "docker.pull_image",
            Operation::DockerEnsureNetwork(_) => "docker.ensure_network",
            Operation::DockerRunApp(_) => "docker.run_app",
            Operation::DockerRemoveAppContainer(_) => "docker.remove_app_container",
            Operation::DockerAppStatus(_) => "docker.app_status",
            Operation::DockerStopApp(_) => "docker.stop_app",
            Operation::DockerStartApp(_) => "docker.start_app",
            Operation::DockerAppLogs(_) => "docker.app_logs",
            Operation::DockerRunTask(_) => "docker.run_task",
            Operation::DockerStats => "docker.stats",
            Operation::DockerBuildImage(_) => "docker.build_image",
            Operation::DockerCleanImages(_) => "docker.clean_images",
            Operation::VolumeEnsure(_) => "volume.ensure",
            Operation::VolumeGrow(_) => "volume.grow",
            Operation::VolumeDestroy(_) => "volume.destroy",
            Operation::VolumeList => "volume.list",
            Operation::VolumeListDir(_) => "volume.list_dir",
            Operation::VolumeReadFile(_) => "volume.read_file",
            Operation::VolumeWriteFile(_) => "volume.write_file",
            Operation::VolumeMakeDir(_) => "volume.make_dir",
            Operation::VolumeRename(_) => "volume.rename",
            Operation::VolumeRemove(_) => "volume.remove",
            Operation::VolumeExport(_) => "volume.export",
            Operation::VolumeImport(_) => "volume.import",
            Operation::DatabaseRun(_) => "database.run",
            Operation::DatabaseStatus(_) => "database.status",
            Operation::DatabaseRemove(_) => "database.remove",
            Operation::DatabaseDump(_) => "database.dump",
            Operation::DatabaseReadDump(_) => "database.read_dump",
            Operation::FirewallStatus => "firewall.status",
            Operation::FirewallApply(_) => "firewall.apply",
            Operation::FirewallConfirm(_) => "firewall.confirm",
            Operation::FirewallRevert(_) => "firewall.revert",
            Operation::SshGuardStatus => "ssh_guard.status",
            Operation::SshGuardSet(_) => "ssh_guard.set",
            Operation::SshGuardRelease(_) => "ssh_guard.release",
            Operation::CacheRun(_) => "cache.run",
            Operation::CacheStatus(_) => "cache.status",
            Operation::CacheRemove(_) => "cache.remove",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyRoute {
    pub app: AppName,
    pub hosts: Vec<Hostname>,
    pub upstream: Upstream,
    pub protection: WebProtection,
}

impl ApplyRoute {
    /// Upper bound on hostnames per app route.
    pub const MAX_HOSTS: usize = 16;
}

/// What Caddy does for an app before a request reaches it (ADR-0029).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebProtection {
    /// Hide files such as `.env` and `.git`, and add security headers.
    pub enabled: bool,
    /// Who may open the app; empty means everyone.
    pub allow_from: Vec<IpNet>,
}

impl WebProtection {
    pub const MAX_FROM: usize = 32;
}

impl Default for WebProtection {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_from: Vec::new(),
        }
    }
}

/// The one name under which the internet reaches a small part of the panel.
/// The helper knows by itself which paths those are and where they lead, so
/// a request cannot open anything else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetPublicApi {
    /// `null` closes it.
    pub host: Option<Hostname>,
}

impl SetPublicApi {
    /// The panel's second listener on 127.0.0.1, which answers only what
    /// the public address is for.
    pub const PORT: u16 = 8471;
    /// Larger request bodies are refused.
    pub const MAX_BODY: usize = 2 * 1024 * 1024;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppRef {
    pub app: AppName,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppDeployment {
    pub app: AppName,
    /// Deployment number, unique per app and never reused.
    pub deployment: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadLogs {
    pub app: AppName,
    pub deployment: u64,
    /// How many of the newest entries to read.
    pub lines: u16,
}

impl ReadLogs {
    pub const LINES: std::ops::RangeInclusive<u16> = 1..=500;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogStream {
    Stdout,
    Stderr,
}

/// One line a container wrote, without control characters and without the
/// values of its environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogLine {
    pub stream: LogStream,
    /// RFC 3339 time from Docker; empty if it gave none.
    pub at: String,
    pub text: String,
}

impl LogLine {
    /// Bytes of a timestamp.
    pub const MAX_AT: usize = 35;
    /// Characters kept per line.
    pub const MAX_TEXT: usize = 2000;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PullImage {
    pub image: ImageRef,
}

/// One image build. The request names no file path: the helper opens
/// `<build dir>/<app>/<build>.tar` itself, and fixes the tag, network and
/// every other build option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildImage {
    pub app: AppName,
    /// Build number, unique per app (the deploy uses its deployment id).
    pub build: u64,
    /// Dockerfile inside the context.
    pub dockerfile: ContextPath,
    pub limits: BuildLimits,
}

/// What a volume is for. An app can have one of each.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum VolumeKind {
    /// The app's own files.
    #[default]
    App,
    /// The files of the app's database server.
    Database,
}

/// One app volume: a fixed-size filesystem image that only this app's
/// containers mount. The request names no file or directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnsureVolume {
    pub app: AppName,
    pub kind: VolumeKind,
    /// Size of the volume in MiB. It is also the app's disk quota.
    pub size_mib: u32,
}

impl EnsureVolume {
    /// Volume sizes the helper creates: 64 MiB to 1 TiB.
    pub const SIZE_MIB: std::ops::RangeInclusive<u32> = 64..=1_048_576;
}

/// Everything the helper needs to start one deployment. There is no field
/// for host paths, capabilities, privileged mode, host networking or a
/// bind address: the helper fixes those itself. The only mount an app can
/// ask for is its own volume, and only where it appears in the container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunApp {
    pub app: AppName,
    pub deployment: u64,
    /// Must be pinned by digest (the result of `docker.pull_image`).
    pub image: ImageRef,
    /// Port the app listens on inside the container.
    pub container_port: u16,
    /// Port published on 127.0.0.1 for Caddy. Never on 0.0.0.0.
    pub host_port: u16,
    pub limits: Limits,
    pub env: Vec<EnvVar>,
    /// Where the app's volume (see `volume.ensure`) appears in the
    /// container. The helper picks the host side itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<MountPath>,
}

impl RunApp {
    pub const MAX_ENV: usize = 64;
}

/// Coarse container state, as Docker reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerState {
    Created,
    Running,
    Restarting,
    Paused,
    Exited,
    Dead,
    /// No such container.
    Missing,
    Other,
}

/// Raw counters for one managed container. Counters are cumulative since
/// the container started; the panel turns them into rates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerSample {
    pub app: AppName,
    pub deployment: u64,
    pub state: ContainerState,
    pub restart_count: u32,
    pub oom_killed: bool,
    /// Total CPU time used, in nanoseconds.
    pub cpu_ns: u64,
    pub mem_bytes: u64,
    pub mem_limit_bytes: u64,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
    pub blk_read_bytes: u64,
    pub blk_write_bytes: u64,
    pub pids: u32,
}

impl ContainerSample {
    /// Upper bound on samples per answer, so the answer always fits a frame.
    pub const MAX_PER_ANSWER: usize = 128;
}

/// One app volume as the helper sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeInfo {
    pub app: AppName,
    pub kind: VolumeKind,
    /// Size of the volume image, which is the most the app can store.
    pub size_bytes: u64,
    pub mounted: bool,
    /// Bytes in use and still free; only known while mounted.
    pub used_bytes: Option<u64>,
    pub avail_bytes: Option<u64>,
}

impl VolumeInfo {
    /// Upper bound on volumes per answer, so the answer always fits a frame.
    pub const MAX_PER_ANSWER: usize = 128;
}

/// Helper -> panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub version: u16,
    pub id: u64,
    pub outcome: Outcome,
}

impl Response {
    pub fn ok(id: u64, detail: OkDetail) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
            outcome: Outcome::Ok(detail),
        }
    }

    pub fn err(id: u64, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
            outcome: Outcome::Err {
                code,
                message: message.into(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Ok(OkDetail),
    Err { code: ErrorCode, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OkDetail {
    Pong,
    RouteApplied {
        route_id: String,
        change: RouteChange,
    },
    RouteRemoved {
        existed: bool,
    },
    ImagePulled {
        digest: ImageDigest,
    },
    NetworkReady {
        network: String,
        created: bool,
    },
    AppStarted {
        container: String,
        container_id: String,
    },
    AppRemoved {
        existed: bool,
    },
    AppStatus {
        state: ContainerState,
        restart_count: u32,
        oom_killed: bool,
    },
    ContainerStopped {
        /// False when it was not running in the first place.
        was_running: bool,
    },
    ContainerStarted {
        /// True when it was running already.
        was_running: bool,
    },
    AppLogs {
        /// Oldest first.
        lines: Vec<LogLine>,
        /// True when some of the requested lines did not fit one answer.
        truncated: bool,
    },
    TaskFinished {
        /// The command's exit code; 0 means it succeeded.
        exit_code: i32,
        /// The helper stopped it at the time limit.
        timed_out: bool,
        oom_killed: bool,
        /// The end of its output, oldest first.
        lines: Vec<LogLine>,
        /// True when there was more output than this.
        truncated: bool,
    },
    DatabaseStatus {
        state: ContainerState,
        /// It answers connections.
        ready: bool,
        oom_killed: bool,
        /// The last lines it wrote, unless it is ready.
        lines: Vec<LogLine>,
    },
    DatabaseDumped {
        size: u64,
    },
    ContainerStats {
        containers: Vec<ContainerSample>,
        /// True when more managed containers exist than fit one answer.
        truncated: bool,
    },
    ImageBuilt {
        /// `keelhost.invalid/<app>@<image id>`, ready for `docker.run_app`.
        image: ImageRef,
        /// The last lines of build output, at most [`OkDetail::MAX_LOG_LINES`].
        log: Vec<String>,
    },
    ImagesCleaned {
        /// Images removed, or that would be.
        removed: u32,
        /// Disk space that came free; at least this much would.
        freed_bytes: u64,
        /// Images that are left, and the space all of them take.
        images: u32,
        total_bytes: u64,
    },
    VolumeReady {
        /// False when the volume already existed.
        created: bool,
        /// It can be more than was asked for, never less.
        size_bytes: u64,
    },
    VolumeDestroyed {
        existed: bool,
    },
    Volumes {
        volumes: Vec<VolumeInfo>,
        /// True when more volumes exist than fit one answer.
        truncated: bool,
    },
    DirListed {
        /// Directories first, then by name.
        entries: Vec<FileEntry>,
        /// Where the next page starts; `None` at the end.
        next: Option<u32>,
        /// True when some entries cannot be shown: names that are no valid
        /// path, or more entries than the helper reads.
        incomplete: bool,
    },
    FileChunk {
        /// Empty at the end of the file.
        data: HexBytes,
        size: u64,
        version: FileVersion,
    },
    FileWritten {
        version: FileVersion,
    },
    /// Made, renamed or removed.
    PathChanged,
    /// Raw data follows, from the helper or from the panel (see `stream`).
    StreamReady,
    /// The archive before this answer is complete.
    VolumeExported {
        files: u64,
        /// Bytes of file contents.
        bytes: u64,
        /// Nothing could write to the volume while it was read: the app
        /// was stopped, or paused for that moment.
        consistent: bool,
        left_out: LeftOut,
    },
    /// The volume holds what the archive held, and nothing else.
    VolumeImported {
        files: u64,
        bytes: u64,
    },
    /// The answer to every `firewall.*` operation.
    Firewall {
        state: Box<FirewallState>,
    },
    /// The answer to every `ssh_guard.*` operation.
    SshGuard {
        state: SshGuardState,
    },
}

impl OkDetail {
    /// Build output lines returned with a build result or failure.
    pub const MAX_LOG_LINES: usize = 60;
    /// Characters kept per build output line.
    pub const MAX_LOG_LINE: usize = 240;
    /// Separates the reason from the build output in the message of a
    /// failed build. Its presence also tells the panel that the build
    /// itself failed (a problem in the source, not worth a retry), as
    /// opposed to the daemon being unreachable.
    pub const BUILD_LOG_MARKER: &'static str = "\n--- last build output ---\n";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteChange {
    Created,
    Replaced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    UnsupportedVersion,
    Malformed,
    InvariantViolation,
    /// The file or directory does not exist.
    NotFound,
    Conflict,
    Upstream,
    Internal,
}

/// Only the version field, read before the full parse so that a newer peer
/// gets "unsupported version" instead of a confusing parse error.
#[derive(Deserialize)]
struct VersionProbe {
    version: u16,
}

fn check_version(body: &[u8]) -> Result<(), ProtocolError> {
    let probe: VersionProbe = serde_json::from_slice(body)?;
    if probe.version != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion {
            got: probe.version,
            supported: PROTOCOL_VERSION,
        });
    }
    Ok(())
}

/// Parses a frame body (without the length prefix) into a request.
pub fn decode_request(body: &[u8]) -> Result<Request, ProtocolError> {
    if body.len() > crate::MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge(body.len()));
    }
    check_version(body)?;
    Ok(serde_json::from_slice(body)?)
}

/// Parses a frame body (without the length prefix) into a response.
pub fn decode_response(body: &[u8]) -> Result<Response, ProtocolError> {
    if body.len() > crate::MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge(body.len()));
    }
    check_version(body)?;
    Ok(serde_json::from_slice(body)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FRAME_HEADER_LEN, encode_frame};

    fn sample() -> Request {
        Request::new(
            7,
            Operation::CaddyApplyRoute(ApplyRoute {
                app: AppName::parse("blog").unwrap(),
                hosts: vec![Hostname::parse("blog.example.com").unwrap()],
                upstream: Upstream::Loopback { port: 3000 },
                protection: WebProtection::default(),
            }),
        )
    }

    #[test]
    fn request_round_trips_through_a_frame() {
        let req = sample();
        let frame = encode_frame(&req).unwrap();
        let back = decode_request(&frame[FRAME_HEADER_LEN..]).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn wire_format_is_stable() {
        let json = serde_json::to_string(&sample()).unwrap();
        assert_eq!(
            json,
            r#"{"version":18,"id":7,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":3000},"protection":{"enabled":true,"allow_from":[]}}}}"#
        );
    }

    #[test]
    fn rejects_other_versions_before_parsing_the_rest() {
        let body = br#"{"version":19,"id":1,"op":{"name":"future.op"}}"#;
        assert!(matches!(
            decode_request(body),
            Err(ProtocolError::UnsupportedVersion {
                got: 19,
                supported: 18
            })
        ));
    }

    #[test]
    fn rejects_unknown_operations_and_fields() {
        for body in [
            r#"{"version":18,"id":1,"op":{"name":"shell.exec","args":{"cmd":"id"}}}"#,
            r#"{"version":18,"id":1,"op":{"name":"helper.ping"},"admin":true}"#,
            r#"{"version":18,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":3000},"protection":{"enabled":true,"allow_from":[]},"raw":"{}"}}}"#,
            r#"{"version":18,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"../etc","hosts":["blog.example.com"],"upstream":{"kind":"loopback","port":3000},"protection":{"enabled":true,"allow_from":[]}}}}"#,
            r#"{"version":18,"id":1,"op":{"name":"caddy.apply_route","args":{"app":"blog","hosts":["169.254.169.254"],"upstream":{"kind":"loopback","port":3000},"protection":{"enabled":true,"allow_from":[]}}}}"#,
        ] {
            assert!(decode_request(body.as_bytes()).is_err(), "{body}");
        }
    }

    #[test]
    fn the_public_address_is_a_name_and_nothing_else() {
        let wrap = |args: &str| {
            format!(
                r#"{{"version":18,"id":1,"op":{{"name":"caddy.set_public_api","args":{args}}}}}"#
            )
        };
        for ok in [r#"{"host":"hooks.example.com"}"#, r#"{"host":null}"#] {
            assert!(decode_request(wrap(ok).as_bytes()).is_ok(), "{ok}");
        }
        for bad in [
            r#"{"host":"127.0.0.1"}"#,
            r#"{"host":"hooks.example.com","port":8470}"#,
            r#"{"host":"hooks.example.com","paths":["/*"]}"#,
            r#"{"host":"hooks.example.com","upstream":{"kind":"loopback","port":8470}}"#,
            r#"{"host":["a.example.com","b.example.com"]}"#,
        ] {
            assert!(decode_request(wrap(bad).as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn run_app_rejects_unsafe_extras() {
        let base = r#"{"app":"blog","deployment":3,"image":"nginx@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","container_port":8080,"host_port":20001,"limits":{"memory_mib":256,"cpu_millis":500,"pids":256},"env":[]"#;
        let wrap = |args: &str| {
            format!(r#"{{"version":18,"id":1,"op":{{"name":"docker.run_app","args":{args}}}}}"#)
        };
        let ok = wrap(&format!("{base}}}"));
        assert!(decode_request(ok.as_bytes()).is_ok(), "{ok}");
        for extra in [
            r#","privileged":true"#,
            r#","binds":["/:/host"]"#,
            r#","network_mode":"host""#,
            r#","host_ip":"0.0.0.0""#,
            r#","cap_add":["SYS_ADMIN"]"#,
        ] {
            let body = wrap(&format!("{base}{extra}}}"));
            assert!(decode_request(body.as_bytes()).is_err(), "{extra}");
        }
        let bad_env = wrap(&format!(
            "{}}}",
            base.replace(r#""env":[]"#, r#""env":[{"name":"A=B","value":"x"}]"#)
        ));
        assert!(decode_request(bad_env.as_bytes()).is_err());
    }

    #[test]
    fn debug_output_redacts_env_values() {
        let body = r#"{"version":18,"id":1,"op":{"name":"docker.run_app","args":{"app":"blog","deployment":3,"image":"nginx@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","container_port":8080,"host_port":20001,"limits":{"memory_mib":256,"cpu_millis":500,"pids":256},"env":[{"name":"API_KEY","value":"canary-7f3a"}]}}}"#;
        let req = decode_request(body.as_bytes()).unwrap();
        assert!(!format!("{req:?}").contains("canary-7f3a"));
    }

    #[test]
    fn stats_answer_for_the_maximum_fits_one_frame() {
        let big = ContainerSample {
            app: AppName::parse(&"a".repeat(AppName::MAX_LEN)).unwrap(),
            deployment: 999_999_999,
            state: ContainerState::Restarting,
            restart_count: u32::MAX,
            oom_killed: true,
            cpu_ns: u64::MAX,
            mem_bytes: u64::MAX,
            mem_limit_bytes: u64::MAX,
            net_rx_bytes: u64::MAX,
            net_tx_bytes: u64::MAX,
            blk_read_bytes: u64::MAX,
            blk_write_bytes: u64::MAX,
            pids: u32::MAX,
        };
        let resp = Response::ok(
            u64::MAX,
            OkDetail::ContainerStats {
                containers: vec![big; ContainerSample::MAX_PER_ANSWER],
                truncated: true,
            },
        );
        let frame = encode_frame(&resp).unwrap();
        assert_eq!(decode_response(&frame[FRAME_HEADER_LEN..]).unwrap(), resp);
    }

    #[test]
    fn stats_takes_no_arguments() {
        let ok = br#"{"version":18,"id":1,"op":{"name":"docker.stats"}}"#;
        assert_eq!(decode_request(ok).unwrap().op, Operation::DockerStats);
        let extra = br#"{"version":18,"id":1,"op":{"name":"docker.stats","args":{"all":true}}}"#;
        assert!(decode_request(extra).is_err());
    }

    #[test]
    fn build_image_takes_no_path_or_options() {
        let base = r#"{"app":"blog","build":12,"dockerfile":"Dockerfile","limits":{"memory_mib":1024,"cpu_millis":1000}"#;
        let wrap = |args: &str| {
            format!(r#"{{"version":18,"id":1,"op":{{"name":"docker.build_image","args":{args}}}}}"#)
        };
        assert!(decode_request(wrap(&format!("{base}}}")).as_bytes()).is_ok());
        for extra in [
            r#","context":"/etc""#,
            r#","path":"/root/x.tar""#,
            r#","network_mode":"host""#,
            r#","tag":"nginx:latest""#,
            r#","buildargs":{"A":"b"}"#,
            r#","remote":"https://example.com/x.tar""#,
        ] {
            let body = wrap(&format!("{base}{extra}}}"));
            assert!(decode_request(body.as_bytes()).is_err(), "{extra}");
        }
        for path in ["/etc/passwd", "../x", "a/../../b", "-f"] {
            let body = wrap(&format!("{}}}", base.replace("Dockerfile", path)));
            assert!(decode_request(body.as_bytes()).is_err(), "{path}");
        }
    }

    #[test]
    fn build_answer_for_the_maximum_fits_one_frame() {
        let app = AppName::parse(&"a".repeat(AppName::MAX_LEN)).unwrap();
        let id = ImageDigest::parse(&format!("sha256:{}", "f".repeat(64))).unwrap();
        let line =
            "\u{1b}".repeat(OkDetail::MAX_LOG_LINE / 6) + &"x".repeat(OkDetail::MAX_LOG_LINE);
        let line: String = line.chars().take(OkDetail::MAX_LOG_LINE).collect();
        let resp = Response::ok(
            u64::MAX,
            OkDetail::ImageBuilt {
                image: ImageRef::built(&app, &id),
                log: vec![line; OkDetail::MAX_LOG_LINES],
            },
        );
        let frame = encode_frame(&resp).unwrap();
        assert_eq!(decode_response(&frame[FRAME_HEADER_LEN..]).unwrap(), resp);
    }

    #[test]
    fn run_app_volume_is_only_a_container_path() {
        let base = r#"{"app":"blog","deployment":3,"image":"nginx@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","container_port":8080,"host_port":20001,"limits":{"memory_mib":256,"cpu_millis":500,"pids":256},"env":[]"#;
        let wrap = |args: &str| {
            format!(r#"{{"version":18,"id":1,"op":{{"name":"docker.run_app","args":{args}}}}}"#)
        };
        let ok = decode_request(wrap(&format!(r#"{base},"volume":"/data"}}"#)).as_bytes()).unwrap();
        let Operation::DockerRunApp(run) = ok.op else {
            panic!("not a run_app");
        };
        assert_eq!(run.volume.as_ref().map(MountPath::as_str), Some("/data"));
        for bad in [
            r#","volume":"data""#,
            r#","volume":"/""#,
            r#","volume":"/data/../../etc""#,
            r#","volume":{"source":"/etc","target":"/data"}"#,
            r#","volume":"/data:/host""#,
        ] {
            let body = wrap(&format!("{base}{bad}}}"));
            assert!(decode_request(body.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn volume_ops_take_no_paths() {
        let wrap = |op: &str| format!(r#"{{"version":18,"id":1,"op":{op}}}"#);
        let ok =
            wrap(r#"{"name":"volume.ensure","args":{"app":"blog","kind":"app","size_mib":1024}}"#);
        assert!(decode_request(ok.as_bytes()).is_ok());
        let list = wrap(r#"{"name":"volume.list"}"#);
        assert_eq!(
            decode_request(list.as_bytes()).unwrap().op,
            Operation::VolumeList
        );
        for bad in [
            r#"{"name":"volume.ensure","args":{"app":"blog","kind":"app","size_mib":1024,"path":"/etc"}}"#,
            r#"{"name":"volume.ensure","args":{"app":"../x","kind":"app","size_mib":1024}}"#,
            r#"{"name":"volume.ensure","args":{"app":"blog","kind":"app","size_mib":-1}}"#,
            r#"{"name":"volume.ensure","args":{"app":"blog","kind":"app","size_mib":"1G"}}"#,
            r#"{"name":"volume.list","args":{"all":true}}"#,
            r#"{"name":"volume.remove","args":{"app":"blog"}}"#,
        ] {
            assert!(decode_request(wrap(bad).as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn destroying_a_volume_names_it_and_nothing_else() {
        let wrap = |args: &str| {
            format!(r#"{{"version":18,"id":1,"op":{{"name":"volume.destroy","args":{args}}}}}"#)
        };
        let ok = wrap(r#"{"app":"blog","kind":"database"}"#);
        assert!(decode_request(ok.as_bytes()).is_ok());
        for bad in [
            r#"{"app":"blog"}"#,
            r#"{"app":"blog","kind":"all"}"#,
            r#"{"app":"*","kind":"app"}"#,
            r#"{"app":"blog","kind":"app","force":true}"#,
        ] {
            assert!(decode_request(wrap(bad).as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_largest_clean_request_fits_one_frame() {
        let digest = ImageDigest::parse(&format!("sha256:{}", "f".repeat(64))).unwrap();
        let repo = format!("r.example.com/{}", "a/".repeat(64));
        let repo = repo.trim_end_matches('/');
        let image = ImageRef::parse(repo).unwrap().pinned_to(&digest);
        let req = Request::new(
            u64::MAX,
            Operation::DockerCleanImages(CleanImages {
                keep: vec![digest; CleanImages::MAX_KEEP],
                drop: vec![image; CleanImages::MAX_DROP],
                dry_run: false,
            }),
        );
        let frame = encode_frame(&req).unwrap();
        assert_eq!(decode_request(&frame[FRAME_HEADER_LEN..]).unwrap(), req);
    }

    #[test]
    fn volume_answer_for_the_maximum_fits_one_frame() {
        let info = VolumeInfo {
            kind: VolumeKind::Database,
            app: AppName::parse(&"a".repeat(AppName::MAX_LEN)).unwrap(),
            size_bytes: u64::MAX,
            mounted: true,
            used_bytes: Some(u64::MAX),
            avail_bytes: Some(u64::MAX),
        };
        let resp = Response::ok(
            u64::MAX,
            OkDetail::Volumes {
                volumes: vec![info; VolumeInfo::MAX_PER_ANSWER],
                truncated: true,
            },
        );
        let frame = encode_frame(&resp).unwrap();
        assert_eq!(decode_response(&frame[FRAME_HEADER_LEN..]).unwrap(), resp);
    }

    #[test]
    fn firewall_rules_have_no_field_for_ssh_or_raw_code() {
        let wrap = |rules: &str| {
            format!(
                r#"{{"version":18,"id":1,"op":{{"name":"firewall.apply","args":{{"base":0,"rules":{rules}}}}}}}"#
            )
        };
        let ok = r#"{"enabled":true,"allow":[{"transport":"udp","ports":{"first":51820,"last":51820},"from":["203.0.113.0/24"],"note":"vpn"}],"block":[{"net":"198.51.100.7","note":""}]}"#;
        let req = decode_request(wrap(ok).as_bytes()).unwrap();
        assert!(matches!(req.op, Operation::FirewallApply(_)));
        for bad in [
            ok.replace(r#""enabled":true"#, r#""enabled":true,"ssh":false"#),
            ok.replace(
                r#""enabled":true"#,
                r#""enabled":true,"raw":"flush ruleset""#,
            ),
            ok.replace(r#""udp""#, r#""udp accept; tcp""#),
            ok.replace(r#""first":51820"#, r#""first":"51820""#),
            ok.replace(r#""first":51820"#, r#""first":99999"#),
            ok.replace("203.0.113.0/24", "any"),
            ok.replace("198.51.100.7", "198.51.100.7 } accept"),
            ok.replace(r#""note":"vpn""#, r#""note":"a\nb""#),
        ] {
            assert!(decode_request(wrap(&bad).as_bytes()).is_err(), "{bad}");
        }
        let extra = br#"{"version":18,"id":1,"op":{"name":"firewall.status","args":{"all":1}}}"#;
        assert!(decode_request(extra).is_err());
    }

    #[test]
    fn firewall_answer_for_the_maximum_fits_one_frame() {
        use crate::{
            AllowRule, BlockRule, FirewallRules, IpNet, Listening, PortRange, RuleNote, Transport,
            Trial,
        };
        let net = IpNet::parse("2001:db8:1111:2222:3333:4444:5555:6660/127").unwrap();
        // Quotes double in JSON, the worst case for a printable note.
        let note = RuleNote::parse(&"\"".repeat(RuleNote::MAX_LEN)).unwrap();
        let state = FirewallState {
            revision: u64::MAX,
            rules: FirewallRules {
                enabled: true,
                allow: vec![
                    AllowRule {
                        transport: Transport::Tcp,
                        ports: PortRange {
                            first: 60_000,
                            last: 65_535
                        },
                        from: vec![net; AllowRule::MAX_FROM],
                        note: note.clone(),
                    };
                    FirewallRules::MAX_ALLOW
                ],
                block: vec![BlockRule { net, note }; FirewallRules::MAX_BLOCK],
            },
            trial: Some(Trial {
                trial: u64::MAX,
                seconds_left: u32::MAX,
            }),
            loaded: false,
            ssh_ports: vec![65_535; FirewallState::MAX_SSH_PORTS],
            listening: vec![
                Listening {
                    transport: Transport::Tcp,
                    port: 65_535
                };
                FirewallState::MAX_LISTENING
            ],
            ufw: false,
        };
        let request = Request::new(
            u64::MAX,
            Operation::FirewallApply(ApplyFirewall {
                base: u64::MAX,
                rules: state.rules.clone(),
            }),
        );
        let frame = encode_frame(&request).unwrap();
        assert_eq!(decode_request(&frame[FRAME_HEADER_LEN..]).unwrap(), request);
        let resp = Response::ok(
            u64::MAX,
            OkDetail::Firewall {
                state: Box::new(state),
            },
        );
        let frame = encode_frame(&resp).unwrap();
        assert_eq!(decode_response(&frame[FRAME_HEADER_LEN..]).unwrap(), resp);
    }

    #[test]
    fn nothing_on_the_wire_can_block_an_ssh_address() {
        let wrap = |op: &str| format!(r#"{{"version":18,"id":1,"op":{op}}}"#);
        for ok in [
            r#"{"name":"ssh_guard.status"}"#,
            r#"{"name":"ssh_guard.set","args":{"enabled":false}}"#,
            r#"{"name":"ssh_guard.release","args":{"net":"203.0.113.9"}}"#,
        ] {
            assert!(decode_request(wrap(ok).as_bytes()).is_ok(), "{ok}");
        }
        for bad in [
            r#"{"name":"ssh_guard.block","args":{"net":"203.0.113.9"}}"#,
            r#"{"name":"ssh_guard.set","args":{"enabled":true,"blocked":["203.0.113.9"]}}"#,
            r#"{"name":"ssh_guard.release","args":{"net":"203.0.113.9","block":true}}"#,
            r#"{"name":"ssh_guard.release","args":{"net":"203.0.113.9 timeout 1s"}}"#,
        ] {
            assert!(decode_request(wrap(bad).as_bytes()).is_err(), "{bad}");
        }
        let net = crate::IpNet::parse("2001:db8:1111:2222::/64").unwrap();
        let block = crate::SshBlock {
            net,
            seconds_left: u32::MAX,
        };
        let state = SshGuardState {
            enabled: true,
            watching: false,
            blocked: vec![block; SshGuardState::MAX_LISTED],
            total: u32::MAX,
        };
        let resp = Response::ok(u64::MAX, OkDetail::SshGuard { state });
        let frame = encode_frame(&resp).unwrap();
        assert_eq!(decode_response(&frame[FRAME_HEADER_LEN..]).unwrap(), resp);
    }

    #[test]
    fn ping_round_trips() {
        let req = Request::new(1, Operation::Ping);
        let json = serde_json::to_vec(&req).unwrap();
        assert_eq!(decode_request(&json).unwrap(), req);
    }

    proptest::proptest! {
        #[test]
        fn decoding_arbitrary_bytes_never_panics(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..512)) {
            let _ = decode_request(&bytes);
            let _ = decode_response(&bytes);
        }
    }
}
