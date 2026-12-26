//! `keel snapshots` and `keel restore`: list the off-site backups and put
//! one back on this server. Run as root with the panel stopped. The
//! repository details come from the environment, so nothing has to be
//! typed into the shell history except the variable names.

use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::Context;
use kh_core::backup::{BackupTarget, TargetFields};
use kh_deploy::backup::restic::{Restic, ResticConfig};
use kh_deploy::backup::{Repo, restore};
use zeroize::Zeroizing;

/// The settings `keel` reads; every one comes from the environment.
pub(crate) struct Settings {
    pub(crate) state_dir: PathBuf,
    pub(crate) etc_dir: PathBuf,
    pub(crate) restic: PathBuf,
    pub(crate) systemd_creds: PathBuf,
}

impl Settings {
    pub(crate) fn from_env() -> Self {
        let path = |name: &str, default: &str| {
            std::env::var_os(name).map_or_else(|| PathBuf::from(default), PathBuf::from)
        };
        Self {
            state_dir: path("KEELHOST_STATE_DIR", "/var/lib/keelhost"),
            etc_dir: path("KEELHOST_ETC_DIR", "/etc/keelhost"),
            restic: path("KEELHOST_RESTIC", "/usr/bin/restic"),
            systemd_creds: path("KEELHOST_SYSTEMD_CREDS", "/usr/bin/systemd-creds"),
        }
    }
}

fn var(name: &str) -> anyhow::Result<String> {
    std::env::var(name).with_context(|| format!("{name} is not set"))
}

fn optional(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// The repository, from `KEELHOST_BACKUP_*`.
fn repo_from_env() -> anyhow::Result<Repo> {
    let target = BackupTarget::new(TargetFields {
        endpoint: var("KEELHOST_BACKUP_ENDPOINT")?,
        bucket: var("KEELHOST_BACKUP_BUCKET")?,
        prefix: optional("KEELHOST_BACKUP_PREFIX"),
        region: optional("KEELHOST_BACKUP_REGION"),
        access_key_id: var("KEELHOST_BACKUP_ACCESS_KEY_ID")?,
    })
    .map_err(|e| anyhow::anyhow!("KEELHOST_BACKUP_*: {e}"))?;
    Ok(Repo {
        target,
        secret_access_key: Zeroizing::new(var("KEELHOST_BACKUP_SECRET_ACCESS_KEY")?),
        password: Zeroizing::new(var("KEELHOST_BACKUP_PASSWORD")?),
    })
}

/// A private directory that is removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(parent: &Path) -> anyhow::Result<Self> {
        let dir = parent.join(format!("restore-{}", kh_store::now()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .with_context(|| format!("creating {}", dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!("keel: could not remove {}: {e}", self.0.display());
        }
    }
}

fn restic(settings: &Settings, cache: &Path) -> Restic {
    Restic::new(ResticConfig {
        restic: settings.restic.clone(),
        cache_dir: cache.to_path_buf(),
        ..ResticConfig::default()
    })
}

fn ensure_root() -> anyhow::Result<()> {
    let uid = std::fs::metadata("/proc/self").map(|m| m.uid()).ok();
    anyhow::ensure!(uid == Some(0), "run this as root (sudo -E keel ...)");
    Ok(())
}

/// Refuses while `keelhost.service` runs: the panel would keep the old
/// database open and overwrite the restored one.
fn ensure_panel_stopped() -> anyhow::Result<()> {
    let Ok(status) = Command::new("systemctl")
        .args(["is-active", "--quiet", "keelhost.service"])
        .stdin(Stdio::null())
        .status()
    else {
        return Ok(()); // no systemd here
    };
    anyhow::ensure!(
        !status.success(),
        "keelhost.service is running; stop it first: systemctl stop keelhost"
    );
    Ok(())
}

#[allow(clippy::print_stdout, reason = "the list is this command's output")]
pub(crate) async fn snapshots(settings: &Settings) -> anyhow::Result<()> {
    ensure_root()?;
    let repo = repo_from_env()?;
    let scratch = Scratch::new(&settings.state_dir)?;
    let runner = restic(settings, &scratch.0);
    let mut list = restore::list(&runner, &repo).await?;
    list.sort_by(|a, b| b.time.cmp(&a.time));
    for s in &list {
        println!("{}  {}", &s.id[..s.id.len().min(12)], s.time);
    }
    if list.is_empty() {
        eprintln!("No Keelhost snapshots in {}.", repo.target.repository());
    }
    Ok(())
}

/// Seals `key_hex` for systemd into `out` (a new file).
fn write_credential(settings: &Settings, key_hex: &str, out: &Path) -> anyhow::Result<()> {
    use std::io::Write;
    let mut child = Command::new(&settings.systemd_creds)
        .args(["encrypt", "--name=keelhost-master-key", "-"])
        .arg(out)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .with_context(|| format!("running {}", settings.systemd_creds.display()))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(key_hex.as_bytes())?;
    }
    let status = child.wait()?;
    anyhow::ensure!(status.success(), "systemd-creds encrypt failed ({status})");
    std::fs::set_permissions(out, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

pub(crate) async fn restore(settings: &Settings, wanted: &str, apply: bool) -> anyhow::Result<()> {
    ensure_root()?;
    if apply {
        ensure_panel_stopped()?;
    }
    let repo = repo_from_env()?;
    let scratch = Scratch::new(&settings.state_dir)?;
    let cache = scratch.0.join("cache");
    let into = scratch.0.join("files");
    std::fs::DirBuilder::new().mode(0o700).create(&into)?;
    let runner = restic(settings, &cache);

    let (dir, snap) = restore::fetch(&runner, &repo, wanted, &into).await?;
    let verified = restore::verify(&dir)?;
    eprintln!(
        "Snapshot {} from {} checks out: made by Keelhost {} at {}, database intact, master key matches.",
        &snap.id[..12],
        snap.time,
        verified.manifest.keelhost_version,
        verified.manifest.created_at,
    );
    if !apply {
        eprintln!("Nothing changed. Run again with --apply to put it on this server.");
        return Ok(());
    }

    // Seal the restored master key first, so a failure leaves the server
    // as it was.
    let now = kh_store::now();
    let cred = settings.etc_dir.join("master-key.cred");
    let new_cred = settings
        .etc_dir
        .join(format!("master-key.cred.restoring-{now}"));
    let key_hex = verified.key.to_hex();
    if let Err(e) = write_credential(settings, key_hex.as_str(), &new_cred) {
        let _ = std::fs::remove_file(&new_cred);
        return Err(e);
    }
    let installed = match restore::install(&verified, &settings.state_dir, now) {
        Ok(i) => i,
        Err(e) => {
            let _ = std::fs::remove_file(&new_cred);
            return Err(e.into());
        }
    };
    let old_cred = settings
        .etc_dir
        .join(format!("master-key.cred.before-restore-{now}"));
    if cred.exists() {
        std::fs::rename(&cred, &old_cred)
            .with_context(|| format!("moving {} aside", cred.display()))?;
    }
    std::fs::rename(&new_cred, &cred)?;

    eprintln!("Restored state.db and the master key.");
    for p in installed
        .moved_aside
        .iter()
        .chain(old_cred.exists().then_some(&old_cred))
    {
        eprintln!("  kept the previous file as {}", p.display());
    }
    if let Some(dir) = &installed.dumps {
        eprintln!(
            "  database dumps are in {}; docs/runbooks/databases.md says how to load them",
            dir.display()
        );
    }
    if installed.tokens_ended > 0 {
        eprintln!(
            "  the {} API token(s) in the backup are not restored; make new ones in Settings",
            installed.tokens_ended
        );
    }
    eprintln!(
        "Next: systemctl start keelhost and sign in. For each app with a volume, put its files back on the \
         Backups page. Then deploy each app: its image is not in the backup."
    );
    Ok(())
}
