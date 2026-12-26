//! The copy of the running version that an update makes before it changes
//! anything: `previous/` in the releases directory, with the files, the
//! databases, and what else is needed to go back.

use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use super::apply::{PANEL_UNITS, PENDING, WATCHED_UNITS};
use super::host::Host;
use super::release::Version;

/// The files of the version before the last update.
pub(super) const PREVIOUS: &str = "previous";
const INFO: &str = "info.json";
pub(super) const MANAGED_PATHS: &str = "packaging/installer/managed-paths";
/// Both have migrations, and an older panel refuses a newer database.
const DATABASES: [&str; 2] = ["state.db", "metrics.db"];
const DATABASE_SUFFIXES: [&str; 3] = ["", "-wal", "-shm"];

/// Free space to keep beyond what the copy itself needs.
const SPARE_BYTES: u64 = 256 * 1024 * 1024;

/// What `previous/` holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Info {
    pub(super) from: String,
    pub(super) to: String,
    taken_at: i64,
    /// Watched units that were running.
    pub(super) running: Vec<String>,
    /// Every managed path, and whether it existed.
    pub(super) paths: Vec<Saved>,
    /// Applied migrations per database, to tell whether going back needs
    /// the old database.
    pub(super) migrations: Vec<(String, Vec<String>)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Saved {
    pub(super) path: String,
    pub(super) existed: bool,
}

pub(super) fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

pub(super) fn remove(path: &Path) -> anyhow::Result<()> {
    let result = match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => Err(e),
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
    };
    result.with_context(|| format!("removing {}", path.display()))
}

/// Bytes under `path`, not following links.
fn size(path: &Path) -> u64 {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::read_dir(path)
            .map(|entries| entries.flatten().map(|e| size(&e.path())).sum())
            .unwrap_or(0),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

/// `path` (absolute) under `root`.
pub(super) fn under(root: &Path, path: &str) -> PathBuf {
    root.join(path.trim_start_matches('/'))
}

/// The absolute paths in a `managed-paths` file.
pub(super) fn parse_managed(text: &str) -> anyhow::Result<Vec<String>> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let plain = line.strip_prefix('/').is_some_and(|rest| {
            rest.split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..")
                && rest.contains('/')
        });
        ensure!(plain, "{MANAGED_PATHS} has a bad line: {line:?}");
        out.push(line.to_owned());
    }
    ensure!(!out.is_empty(), "{MANAGED_PATHS} lists nothing");
    Ok(out)
}

/// The database files that exist in `dir`, as `(name, path)`.
fn database_files(dir: &Path) -> Vec<(String, PathBuf)> {
    DATABASES
        .iter()
        .flat_map(|db| DATABASE_SUFFIXES.map(|s| format!("{db}{s}")))
        .map(|name| {
            let path = dir.join(&name);
            (name, path)
        })
        .filter(|(_, path)| exists(path))
        .collect()
}

/// Copies the live databases into `into`, a directory only root can enter.
///
/// The state directory belongs to the panel's user. A compromised panel
/// could leave a link there, and root would read or write whatever it
/// points to. So root only copies plain files out of it, and SQLite only
/// ever opens those copies. The panel must be stopped.
fn copy_databases(host: &impl Host, into: &Path) -> anyhow::Result<()> {
    for (name, live) in database_files(&host.state_dir()) {
        let plain = std::fs::symlink_metadata(&live).is_ok_and(|m| m.is_file());
        ensure!(
            plain,
            "{} is not a plain file. Something changed the panel's directory; look into that \
             before you update",
            live.display()
        );
        host.copy(&live, &into.join(name))?;
    }
    Ok(())
}

/// The migrations applied to the copied databases in `dir`.
fn migrations(dir: &Path) -> anyhow::Result<Vec<(String, Vec<String>)>> {
    DATABASES
        .iter()
        .map(|db| {
            let path = dir.join(db);
            let applied = if exists(&path) {
                kh_store::applied_migrations(&path)
                    .with_context(|| format!("reading {}", path.display()))?
            } else {
                Vec::new()
            };
            Ok(((*db).to_owned(), applied))
        })
        .collect()
}

/// Whether the databases have the same structure as when `info` was saved,
/// so that the version before can go on with them. A database that cannot
/// be read counts as changed.
pub(super) fn same_structure(host: &impl Host, info: &Info) -> anyhow::Result<bool> {
    let temp = host.releases_dir().join("current.tmp");
    remove(&temp)?;
    std::fs::create_dir_all(&temp)?;
    let now = copy_databases(host, &temp).and_then(|()| migrations(&temp));
    remove(&temp)?;
    Ok(now.is_ok_and(|now| now == info.migrations))
}

pub(super) fn read_info(host: &impl Host) -> anyhow::Result<Info> {
    let path = host.releases_dir().join(PREVIOUS).join(INFO);
    let text = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("there is no earlier version to go back to on this server")
        }
        other => other.with_context(|| format!("reading {}", path.display()))?,
    };
    serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))
}

/// Copies the managed files, stops the panel, copies the databases and
/// marks the update as begun.
pub(super) fn save(
    host: &impl Host,
    managed: &[String],
    from: &str,
    to: Version,
) -> anyhow::Result<()> {
    let releases = host.releases_dir();
    let needed: u64 = managed
        .iter()
        .map(|p| size(&under(host.root(), p)))
        .chain(
            database_files(&host.state_dir())
                .iter()
                .map(|(_, p)| size(p)),
        )
        .sum::<u64>()
        + SPARE_BYTES;
    let free = host.free_bytes(&releases)?;
    ensure!(
        free >= needed,
        "{} MB must be free in {} to keep the old version; only {} MB are",
        needed / 1024 / 1024,
        releases.display(),
        free / 1024 / 1024
    );

    let temp = releases.join("previous.tmp");
    remove(&temp)?;
    std::fs::create_dir_all(temp.join("state"))?;
    let mut paths = Vec::new();
    for path in managed {
        let live = under(host.root(), path);
        let existed = exists(&live);
        if existed {
            let copy = under(&temp.join("files"), path);
            if let Some(parent) = copy.parent() {
                std::fs::create_dir_all(parent)?;
            }
            host.copy(&live, &copy)?;
        }
        paths.push(Saved {
            path: path.clone(),
            existed,
        });
    }

    let running = WATCHED_UNITS
        .iter()
        .filter(|u| host.is_active(u))
        .map(|u| (*u).to_owned())
        .collect();
    host.systemctl(&[&["stop"], &PANEL_UNITS[..]].concat())?;
    copy_databases(host, &temp.join("state"))?;
    let migrations = migrations(&temp.join("state"))?;
    let info = Info {
        from: from.to_owned(),
        to: to.to_string(),
        taken_at: kh_store::now(),
        running,
        paths,
        migrations,
    };
    write_synced(&temp.join(INFO), &serde_json::to_vec_pretty(&info)?)?;
    let previous = releases.join(PREVIOUS);
    remove(&previous)?;
    std::fs::rename(&temp, &previous)?;
    write_synced(&releases.join(PENDING), to.to_string().as_bytes())
}

pub(super) fn write_synced(path: &Path, content: &[u8]) -> anyhow::Result<()> {
    use std::io::Write;
    let mut f =
        std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    f.write_all(content)?;
    f.sync_all()?;
    Ok(())
}

/// Whether the live file differs from the saved one.
pub(super) fn changed(host: &impl Host, info: &Info, path: &str) -> anyhow::Result<bool> {
    let Some(saved) = info.paths.iter().find(|s| s.path == path) else {
        return Ok(false);
    };
    let live = under(host.root(), path);
    if !saved.existed || !exists(&live) {
        return Ok(saved.existed != exists(&live));
    }
    let copy = under(&host.releases_dir().join(PREVIOUS).join("files"), path);
    Ok(size(&live) != size(&copy) || std::fs::read(&live)? != std::fs::read(&copy)?)
}

/// Copies `saved` next to `live`, then swaps it in. A running program can
/// be replaced this way, and a crash never leaves a half-written file.
pub(super) fn put_back(host: &impl Host, saved: &Path, live: &Path) -> anyhow::Result<()> {
    let (Some(parent), Some(name)) = (live.parent(), live.file_name()) else {
        anyhow::bail!("{} has no parent directory", live.display());
    };
    std::fs::create_dir_all(parent)?;
    let temp = parent.join(format!(".{}.keel-rollback", name.to_string_lossy()));
    remove(&temp)?;
    host.copy(saved, &temp)?;
    if std::fs::symlink_metadata(live).is_ok_and(|m| m.is_dir()) {
        remove(live)?;
    }
    std::fs::rename(&temp, live).with_context(|| format!("putting back {}", live.display()))
}

/// Replaces the databases with the saved ones. The replaced `state.db` is
/// kept next to it; metrics are not worth the space.
pub(super) fn put_databases_back(host: &impl Host, saved: &Path) -> anyhow::Result<()> {
    let state = host.state_dir();
    let now = kh_store::now();
    for (name, live) in database_files(&state) {
        if name.starts_with("state.db") {
            std::fs::rename(&live, state.join(format!("{name}.before-rollback-{now}")))?;
        } else {
            remove(&live)?;
        }
    }
    for (name, copy) in database_files(saved) {
        put_back(host, &copy, &state.join(name))?;
    }
    host.out(&format!(
        "The panel's database is the one from before the update. The newer one is kept in {} \
         as state.db.before-rollback-{now}.",
        state.display()
    ));
    Ok(())
}
