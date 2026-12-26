//! What a release looks like and how it is checked.
//!
//! A release is `keelhost-<version>-linux-<arch>.tar.gz`, a `SHA256SUMS`
//! file that names it, and `SHA256SUMS.sig`, an SSH signature over
//! `SHA256SUMS`. The version is read from the signed file name, so nobody
//! can pass off an old release as a new one. The keys that count are built
//! into this binary.

use std::fmt;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str::FromStr;

use anyhow::{Context, bail, ensure};

/// `packaging/release/release-keys`, in ssh's `allowed_signers` format.
pub(crate) const RELEASE_KEYS: &str = include_str!("../../../../packaging/release/release-keys");
/// The signer name and the signature namespace. The namespace keeps a
/// signature made with the same key for another purpose from counting.
pub(crate) const SIGNER: &str = "keelhost-release";

pub(crate) const SUMS: &str = "SHA256SUMS";
pub(crate) const SIGNATURE: &str = "SHA256SUMS.sig";

/// A release version: three numbers, nothing else. Pre-releases are never
/// offered as updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Version {
    major: u32,
    minor: u32,
    patch: u32,
}

impl Version {
    /// What a server without a readable version counts as.
    pub(crate) const ZERO: Self = Self {
        major: 0,
        minor: 0,
        patch: 0,
    };

    /// The version of this `keel`.
    pub(crate) fn own() -> anyhow::Result<Self> {
        env!("CARGO_PKG_VERSION").parse()
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl FromStr for Version {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> anyhow::Result<Self> {
        let number = |part: &str| -> Option<u32> {
            let plain = !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'));
            plain.then(|| part.parse().ok()).flatten()
        };
        let parts: Vec<Option<u32>> = s.split('.').map(number).collect();
        match parts.as_slice() {
            [Some(major), Some(minor), Some(patch)] => Ok(Self {
                major: *major,
                minor: *minor,
                patch: *patch,
            }),
            _ => bail!("{s:?} is not a version like 1.2.3"),
        }
    }
}

/// The architecture name releases use for this machine.
pub(crate) fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// One downloadable release archive, as the signed `SHA256SUMS` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Archive {
    pub(crate) version: Version,
    pub(crate) name: String,
    pub(crate) sha256: String,
}

impl Archive {
    /// The directory every file in the archive is under.
    pub(crate) fn top_dir(&self) -> String {
        format!("keelhost-{}", self.version)
    }
}

/// Finds the archive for `arch`. Call it only on text whose signature was
/// checked.
pub(crate) fn find_archive(sums: &str, arch: &str) -> anyhow::Result<Archive> {
    let suffix = format!("-linux-{arch}.tar.gz");
    let mut found = Vec::new();
    for line in sums.lines() {
        // sha256sum prints two spaces, or a space and `*` for binary mode.
        let Some((sha256, name)) = line.split_once(' ') else {
            continue;
        };
        let name = name.trim_start_matches([' ', '*']);
        let Some(version) = name
            .strip_prefix("keelhost-")
            .and_then(|n| n.strip_suffix(&suffix))
        else {
            continue;
        };
        ensure!(
            sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "{SUMS} has a damaged line for {name}"
        );
        found.push(Archive {
            version: version.parse()?,
            name: name.to_owned(),
            sha256: sha256.to_ascii_lowercase(),
        });
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => bail!("this release has no build for {arch} servers"),
        _ => bail!("{SUMS} names more than one build for {arch}"),
    }
}

/// Whether `keys` holds at least one key, not only comments.
pub(crate) fn has_key(keys: &str) -> bool {
    keys.lines()
        .map(str::trim)
        .any(|l| !l.is_empty() && !l.starts_with('#'))
}

const SCRATCH_PREFIX: &str = "keel-update-";

/// Removes what updates that lost their terminal left in `parent`.
pub(crate) fn remove_stale(parent: &Path) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(parent)?.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(SCRATCH_PREFIX) {
            std::fs::remove_dir_all(entry.path())
                .with_context(|| format!("removing {}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// A new private directory, removed when dropped.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(parent: &Path) -> anyhow::Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let dir = parent.join(format!("{SCRATCH_PREFIX}{}-{nanos}", std::process::id()));
        // Fails if the name exists, so nobody can prepare it for us.
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .with_context(|| format!("creating {}", dir.display()))?;
        Ok(Self(dir))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Checks that `signature` is an SSH signature over `sums` by one of
/// `keys`. Runs `ssh-keygen -Y verify`, which every server with OpenSSH
/// has, so `keel` carries no signature code of its own.
pub(crate) fn verify_signature(
    ssh_keygen: &Path,
    keys: &str,
    sums: &[u8],
    signature: &[u8],
    scratch: &Path,
) -> anyhow::Result<()> {
    ensure!(
        has_key(keys),
        "this keel was built without a release key, so it cannot check releases"
    );
    let dir = Scratch::new(scratch)?;
    let keys_file = dir.path().join("release-keys");
    let sig_file = dir.path().join(SIGNATURE);
    std::fs::write(&keys_file, keys)?;
    std::fs::write(&sig_file, signature)?;
    let mut child = Command::new(ssh_keygen)
        .args(["-Y", "verify", "-I", SIGNER, "-n", SIGNER, "-f"])
        .arg(&keys_file)
        .arg("-s")
        .arg(&sig_file)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("running {} (openssh-client)", ssh_keygen.display()))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A refused signature can close the pipe early; the exit status
        // below is what counts.
        let _ = stdin.write_all(sums);
    }
    let out = child.wait_with_output()?;
    ensure!(
        out.status.success(),
        "the release signature is not valid, so nothing was installed ({})",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}
