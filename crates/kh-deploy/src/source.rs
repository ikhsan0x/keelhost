//! Turning a Git source into a build context.
//!
//! The panel, not the root helper, clones the repository: it runs as an
//! unprivileged user and a hostile repository can do no more than the
//! panel itself could. The clone is locked down:
//!
//! - `https://` only, to a host whose every address is public; the
//!   connection is pinned to the address that was checked, so a second
//!   DNS answer cannot point it somewhere else;
//! - no redirects, no other protocols, no submodules, no LFS, no tags,
//!   and no system or user Git configuration;
//! - no credentials but the app's own token for this host ([`access`]);
//! - a shallow clone of one branch with a time limit.
//!
//! The checkout is then packed into a tar ([`tarball`]) under the build
//! directory, where the helper picks it up. For a Dockerfile build the
//! Dockerfile is checked first ([`lint`]); a static site gets a generated
//! Dockerfile that serves its files.

pub mod access;
pub mod lint;
pub mod tarball;

use std::ffi::OsString;
use std::future::Future;
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use kh_core::source::GitUrl;
use thiserror::Error;
use tokio::io::AsyncReadExt;

pub use access::RepoAccess;
pub use tarball::Packed;

/// How long a Git host may take to name a branch's commit.
const LS_REMOTE_TIMEOUT: Duration = Duration::from_secs(60);

/// Where a static site's generated Dockerfile sits in the context.
pub const STATIC_DOCKERFILE: &str = ".keelhost.Dockerfile";

/// The Dockerfile for a static site: Caddy's file server on port 8080, as
/// an unprivileged listener in a read-only container (`/tmp` is the only
/// writable place, so Caddy keeps its state there).
pub fn static_site_dockerfile(base_image: &str) -> String {
    format!(
        "FROM {base_image}\n\
         COPY . /srv\n\
         ENV XDG_CONFIG_HOME=/tmp XDG_DATA_HOME=/tmp\n\
         EXPOSE {port}\n\
         CMD [\"caddy\", \"file-server\", \"--root\", \"/srv\", \"--listen\", \":{port}\"]\n",
        port = kh_core::Source::STATIC_SITE_PORT,
    )
}

/// Keeps the generated files out of what the site serves.
const STATIC_DOCKERIGNORE: &str = ".keelhost.Dockerfile\n.dockerignore\n";

/// What a build needs from the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextKind {
    /// Build with the repository's own Dockerfile at this path.
    Dockerfile(String),
    /// Serve the repository's files.
    StaticSite,
}

#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub url: GitUrl,
    pub branch: String,
    /// The token for a private repository.
    pub access: Option<RepoAccess>,
    pub kind: ContextKind,
    /// The tar to write; its parent directory is created if missing.
    pub dest: PathBuf,
}

/// A packed source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// The commit that was built.
    pub commit: String,
    /// The Dockerfile's path inside the context.
    pub dockerfile: String,
    pub packed: Packed,
}

#[derive(Debug, Error)]
pub enum FetchError {
    #[error("could not resolve {host}: {reason}")]
    Resolve { host: String, reason: String },
    #[error(
        "{host} resolves to a private or reserved address ({ip}); only public hosts can be cloned"
    )]
    NotPublic { host: String, ip: IpAddr },
    /// The host asked for a sign-in, refused the token or hides the
    /// repository. Hosts answer the same for a repository that is not there.
    #[error("{}", refusal(host, *with_token))]
    Access { host: String, with_token: bool },
    /// Redirects are not followed: they could lead to an address that was
    /// not checked, and would take the token along.
    #[error(
        "{host} redirects this URL, which is not followed; use the exact clone URL \
         (GitLab's ends in .git)"
    )]
    Redirect { host: String },
    #[error("git failed: {0}")]
    Git(String),
    #[error("git took longer than {0:?}")]
    Timeout(Duration),
    /// Something about the repository's content, such as its Dockerfile.
    #[error("{0}")]
    Source(String),
    #[error("could not write the build context: {0}")]
    Io(String),
}

fn refusal(host: &str, with_token: bool) -> String {
    if with_token {
        format!(
            "{host} did not accept the access token for this repository; it may have expired, \
             or it may not cover this repository"
        )
    } else {
        format!(
            "{host} did not let Keelhost read the repository; check the URL, or save an access \
             token if the repository is private"
        )
    }
}

impl FetchError {
    /// Worth retrying: DNS or the Git host may be back later. Content
    /// problems and policy refusals are not.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            FetchError::Resolve { .. } | FetchError::Git(_) | FetchError::Timeout(_)
        )
    }
}

/// Anything that can produce a build context. [`GitFetcher`] clones for
/// real; tests use an in-memory fake.
pub trait Fetcher: Send + Sync + 'static {
    fn fetch(&self, req: FetchRequest) -> impl Future<Output = Result<Fetched, FetchError>> + Send;

    /// The commit `branch` points to right now.
    fn latest_commit(
        &self,
        url: &GitUrl,
        branch: &str,
        access: Option<&RepoAccess>,
    ) -> impl Future<Output = Result<String, FetchError>> + Send;
}

#[derive(Debug, Clone)]
pub struct GitConfig {
    /// The `git` binary.
    pub git: PathBuf,
    /// Scratch space for checkouts; emptied after each fetch.
    pub work_dir: PathBuf,
    pub clone_timeout: Duration,
    pub limits: tarball::Limits,
    /// Base image of generated static-site Dockerfiles.
    pub static_base_image: String,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            git: PathBuf::from("/usr/bin/git"),
            work_dir: PathBuf::from("/var/lib/keelhost/checkouts"),
            clone_timeout: Duration::from_secs(300),
            limits: tarball::Limits {
                max_bytes: 512 * 1024 * 1024,
                max_files: 100_000,
            },
            static_base_image: "docker.io/library/caddy:2-alpine".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct GitFetcher {
    pub config: GitConfig,
}

/// Picks the address to connect to. Every answer must be public: a name
/// that resolves to a mix is refused outright rather than trusted for its
/// public half.
pub fn pick_address(host: &str, addrs: &[SocketAddr]) -> Result<IpAddr, FetchError> {
    let first = addrs.first().ok_or_else(|| FetchError::Resolve {
        host: host.to_owned(),
        reason: "no addresses".into(),
    })?;
    if let Some(bad) = addrs.iter().find(|a| !kh_core::net::is_public(a.ip())) {
        return Err(FetchError::NotPublic {
            host: host.to_owned(),
            ip: bad.ip(),
        });
    }
    Ok(first.ip())
}

/// The locked configuration, with HTTPS allowed to the checked address.
fn pinned_config(url: &GitUrl, ip: IpAddr) -> Vec<OsString> {
    let ip = match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    };
    locked_config()
        .into_iter()
        .chain([
            "-c".to_owned(),
            "protocol.https.allow=always".to_owned(),
            "-c".to_owned(),
            format!("http.curloptResolve={}:{}:{ip}", url.host(), url.port()),
        ])
        .map(OsString::from)
        .collect()
}

/// The `git` arguments that ask for one branch's commit. Nothing is
/// downloaded but the list of matching names.
pub fn ls_remote_args(url: &GitUrl, ip: IpAddr, branch: &str) -> Vec<OsString> {
    let mut args = pinned_config(url, ip);
    let branch = format!("refs/heads/{branch}");
    args.extend(["ls-remote", "--", url.as_str(), &branch].map(OsString::from));
    args
}

/// Finds the branch in `ls-remote` output. Git matches names by their
/// end, so `x/refs/heads/main` could be listed for `main` as well.
pub fn parse_ls_remote(out: &str, branch: &str) -> Result<String, FetchError> {
    let commit = out
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .find(|(_, name)| name.strip_prefix("refs/heads/") == Some(branch))
        .map(|(commit, _)| commit)
        .ok_or_else(|| FetchError::Source(format!("the repository has no branch {branch}")))?;
    check_commit(commit)
}

/// A full commit id, SHA-1 or SHA-256.
fn check_commit(raw: &str) -> Result<String, FetchError> {
    let hex = raw
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    if hex && matches!(raw.len(), 40 | 64) {
        Ok(raw.to_owned())
    } else {
        Err(FetchError::Git("unexpected commit id".into()))
    }
}

/// The `git` arguments for a pinned, locked-down shallow clone.
pub fn clone_args(url: &GitUrl, ip: IpAddr, branch: &str, dest: &Path) -> Vec<OsString> {
    let mut args = pinned_config(url, ip);
    for a in [
        "clone",
        "--depth=1",
        "--single-branch",
        "--no-tags",
        "--no-recurse-submodules",
        "--quiet",
        "--branch",
        branch,
        "--",
        url.as_str(),
    ] {
        args.push(a.into());
    }
    args.push(dest.as_os_str().to_owned());
    args
}

/// The HTTP status Git gave up on.
fn http_status(stderr: &str) -> Option<&str> {
    stderr
        .lines()
        .filter(|l| l.starts_with("fatal: unable to access '"))
        .find_map(|l| l.rsplit_once("returned error: "))
        .map(|(_, status)| status.trim())
}

/// Whether Git's error output says that the host did not let it read the
/// repository. Text from the host itself starts with `remote:`.
fn access_refused(stderr: &str) -> bool {
    matches!(http_status(stderr), Some("401" | "403"))
        || stderr.lines().any(|l| {
            l.starts_with("fatal: could not read Username for ")
                || l.starts_with("fatal: could not read Password for ")
                || l.starts_with("fatal: Authentication failed for ")
                || (l.starts_with("fatal: repository '") && l.ends_with("' not found"))
        })
}

/// Configuration for every `git` call: nothing from the system or the
/// user, no other transport, no redirects, no hooks, no credentials.
fn locked_config() -> Vec<String> {
    [
        "protocol.allow=never",
        "http.followRedirects=false",
        "http.lowSpeedLimit=1000",
        "http.lowSpeedTime=60",
        "credential.helper=",
        "core.askPass=",
        "core.hooksPath=/dev/null",
        "core.fsmonitor=false",
        "init.templateDir=",
        "submodule.recurse=false",
        "transfer.fsckObjects=true",
    ]
    .into_iter()
    .flat_map(|c| ["-c".to_owned(), c.to_owned()])
    .collect()
}

/// The far side of a `git` call.
#[derive(Clone, Copy)]
struct Remote<'a> {
    host: &'a str,
    url: &'a str,
    access: Option<&'a RepoAccess>,
}

impl<'a> Remote<'a> {
    fn new(url: &'a GitUrl, access: Option<&'a RepoAccess>) -> Self {
        Self {
            host: url.host(),
            url: url.as_str(),
            access,
        }
    }
}

impl GitFetcher {
    pub fn new(config: GitConfig) -> Self {
        Self { config }
    }

    async fn resolve(&self, url: &GitUrl) -> Result<IpAddr, FetchError> {
        let host = url.host();
        let lookup = tokio::net::lookup_host((host, url.port()));
        let addrs: Vec<SocketAddr> = tokio::time::timeout(Duration::from_secs(15), lookup)
            .await
            .map_err(|_| FetchError::Resolve {
                host: host.to_owned(),
                reason: "timed out".into(),
            })?
            .map_err(|e| FetchError::Resolve {
                host: host.to_owned(),
                reason: e.to_string(),
            })?
            .collect();
        pick_address(host, &addrs)
    }

    fn command(&self, args: &[OsString], home: &Path) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.config.git);
        cmd.args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    }

    /// Runs git and returns its stdout. Output is read with a cap, and
    /// the error keeps only the end of stderr. Only a call with a `remote`
    /// can see the token.
    async fn git(
        &self,
        args: &[OsString],
        home: &Path,
        remote: Option<Remote<'_>>,
    ) -> Result<String, FetchError> {
        let mut command = self.command(args, home);
        if let Some(Remote {
            url,
            access: Some(access),
            ..
        }) = remote
        {
            command.envs(
                access
                    .env(url)
                    .iter()
                    .map(|(name, value)| (*name, value.as_str())),
            );
        }
        let mut child = command
            .spawn()
            .map_err(|e| FetchError::Io(format!("cannot run git: {e}")))?;
        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        let run = async {
            let mut out = Vec::new();
            let mut err = Vec::new();
            if let Some(s) = stdout.as_mut() {
                let _ = s.take(64 * 1024).read_to_end(&mut out).await;
            }
            if let Some(s) = stderr.as_mut() {
                let _ = s.take(64 * 1024).read_to_end(&mut err).await;
            }
            let status = child.wait().await;
            (status, out, err)
        };
        let (status, out, err) = tokio::time::timeout(self.config.clone_timeout, run)
            .await
            .map_err(|_| FetchError::Timeout(self.config.clone_timeout))?;
        let status = status.map_err(|e| FetchError::Io(format!("git: {e}")))?;
        if !status.success() {
            return Err(git_error(&String::from_utf8_lossy(&err), remote));
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    /// Clones with `clone` (the arguments from [`clone_args`] or, in
    /// tests, a local repository) and packs the checkout.
    async fn clone_and_pack(
        &self,
        req: &FetchRequest,
        args: impl FnOnce(&Path) -> Vec<OsString>,
    ) -> Result<Fetched, FetchError> {
        let io = |e: std::io::Error| FetchError::Io(e.to_string());
        std::fs::create_dir_all(&self.config.work_dir).map_err(io)?;
        let scratch = tempfile::Builder::new()
            .prefix("checkout-")
            .tempdir_in(&self.config.work_dir)
            .map_err(io)?;
        let checkout = scratch.path().join("src");
        let remote = Remote::new(&req.url, req.access.as_ref());
        self.git(&args(&checkout), scratch.path(), Some(remote))
            .await?;
        let mut rev_parse: Vec<OsString> =
            locked_config().into_iter().map(OsString::from).collect();
        for a in [
            "-C".as_ref(),
            checkout.as_os_str(),
            "rev-parse".as_ref(),
            "HEAD".as_ref(),
        ] {
            rev_parse.push(a.to_owned());
        }
        let commit = check_commit(self.git(&rev_parse, scratch.path(), None).await?.trim())?;
        let kind = req.kind.clone();
        let dest = req.dest.clone();
        let config = self.config.clone();
        let (dockerfile, packed) =
            tokio::task::spawn_blocking(move || package(&checkout, &kind, &dest, &config))
                .await
                .map_err(|e| FetchError::Io(e.to_string()))??;
        drop(scratch);
        Ok(Fetched {
            commit,
            dockerfile,
            packed,
        })
    }
}

impl Fetcher for GitFetcher {
    async fn fetch(&self, req: FetchRequest) -> Result<Fetched, FetchError> {
        let ip = self.resolve(&req.url).await?;
        let (url, branch) = (req.url.clone(), req.branch.clone());
        self.clone_and_pack(&req, |dest| clone_args(&url, ip, &branch, dest))
            .await
    }

    async fn latest_commit(
        &self,
        url: &GitUrl,
        branch: &str,
        access: Option<&RepoAccess>,
    ) -> Result<String, FetchError> {
        let ip = self.resolve(url).await?;
        let args = ls_remote_args(url, ip, branch);
        // Git needs no home for this, and must not find one.
        let remote = Remote::new(url, access);
        let ask = self.git(&args, Path::new("/nonexistent"), Some(remote));
        let out = tokio::time::timeout(LS_REMOTE_TIMEOUT, ask)
            .await
            .map_err(|_| FetchError::Timeout(LS_REMOTE_TIMEOUT))??;
        parse_ls_remote(&out, branch)
    }
}

/// Checks the Dockerfile (or writes one) and packs the checkout into
/// `dest`. Returns the Dockerfile's path in the context.
pub fn package(
    checkout: &Path,
    kind: &ContextKind,
    dest: &Path,
    config: &GitConfig,
) -> Result<(String, Packed), FetchError> {
    let io = |e: std::io::Error| FetchError::Io(e.to_string());
    let (filter, dockerfile) = match kind {
        ContextKind::Dockerfile(path) => {
            let text = read_in_tree(checkout, path)?;
            lint::check(&text).map_err(FetchError::Source)?;
            (tarball::Filter::Repository, path.clone())
        }
        ContextKind::StaticSite => (tarball::Filter::StaticSite, STATIC_DOCKERFILE.to_owned()),
    };
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).map_err(io)?;
    }
    // A leftover from an interrupted attempt goes first; `create_new`
    // (O_EXCL) then never follows a link that might sit in its place.
    match std::fs::remove_file(dest) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
        _ => {}
    }
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dest)
            .map_err(io)?
    };
    let mut packer = tarball::Packer::new(std::io::BufWriter::new(file), filter, config.limits);
    let packed = (|| {
        packer.add_tree(checkout)?;
        if *kind == ContextKind::StaticSite {
            packer.add_bytes(".dockerignore", STATIC_DOCKERIGNORE.as_bytes(), 0o644)?;
            let df = static_site_dockerfile(&config.static_base_image);
            packer.add_bytes(STATIC_DOCKERFILE, df.as_bytes(), 0o644)?;
        }
        packer.finish().map(|(p, _)| p)
    })();
    match packed {
        Ok(p) => Ok((dockerfile, p)),
        Err(e) => {
            let _ = std::fs::remove_file(dest);
            Err(match e {
                tarball::PackError::Io(e) => FetchError::Io(e.to_string()),
                other => FetchError::Source(other.to_string()),
            })
        }
    }
}

/// Reads a file of the checkout without following symbolic links on the
/// way, so `docker -> /etc` in a repository cannot make the panel read
/// a file outside it.
fn read_in_tree(root: &Path, rel: &str) -> Result<String, FetchError> {
    let missing = || FetchError::Source(format!("{rel} was not found in the repository"));
    let mut path = root.to_path_buf();
    for component in rel.split('/') {
        path.push(component);
        let meta = std::fs::symlink_metadata(&path).map_err(|_| missing())?;
        if meta.file_type().is_symlink() {
            return Err(FetchError::Source(format!(
                "{rel} goes through a symbolic link, which is not supported"
            )));
        }
    }
    let meta = std::fs::symlink_metadata(&path).map_err(|_| missing())?;
    if !meta.is_file() {
        return Err(missing());
    }
    if meta.len() > lint::MAX_DOCKERFILE_BYTES {
        return Err(FetchError::Source(format!("{rel} is too large")));
    }
    let mut text = String::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(lint::MAX_DOCKERFILE_BYTES).read_to_string(&mut text))
        .map_err(|_| FetchError::Source(format!("{rel} is not a UTF-8 text file")))?;
    Ok(text)
}

/// What a failed `git` call comes to, without the token.
fn git_error(stderr: &str, remote: Option<Remote<'_>>) -> FetchError {
    let Some(remote) = remote else {
        return FetchError::Git(tail(stderr));
    };
    let host = remote.host.to_owned();
    if access_refused(stderr) {
        let with_token = remote.access.is_some();
        return FetchError::Access { host, with_token };
    }
    if http_status(stderr).is_some_and(|s| s.starts_with('3')) {
        return FetchError::Redirect { host };
    }
    FetchError::Git(match remote.access {
        Some(a) => tail(&a.redact(stderr)),
        None => tail(stderr),
    })
}

/// The last few lines of git's error output, without control characters.
fn tail(stderr: &str) -> String {
    let lines: Vec<String> = stderr
        .lines()
        .map(|l| l.chars().filter(|c| !c.is_control()).take(200).collect())
        .filter(|l: &String| !l.trim().is_empty())
        .collect();
    let start = lines.len().saturating_sub(5);
    let text = lines[start..].join("; ");
    if text.is_empty() {
        "git exited with an error".into()
    } else {
        text
    }
}

#[cfg(test)]
mod tests;
