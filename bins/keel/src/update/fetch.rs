//! Getting a release: from GitHub, or from a directory for servers that
//! cannot reach it. Nothing here is trusted until its signature and hash
//! were checked.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use sha2::{Digest, Sha256};

use super::release::{Archive, SIGNATURE, SUMS, Version};

/// Where releases are published.
pub(crate) const RELEASES_URL: &str = "https://github.com/ikhsan0x/keelhost/releases";
const MAX_SMALL: u64 = 64 * 1024;
/// A release is about 60 MB; this only stops an endless download.
const MAX_ARCHIVE: u64 = 1024 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const READ_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub(crate) enum Source {
    /// A GitHub releases page.
    Web {
        base: String,
        client: reqwest::Client,
    },
    /// A directory with the three files of one release.
    Directory(PathBuf),
}

impl Source {
    pub(crate) fn web(base: &str, https_only: bool) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .https_only(https_only)
            .user_agent(concat!("keel/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .build()
            .context("preparing the download")?;
        Ok(Self::Web {
            base: base.trim_end_matches('/').to_owned(),
            client,
        })
    }

    /// `SHA256SUMS` and its signature, of `version` or of the newest release.
    pub(crate) async fn sums(
        &self,
        version: Option<Version>,
    ) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
        Ok((
            self.small(version, SUMS).await?,
            self.small(version, SIGNATURE).await?,
        ))
    }

    async fn small(&self, version: Option<Version>, name: &str) -> anyhow::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Web { base, client } => {
                let url = match version {
                    Some(v) => format!("{base}/download/v{v}/{name}"),
                    None => format!("{base}/latest/download/{name}"),
                };
                get(client, &url, MAX_SMALL, &mut out).await?;
            }
            Self::Directory(dir) => {
                copy(&dir.join(name), MAX_SMALL, &mut out)?;
            }
        }
        Ok(out)
    }

    /// Writes the archive to `dest` and checks its SHA-256 on the way.
    pub(crate) async fn archive(&self, archive: &Archive, dest: &Path) -> anyhow::Result<()> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)
            .with_context(|| format!("creating {}", dest.display()))?;
        let mut out = Hashing {
            file,
            hash: Sha256::new(),
        };
        match self {
            Self::Web { base, client } => {
                let url = format!("{base}/download/v{}/{}", archive.version, archive.name);
                get(client, &url, MAX_ARCHIVE, &mut out).await?;
            }
            Self::Directory(dir) => copy(&dir.join(&archive.name), MAX_ARCHIVE, &mut out)?,
        }
        out.file.sync_all()?;
        let got = hex::encode(out.hash.finalize());
        ensure!(
            got == archive.sha256,
            "{} does not match the signed checksum, so nothing was installed",
            archive.name
        );
        Ok(())
    }
}

struct Hashing {
    file: std::fs::File,
    hash: Sha256,
}

impl Write for Hashing {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.file.write(buf)?;
        self.hash.update(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

async fn get(
    client: &reqwest::Client,
    url: &str,
    max: u64,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let mut resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("downloading {url}"))?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        bail!("{url} does not exist; is that version released?");
    }
    ensure!(status.is_success(), "{url} answered HTTP {status}");
    let mut left = max;
    while let Some(chunk) = resp
        .chunk()
        .await
        .with_context(|| format!("downloading {url}"))?
    {
        left = left
            .checked_sub(chunk.len() as u64)
            .with_context(|| format!("{url} is larger than expected"))?;
        out.write_all(&chunk)?;
    }
    Ok(())
}

fn copy(from: &Path, max: u64, out: &mut impl Write) -> anyhow::Result<()> {
    let file = std::fs::File::open(from).with_context(|| format!("opening {}", from.display()))?;
    let n = std::io::copy(&mut file.take(max + 1), out)
        .with_context(|| format!("reading {}", from.display()))?;
    ensure!(n <= max, "{} is larger than expected", from.display());
    Ok(())
}
