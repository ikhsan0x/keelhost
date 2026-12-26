//! Socket server: bind, authenticate peers, read frames, dispatch.
//!
//! Each connection gets a thread (at most `max_connections`), but the
//! operations themselves stay serialized: every operation except a build
//! takes one lock, so Caddy and Docker changes never interleave. Builds
//! take a lock of their own, so one long build runs at a time without
//! blocking route changes or the monitor's reads. File operations in
//! volumes have a lock too: they touch neither Docker nor Caddy, so a slow
//! image pull does not hold up a download, or the other way round. A task
//! can run for an hour: it takes the main lock only to start. A backup or
//! restore of a volume can take longer still, and does the same. The firewall
//! has its own lock, so an undo never waits for an image pull. Deleting a
//! volume or old images has its own rules (see `disk`).

use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use kh_protocol::{
    AppName, ErrorCode, FRAME_HEADER_LEN, HexBytes, OkDetail, Operation, ProtocolError, Request,
    Response, RunTask, VolumeKind, WriteFile, decode_len, decode_request, encode_frame,
};

use crate::caddy::{CaddyAdmin, CaddyError};
use crate::config::Config;
use crate::context;
use crate::database::{Status, Storage};
use crate::docker::{DockerApi, DockerError};
use crate::dumps::Dumps;
use crate::files::{FileError, VolumeFiles};
use crate::firewall::{Firewall, FirewallError};
use crate::invariants;
use crate::peer::{self, PeerCred};
use crate::public_api::{self, Changed};
use crate::task::Running;
use crate::volume::{VolumeError, VolumeId, Volumes};

mod disk;
mod transfer;

#[derive(Debug)]
pub struct Server {
    config: Config,
    caddy: CaddyAdmin,
    docker: DockerApi,
    volumes: Option<Volumes>,
    firewall: Option<Firewall>,
    /// Held while any operation without a lock of its own runs.
    ops: Mutex<()>,
    /// Held while a build runs.
    builds: Mutex<()>,
    /// Held while an operation on files in a volume runs.
    files: Mutex<()>,
    /// Held while a database is dumped or a dump is read.
    dumps: Mutex<()>,
    /// Held while a volume is exported or imported.
    transfers: Mutex<()>,
    /// The app whose volume is being replaced. Nothing may use it.
    restoring: Mutex<Option<AppName>>,
    tasks: Running,
    connections: AtomicUsize,
}

impl Server {
    pub fn new(config: Config) -> Self {
        let caddy = CaddyAdmin::new(
            &config.caddy_admin_socket,
            &config.caddy_server,
            config.io_timeout,
        );
        let docker = DockerApi::new(
            &config.docker_socket,
            config.io_timeout,
            config.pull_timeout,
        );
        let volumes = config.volumes.clone().map(Volumes::new);
        let firewall = config.firewall.clone().map(Firewall::new);
        Self {
            config,
            caddy,
            docker,
            volumes,
            firewall,
            ops: Mutex::new(()),
            builds: Mutex::new(()),
            files: Mutex::new(()),
            dumps: Mutex::new(()),
            transfers: Mutex::new(()),
            restoring: Mutex::new(None),
            tasks: Running::default(),
            connections: AtomicUsize::new(0),
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Binds the socket and gives it the configured mode and group before
    /// anyone can reach it. A stale socket is replaced; any other file at
    /// that path is an error.
    ///
    /// The socket is bound inside a fresh 0700 directory next to its final
    /// path, set up there, then renamed into place. This never touches the
    /// umask: it is process-wide, and narrowing it here took the search
    /// bit off directories other threads created at the same moment.
    pub fn bind(&self) -> std::io::Result<UnixListener> {
        let path = &self.config.socket_path;
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_socket() => {}
            Ok(_) => {
                return Err(std::io::Error::new(
                    ErrorKind::AlreadyExists,
                    format!("{} exists and is not a socket", path.display()),
                ));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let parent = path.parent().ok_or_else(|| {
            std::io::Error::new(
                ErrorKind::InvalidInput,
                format!("{} has no parent directory", path.display()),
            )
        })?;
        // Short name: a socket path has a hard limit of about 107 bytes.
        static BINDS: AtomicUsize = AtomicUsize::new(0);
        let stage = parent.join(format!(
            ".bind-{}-{}",
            std::process::id(),
            BINDS.fetch_add(1, Ordering::Relaxed)
        ));
        // Left over from a crash; `remove_dir_all` does not follow a
        // symlink, and the parent belongs to root in production.
        match std::fs::remove_dir_all(&stage) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        std::fs::DirBuilder::new().mode(0o700).create(&stage)?;
        let result = (|| {
            let staged = stage.join("s");
            let listener = UnixListener::bind(&staged)?;
            if let Some(gid) = self.config.socket_gid {
                std::os::unix::fs::chown(&staged, None, Some(gid))?;
            }
            std::fs::set_permissions(
                &staged,
                std::fs::Permissions::from_mode(self.config.socket_mode),
            )?;
            // Atomic, and replaces a stale socket in the same step.
            std::fs::rename(&staged, path)?;
            Ok(listener)
        })();
        let _ = std::fs::remove_dir_all(&stage);
        result
    }

    /// Accept loop. Never returns unless accepting itself fails. Past
    /// `max_connections`, new connections are closed unanswered.
    pub fn serve(self: Arc<Self>, listener: &UnixListener) -> std::io::Result<()> {
        loop {
            let (stream, _) = listener.accept()?;
            let open = self.connections.fetch_add(1, Ordering::SeqCst);
            if open >= self.config.max_connections {
                self.connections.fetch_sub(1, Ordering::SeqCst);
                log(format_args!("too many connections; closing a new one"));
                continue;
            }
            let server = Arc::clone(&self);
            let spawned = std::thread::Builder::new()
                .name("helper-conn".into())
                .spawn(move || {
                    server.handle_connection(stream);
                    server.connections.fetch_sub(1, Ordering::SeqCst);
                });
            if let Err(e) = spawned {
                self.connections.fetch_sub(1, Ordering::SeqCst);
                log(format_args!("could not start a connection thread: {e}"));
            }
        }
    }

    /// Authenticates the peer and serves requests until EOF, an error, or
    /// the per-connection request limit.
    pub fn handle_connection(&self, mut stream: UnixStream) {
        let cred = match peer::peer_cred(&stream) {
            Ok(c) => c,
            Err(e) => {
                log(format_args!("rejected connection: SO_PEERCRED failed: {e}"));
                return;
            }
        };
        if !peer::is_allowed(&cred, &self.config.allowed_uids) {
            // No response: an unauthorized peer learns nothing about the protocol.
            log(format_args!(
                "rejected connection from uid={} pid={}: not in allowed uids",
                cred.uid, cred.pid
            ));
            return;
        }
        let timeout = Some(self.config.io_timeout);
        if stream.set_read_timeout(timeout).is_err() || stream.set_write_timeout(timeout).is_err() {
            return;
        }
        for _ in 0..self.config.max_requests_per_connection {
            let response = match read_request(&mut stream) {
                Ok(Some(req)) if transfer::is_transfer(&req.op) => {
                    return self.transfer(&cred, &req, &mut stream);
                }
                Ok(Some(req)) => self.dispatch(&cred, &req),
                Ok(None) => return,
                Err(ReadError::Io(e)) => {
                    log(format_args!("uid={} connection dropped: {e}", cred.uid));
                    return;
                }
                Err(ReadError::Protocol(e)) => {
                    let code = match e {
                        ProtocolError::UnsupportedVersion { .. } => ErrorCode::UnsupportedVersion,
                        _ => ErrorCode::Malformed,
                    };
                    log(format_args!("uid={} bad request: {e}", cred.uid));
                    // The stream may be out of sync now; answer once and close.
                    let _ = write_response(&mut stream, &Response::err(0, code, e.to_string()));
                    return;
                }
            };
            if write_response(&mut stream, &response).is_err() {
                return;
            }
        }
    }

    /// Runs one validated request. Every path through here is logged.
    pub fn dispatch(&self, cred: &PeerCred, req: &Request) -> Response {
        let lock = match req.op {
            Operation::DockerRunTask(_)
            | Operation::DockerCleanImages(_)
            | Operation::VolumeDestroy(_)
            | Operation::FirewallStatus
            | Operation::FirewallApply(_)
            | Operation::FirewallConfirm(_)
            | Operation::FirewallRevert(_)
            | Operation::SshGuardStatus
            | Operation::SshGuardSet(_)
            | Operation::SshGuardRelease(_) => None,
            Operation::DockerBuildImage(_) => Some(&self.builds),
            Operation::VolumeListDir(_)
            | Operation::VolumeReadFile(_)
            | Operation::VolumeWriteFile(_)
            | Operation::VolumeMakeDir(_)
            | Operation::VolumeRename(_)
            | Operation::VolumeRemove(_) => Some(&self.files),
            Operation::DatabaseDump(_) | Operation::DatabaseReadDump(_) => Some(&self.dumps),
            _ => Some(&self.ops),
        };
        // A poisoned lock only means an earlier request panicked; the
        // guarded state is (), so carrying on is safe.
        let guard = lock.map(|l| l.lock().unwrap_or_else(|e| e.into_inner()));
        let result = self.run(cred, &req.op);
        drop(guard);
        answer(cred, req, result)
    }

    /// Checks the invariants for `op`, then performs it.
    fn run(&self, cred: &PeerCred, op: &Operation) -> Result<OkDetail, (ErrorCode, String)> {
        let ports = &self.config.app_port_range;
        match op {
            Operation::Ping => Ok(OkDetail::Pong),
            Operation::CaddyApplyRoute(args) => {
                invariants::check_apply_route(args, self.config.allow_wildcard_hosts, ports)
                    .map_err(violation)?;
                let (route_id, change) = self.caddy.apply_route(args).map_err(caddy_err)?;
                Ok(OkDetail::RouteApplied { route_id, change })
            }
            Operation::CaddyRemoveRoute(args) => {
                invariants::check_app(&args.app).map_err(violation)?;
                let existed = self.caddy.remove_route(&args.app).map_err(caddy_err)?;
                Ok(OkDetail::RouteRemoved { existed })
            }
            Operation::CaddySetPublicApi(args) => {
                invariants::check_public_api(args).map_err(violation)?;
                Ok(
                    match public_api::set(&self.caddy, args).map_err(caddy_err)? {
                        Changed::Opened(change) => OkDetail::RouteApplied {
                            route_id: public_api::ROUTE_ID.to_owned(),
                            change,
                        },
                        Changed::Closed(existed) => OkDetail::RouteRemoved { existed },
                    },
                )
            }
            Operation::DockerPullImage(args) => {
                invariants::check_pull(&args.image).map_err(violation)?;
                let digest = self.docker.pull_image(&args.image).map_err(docker_err)?;
                Ok(OkDetail::ImagePulled { digest })
            }
            Operation::DockerEnsureNetwork(args) => {
                invariants::check_app(&args.app).map_err(violation)?;
                let (network, created) =
                    self.docker.ensure_network(&args.app).map_err(docker_err)?;
                Ok(OkDetail::NetworkReady { network, created })
            }
            Operation::DockerRunApp(args) => {
                invariants::check_run_app(args, ports).map_err(violation)?;
                let source = match args.volume {
                    Some(_) => Some(self.volume_source(&args.app, VolumeKind::App)?),
                    None => None,
                };
                let (container, container_id) = self
                    .docker
                    .run_app(args, source.as_deref())
                    .map_err(docker_err)?;
                Ok(OkDetail::AppStarted {
                    container,
                    container_id,
                })
            }
            Operation::DockerRemoveAppContainer(args) => {
                check_app_deployment(args)?;
                let existed = self
                    .docker
                    .remove_app_container(&args.app, args.deployment)
                    .map_err(docker_err)?;
                Ok(OkDetail::AppRemoved { existed })
            }
            Operation::DockerAppStatus(args) => {
                check_app_deployment(args)?;
                let (state, restart_count, oom_killed) = self
                    .docker
                    .app_status(&args.app, args.deployment)
                    .map_err(docker_err)?;
                Ok(OkDetail::AppStatus {
                    state,
                    restart_count,
                    oom_killed,
                })
            }
            Operation::DockerStopApp(args) => {
                check_app_deployment(args)?;
                let was_running = self
                    .docker
                    .stop_app(&args.app, args.deployment)
                    .map_err(docker_err)?;
                Ok(OkDetail::ContainerStopped { was_running })
            }
            Operation::DockerStartApp(args) => {
                check_app_deployment(args)?;
                let was_running = self.docker.start_app(
                    &args.app,
                    args.deployment,
                    || -> Result<_, OpError> { self.bind_source(&args.app, VolumeKind::App) },
                )?;
                Ok(OkDetail::ContainerStarted { was_running })
            }
            Operation::DockerAppLogs(args) => {
                invariants::check_read_logs(args).map_err(violation)?;
                let (lines, truncated) = self
                    .docker
                    .app_logs(&args.app, args.deployment, args.lines)
                    .map_err(docker_err)?;
                Ok(OkDetail::AppLogs { lines, truncated })
            }
            Operation::DockerRunTask(args) => {
                invariants::check_run_task(args).map_err(violation)?;
                self.run_task(args)
            }
            Operation::DockerStats => {
                invariants::check_stats();
                let (containers, truncated) = self.docker.stats().map_err(docker_err)?;
                Ok(OkDetail::ContainerStats {
                    containers,
                    truncated,
                })
            }
            Operation::DockerBuildImage(args) => {
                invariants::check_build(args).map_err(violation)?;
                // The context must belong to the peer that asked for the
                // build, not merely to some allowed uid.
                let (mut file, len) = context::open(
                    &self.config.build_dir,
                    &args.app,
                    args.build,
                    &[cred.uid],
                    self.config.max_build_context_bytes,
                )
                .map_err(|e| (ErrorCode::InvariantViolation, e.to_string()))?;
                let (image, log) = self
                    .docker
                    .build_image(args, &mut file, len, self.config.build_timeout)
                    .map_err(docker_err)?;
                Ok(OkDetail::ImageBuilt { image, log })
            }
            Operation::DockerCleanImages(args) => self.clean_images(args),
            Operation::VolumeEnsure(args) => {
                invariants::check_ensure_volume(args).map_err(violation)?;
                let (created, size_bytes) = self
                    .volumes()?
                    .ensure(&VolumeId::new(&args.app, args.kind), args.size_mib)
                    .map_err(volume_err)?;
                Ok(OkDetail::VolumeReady {
                    created,
                    size_bytes,
                })
            }
            Operation::VolumeGrow(args) => {
                invariants::check_ensure_volume(args).map_err(violation)?;
                let size_bytes = self
                    .volumes()?
                    .grow(&VolumeId::new(&args.app, args.kind), args.size_mib)
                    .map_err(volume_err)?;
                Ok(OkDetail::VolumeReady {
                    created: false,
                    size_bytes,
                })
            }
            Operation::VolumeDestroy(args) => self.destroy_volume(args),
            Operation::VolumeList => {
                invariants::check_volume_list();
                let (volumes, truncated) = self.volumes()?.list().map_err(volume_err)?;
                Ok(OkDetail::Volumes { volumes, truncated })
            }
            Operation::VolumeListDir(args) => {
                invariants::check_list_dir(args).map_err(violation)?;
                let page = self
                    .files_of(&args.app)?
                    .list(&args.path, args.offset)
                    .map_err(file_err)?;
                Ok(OkDetail::DirListed {
                    entries: page.entries,
                    next: page.next,
                    incomplete: page.incomplete,
                })
            }
            Operation::VolumeReadFile(args) => {
                invariants::check_file(&args.app, &args.path).map_err(violation)?;
                let (data, size, version) = self
                    .files_of(&args.app)?
                    .read(&args.path, args.offset)
                    .map_err(file_err)?;
                Ok(OkDetail::FileChunk {
                    data: HexBytes(data),
                    size,
                    version,
                })
            }
            Operation::VolumeWriteFile(args) => {
                invariants::check_write_file(args).map_err(violation)?;
                let (mut upload, _) = context::open_upload(
                    &self.config.upload_dir,
                    args.upload,
                    &[cred.uid],
                    WriteFile::MAX_BYTES,
                )
                .map_err(|e| (ErrorCode::InvariantViolation, e.to_string()))?;
                let version = self
                    .files_of(&args.app)?
                    .write(&args.path, &mut upload, &args.write)
                    .map_err(file_err)?;
                Ok(OkDetail::FileWritten { version })
            }
            Operation::VolumeMakeDir(args) => {
                invariants::check_file(&args.app, &args.path).map_err(violation)?;
                let files = self.files_of(&args.app)?;
                files.make_dir(&args.path).map_err(file_err)?;
                Ok(OkDetail::PathChanged)
            }
            Operation::VolumeRename(args) => {
                invariants::check_rename(args).map_err(violation)?;
                let files = self.files_of(&args.app)?;
                files.rename(&args.from, &args.to).map_err(file_err)?;
                Ok(OkDetail::PathChanged)
            }
            Operation::VolumeRemove(args) => {
                invariants::check_file(&args.app, &args.path).map_err(violation)?;
                let files = self.files_of(&args.app)?;
                files.remove(&args.path, args.recursive).map_err(file_err)?;
                Ok(OkDetail::PathChanged)
            }
            Operation::VolumeExport(_) | Operation::VolumeImport(_) => Err((
                ErrorCode::Internal,
                "this operation needs a connection".into(),
            )),
            Operation::DatabaseRun(args) => {
                invariants::check_run_database(args).map_err(violation)?;
                let source = self.volume_source(&args.app, VolumeKind::Database)?;
                let id = VolumeId::new(&args.app, VolumeKind::Database);
                let storage = Storage {
                    source: &source,
                    size_mib: self.volumes()?.size(&id).map_err(volume_err)? >> 20,
                };
                let (container, container_id) = self
                    .docker
                    .run_database(args, storage)
                    .map_err(docker_err)?;
                Ok(OkDetail::AppStarted {
                    container,
                    container_id,
                })
            }
            Operation::DatabaseStatus(args) => {
                invariants::check_app(&args.app).map_err(violation)?;
                let s = self.docker.database_status(&args.app).map_err(docker_err)?;
                Ok(server_status(s))
            }
            Operation::DatabaseRemove(args) => {
                invariants::check_app(&args.app).map_err(violation)?;
                let existed = self.docker.remove_database(&args.app).map_err(docker_err)?;
                self.dumps()?.remove(&args.app).map_err(file_err)?;
                Ok(OkDetail::AppRemoved { existed })
            }
            Operation::DatabaseDump(args) => {
                invariants::check_app(&args.app).map_err(violation)?;
                let size = self.dumps()?.write(&args.app, |out| {
                    self.docker
                        .dump_database(&args.app, out)
                        .map_err(docker_err)
                })?;
                Ok(OkDetail::DatabaseDumped { size })
            }
            Operation::DatabaseReadDump(args) => {
                invariants::check_read_dump(args).map_err(violation)?;
                let (data, size, version) = self
                    .dumps()?
                    .read(&args.app, args.offset)
                    .map_err(file_err)?;
                Ok(OkDetail::FileChunk {
                    data: HexBytes(data),
                    size,
                    version,
                })
            }
            Operation::FirewallStatus => {
                invariants::check_firewall_status();
                firewall_answer(self.firewall()?.status())
            }
            Operation::FirewallApply(args) => {
                invariants::check_firewall(&args.rules, ports).map_err(violation)?;
                firewall_answer(self.firewall()?.apply(args))
            }
            Operation::FirewallConfirm(args) => {
                firewall_answer(self.firewall()?.confirm(args.trial))
            }
            Operation::FirewallRevert(args) => firewall_answer(self.firewall()?.revert(args.trial)),
            Operation::SshGuardStatus => {
                invariants::check_ssh_guard();
                guard_answer(self.firewall()?.guard.status())
            }
            Operation::SshGuardSet(args) => {
                invariants::check_ssh_guard();
                guard_answer(self.firewall()?.guard.set(args.enabled))
            }
            Operation::SshGuardRelease(args) => {
                invariants::check_ssh_release(&args.net).map_err(violation)?;
                guard_answer(self.firewall()?.guard.release(args.net))
            }
            Operation::CacheRun(args) => {
                invariants::check_run_cache(args).map_err(violation)?;
                let (container, container_id) = self.docker.run_cache(args).map_err(docker_err)?;
                Ok(OkDetail::AppStarted {
                    container,
                    container_id,
                })
            }
            Operation::CacheStatus(args) => {
                invariants::check_app(&args.app).map_err(violation)?;
                let s = self.docker.cache_status(&args.app).map_err(docker_err)?;
                Ok(server_status(s))
            }
            Operation::CacheRemove(args) => {
                invariants::check_app(&args.app).map_err(violation)?;
                let existed = self.docker.remove_cache(&args.app).map_err(docker_err)?;
                Ok(OkDetail::AppRemoved { existed })
            }
        }
    }

    /// The host directory of one of the app's volumes. It is derived from
    /// the app name, and only exists while that volume's own image is
    /// mounted. Nobody gets it while a backup is put back.
    fn bind_source(&self, app: &AppName, kind: VolumeKind) -> Result<PathBuf, OpError> {
        let restoring = self.restoring.lock().unwrap_or_else(|e| e.into_inner());
        if kind == VolumeKind::App && restoring.as_ref() == Some(app) {
            return Err((
                ErrorCode::Conflict,
                format!("the volume of {} is being restored", app.as_str()),
            ));
        }
        let id = VolumeId::new(app, kind);
        self.volumes()?.bind_source(&id).map_err(volume_err)
    }

    fn volume_source(&self, app: &AppName, kind: VolumeKind) -> Result<String, OpError> {
        let path = self.bind_source(app, kind)?;
        path.into_os_string()
            .into_string()
            .map_err(|_| (ErrorCode::Internal, "volume path is not UTF-8".into()))
    }

    /// Runs a task to its end. Only starting it changes anything other
    /// operations could trip over, so only that part holds the lock.
    fn run_task(&self, args: &RunTask) -> Result<OkDetail, OpError> {
        let name = invariants::task_name(&args.app, args.schedule);
        let slot = {
            let _ops = self.ops.lock().unwrap_or_else(|e| e.into_inner());
            // Before the claim: a leftover of this very schedule must go,
            // and one that is still being waited for is claimed already.
            self.sweep_tasks();
            let slot = self.tasks.claim(&name).map_err(docker_err)?;
            let source = match args.volume {
                Some(_) => Some(self.volume_source(&args.app, VolumeKind::App)?),
                None => None,
            };
            self.docker
                .start_task(&slot, args, source.as_deref())
                .map_err(docker_err)?;
            slot
        };
        let timeout = std::time::Duration::from_secs(u64::from(args.timeout_secs));
        let end = self
            .docker
            .finish_task(&slot, timeout)
            .map_err(docker_err)?;
        Ok(OkDetail::TaskFinished {
            exit_code: end.exit_code,
            timed_out: end.timed_out,
            oom_killed: end.oom_killed,
            lines: end.lines,
            truncated: end.truncated,
        })
    }

    /// Removes task containers an earlier helper process left behind.
    /// Called at startup and before each task.
    pub fn sweep_tasks(&self) {
        match self.docker.sweep_tasks(&self.tasks) {
            Ok(0) => {}
            Ok(n) => log(format_args!("removed {n} leftover task container(s)")),
            Err(e) => log(format_args!("looking for leftover tasks: {e}")),
        }
    }

    /// Lets containers go on that an earlier helper process paused and
    /// never resumed. Called at startup.
    pub fn resume_paused(&self) {
        match self.docker.resume_leftovers() {
            Ok(0) => {}
            Ok(n) => log(format_args!("resumed {n} container(s) left paused")),
            Err(e) => log(format_args!("looking for paused containers: {e}")),
        }
    }

    /// The app's own files; fails unless its volume is mounted right now.
    fn files_of(&self, app: &AppName) -> Result<VolumeFiles, OpError> {
        // Never the database's: its files are not the app's to edit.
        let data = self.bind_source(app, VolumeKind::App)?;
        VolumeFiles::open(&data).map_err(file_err)
    }

    fn dumps(&self) -> Result<Dumps<'_>, OpError> {
        Ok(Dumps::new(self.volumes()?.config()))
    }

    fn firewall(&self) -> Result<&Firewall, OpError> {
        self.firewall
            .as_ref()
            .ok_or_else(|| firewall_err(FirewallError::Disabled))
    }

    /// Loads the saved firewall rules if they are not loaded, undoes trials
    /// nobody confirms and follows sshd to another port. Returns only when
    /// the helper has no firewall.
    pub fn watch_firewall(&self) {
        if let Some(firewall) = &self.firewall {
            firewall.watch();
        }
    }

    /// Blocks addresses that keep failing to log in over SSH. Returns only
    /// when the helper has no firewall.
    pub fn watch_ssh(&self) {
        if let Some(firewall) = &self.firewall {
            firewall.guard.watch();
        }
    }

    fn volumes(&self) -> Result<&Volumes, OpError> {
        self.volumes
            .as_ref()
            .ok_or_else(|| volume_err(VolumeError::Disabled))
    }
}

type OpError = (ErrorCode, String);

fn server_status(s: Status) -> OkDetail {
    OkDetail::DatabaseStatus {
        state: s.state,
        ready: s.ready,
        oom_killed: s.oom_killed,
        lines: s.lines,
    }
}

/// Turns the result of an operation into its answer and logs it.
fn answer(cred: &PeerCred, req: &Request, result: Result<OkDetail, OpError>) -> Response {
    let (resp, word) = match result {
        Ok(detail) => (Response::ok(req.id, detail), "ok".to_owned()),
        Err((code, message)) => (Response::err(req.id, code, message), format!("{code:?}")),
    };
    log(format_args!(
        "uid={} pid={} id={} op={} result={word}",
        cred.uid,
        cred.pid,
        req.id,
        req.op.name()
    ));
    resp
}

fn violation(v: invariants::Violation) -> OpError {
    (ErrorCode::InvariantViolation, v.to_string())
}

fn check_app_deployment(args: &kh_protocol::AppDeployment) -> Result<(), OpError> {
    invariants::check_app(&args.app).map_err(violation)?;
    invariants::check_deployment(args.deployment).map_err(violation)
}

fn caddy_err(e: CaddyError) -> OpError {
    match e {
        CaddyError::HostConflict { .. } => (ErrorCode::Conflict, e.to_string()),
        _ => (ErrorCode::Upstream, e.to_string()),
    }
}

fn volume_err(e: VolumeError) -> OpError {
    let code = match e {
        VolumeError::Disabled
        | VolumeError::TooSmall { .. }
        | VolumeError::NotGrown { .. }
        | VolumeError::InUse(_)
        | VolumeError::NoSpace { .. } => ErrorCode::Conflict,
        VolumeError::Missing(_) => ErrorCode::NotFound,
        VolumeError::NotMounted(_) | VolumeError::Service(_) | VolumeError::Mkfs(_) => {
            ErrorCode::Upstream
        }
        VolumeError::Unsafe(_) | VolumeError::Io(_) => ErrorCode::Internal,
    };
    (code, e.to_string())
}

fn firewall_answer(
    result: Result<kh_protocol::FirewallState, FirewallError>,
) -> Result<OkDetail, OpError> {
    let state = Box::new(result.map_err(firewall_err)?);
    Ok(OkDetail::Firewall { state })
}

fn guard_answer(
    result: Result<kh_protocol::SshGuardState, FirewallError>,
) -> Result<OkDetail, OpError> {
    let state = result.map_err(firewall_err)?;
    Ok(OkDetail::SshGuard { state })
}

fn firewall_err(e: FirewallError) -> OpError {
    let code = match e {
        FirewallError::Disabled | FirewallError::Conflict(_) | FirewallError::NoSshPort => {
            ErrorCode::Conflict
        }
        FirewallError::Nft(_) => ErrorCode::Upstream,
        FirewallError::Io(_) => ErrorCode::Internal,
    };
    (code, e.to_string())
}

fn file_err(e: FileError) -> OpError {
    let code = match e {
        FileError::NotFound => ErrorCode::NotFound,
        FileError::Refused(_) => ErrorCode::Conflict,
        FileError::Io(_) => ErrorCode::Internal,
    };
    (code, e.to_string())
}

impl From<VolumeError> for OpError {
    fn from(e: VolumeError) -> Self {
        volume_err(e)
    }
}

impl From<DockerError> for OpError {
    fn from(e: DockerError) -> Self {
        docker_err(e)
    }
}

fn docker_err(e: DockerError) -> OpError {
    match e {
        DockerError::Conflict(_) | DockerError::NotManaged(_) => {
            (ErrorCode::Conflict, e.to_string())
        }
        _ => (ErrorCode::Upstream, e.to_string()),
    }
}

#[derive(Debug)]
enum ReadError {
    Io(std::io::Error),
    Protocol(ProtocolError),
}

/// Reads one frame. `Ok(None)` means the peer closed cleanly between frames.
fn read_request(stream: &mut UnixStream) -> Result<Option<Request>, ReadError> {
    let mut header = [0u8; FRAME_HEADER_LEN];
    match stream.read_exact(&mut header) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(ReadError::Io(e)),
    }
    let len = decode_len(header).map_err(ReadError::Protocol)?;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).map_err(ReadError::Io)?;
    decode_request(&body).map(Some).map_err(ReadError::Protocol)
}

fn write_response(stream: &mut UnixStream, resp: &Response) -> std::io::Result<()> {
    let frame = encode_frame(resp).map_err(std::io::Error::other)?;
    stream.write_all(&frame)?;
    stream.flush()
}

/// Logs to stderr; systemd/journald adds timestamps and the unit name.
fn log(args: std::fmt::Arguments<'_>) {
    eprintln!("keelhost-helper: {args}");
}
