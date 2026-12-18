//! The real restic runner: fixed arguments, a cleared environment, and
//! network access only through [`PinnedProxy`].

use std::ffi::OsString;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;

use super::proxy::PinnedProxy;
use super::{
    BackupError, BoxFuture, Repo, ResticCommand, ResticRunner, SNAPSHOT_HOST, SNAPSHOT_TAG,
};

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
    let host_tag = || -> Vec<OsString> {
        vec![
            "--host".into(),
            SNAPSHOT_HOST.into(),
            "--tag".into(),
            SNAPSHOT_TAG.into(),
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
            a.extend(host_tag());
            a.push("--".into());
            a.push(dir.clone().into());
        }
        ResticCommand::Snapshots => {
            a.extend(["snapshots".into(), "--json".into()]);
            a.extend(host_tag());
        }
        ResticCommand::Forget(r) => {
            a.push("forget".into());
            a.extend(host_tag());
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

    async fn exec(&self, repo: &Repo, cmd: &ResticCommand) -> Result<String, BackupError> {
        let io = |e: std::io::Error| BackupError::Io(e.to_string());
        let ip = self.resolve(repo).await?;
        let proxy = PinnedProxy::start(repo.target.host(), repo.target.port(), ip)
            .await
            .map_err(io)?;
        std::fs::create_dir_all(&self.config.cache_dir).map_err(io)?;
        let mut command = tokio::process::Command::new(&self.config.restic);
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
            .env("AWS_SECRET_ACCESS_KEY", repo.secret_access_key.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(region) = repo.target.region() {
            command.env("AWS_DEFAULT_REGION", region);
        }
        let mut child = command.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                BackupError::Restic(format!(
                    "restic is not installed at {}",
                    self.config.restic.display()
                ))
            } else {
                BackupError::Io(format!("cannot run restic: {e}"))
            }
        })?;
        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        let run = async {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let read_out = async {
                if let Some(s) = stdout.as_mut() {
                    let _ = s.take(8 * 1024 * 1024).read_to_end(&mut out).await;
                }
            };
            let read_err = async {
                if let Some(s) = stderr.as_mut() {
                    let _ = s.take(256 * 1024).read_to_end(&mut err).await;
                }
            };
            tokio::join!(read_out, read_err);
            let status = child.wait().await;
            (status, out, err)
        };
        let limit = match cmd {
            ResticCommand::Backup { .. }
            | ResticCommand::Forget(_)
            | ResticCommand::Restore { .. } => self.config.long_timeout,
            _ => self.config.timeout,
        };
        let (status, out, err) = tokio::time::timeout(limit, run)
            .await
            .map_err(|_| BackupError::Timeout(limit))?;
        drop(proxy);
        let status = status.map_err(io)?;
        if !status.success() {
            return Err(classify(&String::from_utf8_lossy(&err)));
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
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
}
