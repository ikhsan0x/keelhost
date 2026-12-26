//! The real restic runner: fixed arguments, a cleared environment, and
//! network access only through [`PinnedProxy`].

use std::ffi::OsString;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use kh_protocol::MAX_CHUNK_LEN;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::{Receiver, Sender};

use super::proxy::PinnedProxy;
use super::{
    BackupError, BoxFuture, Repo, ResticCommand, ResticRunner, SNAPSHOT_HOST, SNAPSHOT_TAG,
    VOLUME_TAG, volume_file,
};
use crate::volumes::Piece;

#[derive(Debug, Clone)]
pub struct ResticConfig {
    /// The `restic` binary.
    pub restic: PathBuf,
    /// restic's cache (encrypted repository metadata only).
    pub cache_dir: PathBuf,
    /// Limit for quick commands (`init`, `snapshots`, `cat config`).
    pub timeout: Duration,
    /// Limit for `backup`, `forget --prune` and `restore`.
    pub long_timeout: Duration,
    /// Limit for one volume, which can be far larger than the panel.
    pub volume_timeout: Duration,
    /// Extra CA certificate for the endpoint. Tests only: production
    /// endpoints use the system's trust store.
    pub ca_file: Option<PathBuf>,
    /// Lets the endpoint resolve to a private address. Tests only.
    pub allow_private_endpoint: bool,
}

impl Default for ResticConfig {
    fn default() -> Self {
        Self {
            restic: PathBuf::from("/usr/bin/restic"),
            cache_dir: PathBuf::from("/var/lib/keelhost/restic-cache"),
            timeout: Duration::from_secs(120),
            long_timeout: Duration::from_secs(60 * 60),
            volume_timeout: Duration::from_secs(12 * 60 * 60),
            ca_file: None,
            allow_private_endpoint: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Restic {
    pub config: ResticConfig,
}

/// The command-line arguments for one restic command. Every value comes
/// from a validated type; paths are ones the panel created.
pub fn args(config: &ResticConfig, repo: &Repo, cmd: &ResticCommand) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec![
        "--repo".into(),
        repo.target.repository().into(),
        "--cache-dir".into(),
        config.cache_dir.clone().into(),
    ];
    if let Some(ca) = &config.ca_file {
        a.push("--cacert".into());
        a.push(ca.clone().into());
    }
    let host_tag = |tag: &str| -> Vec<OsString> {
        vec![
            "--host".into(),
            SNAPSHOT_HOST.into(),
            "--tag".into(),
            tag.into(),
        ]
    };
    match cmd {
        ResticCommand::Init => a.push("init".into()),
        ResticCommand::CheckAccess => {
            a.push("cat".into());
            a.push("config".into());
        }
        ResticCommand::Backup { dir } => {
            a.extend(["backup".into(), "--json".into(), "--one-file-system".into()]);
            a.extend(host_tag(SNAPSHOT_TAG));
            a.push("--".into());
            a.push(dir.clone().into());
        }
        ResticCommand::SaveVolume { app } => {
            a.extend(["backup".into(), "--json".into(), "--stdin".into()]);
            a.extend(["--stdin-filename".into(), volume_file(app).into()]);
            a.extend(host_tag(VOLUME_TAG));
        }
        ResticCommand::LoadVolume { snapshot, app } => {
            a.extend(["dump".into(), snapshot.as_str().into()]);
            a.push(format!("/{}", volume_file(app)).into());
        }
        ResticCommand::Snapshots => {
            a.extend(["snapshots".into(), "--json".into()]);
            a.extend(host_tag(SNAPSHOT_TAG));
        }
        ResticCommand::VolumeSnapshots => {
            a.extend(["snapshots".into(), "--json".into()]);
            a.extend(host_tag(VOLUME_TAG));
        }
        // Only locks whose process is gone.
        ResticCommand::Unlock => a.push("unlock".into()),
        ResticCommand::Forget(r) => {
            a.push("forget".into());
            // Snapshots with either tag. restic counts per path, so the
            // panel and each volume keep their own.
            a.extend(host_tag(SNAPSHOT_TAG));
            a.extend(["--tag".into(), VOLUME_TAG.into()]);
            for (flag, n) in [
                ("--keep-daily", r.daily),
                ("--keep-weekly", r.weekly),
                ("--keep-monthly", r.monthly),
            ] {
                if n > 0 {
                    a.push(flag.into());
                    a.push(n.to_string().into());
                }
            }
            a.push("--prune".into());
        }
        ResticCommand::Restore { snapshot, target } => {
            a.extend(["restore".into(), snapshot.as_str().into()]);
            a.push("--target".into());
            a.push(target.clone().into());
        }
    }
    a
}

/// Picks the address to pin: every answer must be public, unless the
/// test-only switch says otherwise.
pub(crate) fn pick_address(
    host: &str,
    addrs: &[SocketAddr],
    allow_private: bool,
) -> Result<IpAddr, BackupError> {
    let first = addrs
        .first()
        .ok_or_else(|| BackupError::Unreachable(format!("{host} has no addresses")))?;
    if !allow_private && let Some(bad) = addrs.iter().find(|a| !kh_core::net::is_public(a.ip())) {
        return Err(BackupError::Invalid(format!(
            "{host} resolves to a private or reserved address ({}); backups only go to public endpoints",
            bad.ip()
        )));
    }
    Ok(first.ip())
}

/// The last lines of restic's error output, which say what went wrong.
fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(6);
    lines[start..].join("\n")
}

/// Sorts restic's failures into the cases the panel treats differently.
pub(crate) fn classify(stderr: &str) -> BackupError {
    let t = tail(stderr);
    if stderr.contains("wrong password") {
        BackupError::WrongPassword
    } else if stderr.contains("config file already exists")
        || stderr.contains("repository master key and config already initialized")
    {
        BackupError::RepositoryExists
    } else if stderr.contains("Is there a repository at the following location?")
        || stderr.contains("repository does not exist")
    {
        BackupError::NoRepository
    } else {
        BackupError::Restic(t)
    }
}

impl Restic {
    pub fn new(config: ResticConfig) -> Self {
        Self { config }
    }

    async fn resolve(&self, repo: &Repo) -> Result<IpAddr, BackupError> {
        let (host, port) = (repo.target.host(), repo.target.port());
        let lookup = tokio::net::lookup_host((host, port));
        let addrs: Vec<SocketAddr> = tokio::time::timeout(Duration::from_secs(15), lookup)
            .await
            .map_err(|_| BackupError::Unreachable(format!("resolving {host} timed out")))?
            .map_err(|e| BackupError::Unreachable(format!("could not resolve {host}: {e}")))?
            .collect();
        pick_address(host, &addrs, self.config.allow_private_endpoint)
    }

    /// restic with the one way out to the network that it has. The proxy
    /// must live as long as restic does.
    async fn command(
        &self,
        repo: &Repo,
        cmd: &ResticCommand,
    ) -> Result<(Command, PinnedProxy), BackupError> {
        let ip = self.resolve(repo).await?;
        let proxy = PinnedProxy::start(repo.target.host(), repo.target.port(), ip)
            .await
            .map_err(io)?;
        std::fs::create_dir_all(&self.config.cache_dir).map_err(io)?;
        let mut command = Command::new(&self.config.restic);
        command
            .args(args(&self.config, repo, cmd))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.config.cache_dir)
            .env("LC_ALL", "C")
            .env("HTTPS_PROXY", proxy.url())
            .env("https_proxy", proxy.url())
            .env("RESTIC_PASSWORD", repo.password.as_str())
            .env("AWS_ACCESS_KEY_ID", repo.target.access_key_id())
            .env("AWS_SECRET_ACCESS_KEY", repo.secret_access_key.as_str());
        if let Some(region) = repo.target.region() {
            command.env("AWS_DEFAULT_REGION", region);
        }
        Ok((command, proxy))
    }

    async fn exec(&self, repo: &Repo, cmd: &ResticCommand) -> Result<String, BackupError> {
        let limit = match cmd {
            ResticCommand::Backup { .. }
            | ResticCommand::Forget(_)
            | ResticCommand::Restore { .. } => self.config.long_timeout,
            _ => self.config.timeout,
        };
        let (command, _proxy) = self.command(repo, cmd).await?;
        within(limit, async {
            output(&mut spawn(command, Stdio::null())?).await
        })
        .await
    }

    async fn exec_feed(
        &self,
        repo: &Repo,
        cmd: &ResticCommand,
        input: Receiver<Piece>,
    ) -> Result<String, BackupError> {
        let (command, _proxy) = self.command(repo, cmd).await?;
        within(self.config.volume_timeout, feed(command, input)).await
    }

    async fn exec_pour(
        &self,
        repo: &Repo,
        cmd: &ResticCommand,
        out: Sender<Piece>,
    ) -> Result<(), BackupError> {
        let (command, _proxy) = self.command(repo, cmd).await?;
        within(self.config.volume_timeout, pour(command, out)).await
    }
}

async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, BackupError>>,
) -> Result<T, BackupError> {
    tokio::time::timeout(limit, work)
        .await
        .map_err(|_| BackupError::Timeout(limit))?
}

/// The process is killed when the returned value is dropped.
fn spawn(mut command: Command, stdin: Stdio) -> Result<Child, BackupError> {
    command
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command.spawn().map_err(|e| {
        let program = command.as_std().get_program();
        if e.kind() == std::io::ErrorKind::NotFound {
            BackupError::Restic(format!("restic is not installed at {}", program.display()))
        } else {
            BackupError::Io(format!("cannot run restic: {e}"))
        }
    })
}

/// Runs restic with `input` as its standard input.
async fn feed(command: Command, mut input: Receiver<Piece>) -> Result<String, BackupError> {
    // restic takes the end of its input for the end of the volume. So
    // unless all of it came through, restic is killed first and its input
    // closed after that, also when this is dropped half way: `child` is
    // declared later, so it goes first.
    let mut stdin: Option<ChildStdin>;
    let mut child = spawn(command, Stdio::piped())?;
    stdin = child.stdin.take();
    let mut ended = Box::pin(output(&mut child));
    let fed = tokio::select! {
        fed = write_pieces(&mut stdin, &mut input) => fed,
        early = &mut ended => return early.and(Err(stopped_early())),
    };
    match fed {
        Fed::All => ended.await,
        Fed::Refused => ended.await.and(Err(stopped_early())),
        Fed::BrokeOff => Err(BackupError::Interrupted),
    }
}

fn stopped_early() -> BackupError {
    BackupError::Restic("restic stopped before it had read everything".into())
}

/// Runs restic and sends its standard output to `out`.
async fn pour(command: Command, out: Sender<Piece>) -> Result<(), BackupError> {
    let mut child = spawn(command, Stdio::null())?;
    let (stdout, mut stderr) = (child.stdout.take(), child.stderr.take());
    let mut err = Vec::new();
    // Does not wait for restic once nobody wants its output any more.
    tokio::try_join!(read_pieces(stdout, &out), async {
        collect(&mut stderr, &mut err).await;
        Ok(())
    })?;
    check(child.wait().await.map_err(io)?, &err)?;
    let sent = out.send(Piece::End).await;
    sent.map_err(|_| BackupError::Interrupted)
}

fn io(e: std::io::Error) -> BackupError {
    BackupError::Io(e.to_string())
}

async fn collect(from: &mut Option<impl AsyncRead + Unpin>, into: &mut Vec<u8>) {
    if let Some(s) = from {
        let _ = s.read_to_end(into).await;
    }
}

fn check(status: ExitStatus, err: &[u8]) -> Result<(), BackupError> {
    if status.success() {
        Ok(())
    } else {
        Err(classify(&String::from_utf8_lossy(err)))
    }
}

/// What restic printed, once it ended well.
async fn output(child: &mut Child) -> Result<String, BackupError> {
    let (mut stdout, mut stderr) = (child.stdout.take(), child.stderr.take());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    tokio::join!(
        collect(&mut stdout, &mut out),
        collect(&mut stderr, &mut err)
    );
    check(child.wait().await.map_err(io)?, &err)?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

enum Fed {
    All,
    /// restic closed its input. How it ended says why.
    Refused,
    /// The input ended without [`Piece::End`].
    BrokeOff,
}

/// Closes `to` only after [`Piece::End`].
async fn write_pieces(to: &mut Option<ChildStdin>, input: &mut Receiver<Piece>) -> Fed {
    while let Some(piece) = input.recv().await {
        match (piece, to.as_mut()) {
            (Piece::Data(data), Some(stdin)) => {
                if stdin.write_all(&data).await.is_err() {
                    return Fed::Refused;
                }
            }
            (Piece::Data(_), None) => return Fed::Refused,
            (Piece::End, _) => {
                *to = None;
                return Fed::All;
            }
        }
    }
    Fed::BrokeOff
}

async fn read_pieces(from: Option<ChildStdout>, out: &Sender<Piece>) -> Result<(), BackupError> {
    let Some(mut from) = from else {
        return Ok(());
    };
    loop {
        let mut data = vec![0u8; MAX_CHUNK_LEN];
        let n = from.read(&mut data).await.map_err(io)?;
        if n == 0 {
            return Ok(());
        }
        data.truncate(n);
        let sent = out.send(Piece::Data(data)).await;
        sent.map_err(|_| BackupError::Interrupted)?;
    }
}

impl ResticRunner for Restic {
    fn run<'a>(
        &'a self,
        repo: &'a Repo,
        cmd: &'a ResticCommand,
    ) -> BoxFuture<'a, Result<String, BackupError>> {
        Box::pin(self.exec(repo, cmd))
    }

    fn feed<'a>(
        &'a self,
        repo: &'a Repo,
        cmd: &'a ResticCommand,
        input: Receiver<Piece>,
    ) -> BoxFuture<'a, Result<String, BackupError>> {
        Box::pin(self.exec_feed(repo, cmd, input))
    }

    fn pour<'a>(
        &'a self,
        repo: &'a Repo,
        cmd: &'a ResticCommand,
        out: Sender<Piece>,
    ) -> BoxFuture<'a, Result<(), BackupError>> {
        Box::pin(self.exec_pour(repo, cmd, out))
    }
}

#[cfg(test)]
mod tests;
