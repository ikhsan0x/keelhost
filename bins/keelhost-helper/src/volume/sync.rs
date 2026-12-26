//! How the helper and `keelhost-volumes.service` talk: through two small
//! files in the volume directory, which only root can write or read.
//!
//! The helper writes a number to `.sync`; a path unit then starts the
//! service. The service looks at every volume, whatever the number is, and
//! writes the number to `.synced` with what went wrong for which volume. So
//! a request carries no command and no name: what should be mounted and how
//! large it should be is only ever read from the images themselves.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::OFlags;
use serde_json::{Value, json};

use super::{VolumeError, VolumeId, Volumes, io, sync_path};

/// Ask again this often: the service may have ended in the very moment the
/// file changed.
const ASK_AGAIN: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(100);
/// Far more than a server's volumes can fill.
const MAX_REPORT: u64 = 1024 * 1024;

fn report_path(dir: &Path) -> PathBuf {
    dir.join(".synced")
}

/// What the service did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Report {
    /// The number it found in `.sync`.
    pub token: String,
    /// Volume name -> why it is not as it should be.
    pub failed: BTreeMap<String, String>,
}

fn write_file(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags((OFlags::NOFOLLOW | OFlags::CLOEXEC).bits() as i32)
        .open(path)?;
    file.write_all(text.as_bytes())
}

fn read_file(path: &Path) -> std::io::Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::CLOEXEC).bits() as i32)
        .open(path)?;
    let mut text = String::new();
    file.take(MAX_REPORT).read_to_string(&mut text)?;
    Ok(text)
}

/// The number of the newest request; empty if there was none.
pub(super) fn requested(dir: &Path) -> String {
    let text = read_file(&sync_path(dir)).unwrap_or_default();
    text.trim().to_owned()
}

impl Report {
    /// Replaces the last report in one step.
    pub(super) fn write(&self, dir: &Path) -> Result<(), VolumeError> {
        let text = json!({ "token": self.token, "failed": self.failed }).to_string();
        let tmp = dir.join(".synced.tmp");
        write_file(&tmp, &text)
            .and_then(|()| std::fs::rename(&tmp, report_path(dir)))
            .map_err(|e| io("writing the report", e))
    }

    pub(super) fn read(dir: &Path) -> Option<Self> {
        let v: Value = serde_json::from_str(&read_file(&report_path(dir)).ok()?).ok()?;
        let failed = v.get("failed")?.as_object()?;
        Some(Self {
            token: v.get("token")?.as_str()?.to_owned(),
            failed: failed
                .iter()
                .filter_map(|(name, why)| Some((name.clone(), why.as_str()?.to_owned())))
                .collect(),
        })
    }
}

impl Volumes {
    fn request(&self) -> Result<String, VolumeError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos().to_string())
            .unwrap_or_default();
        write_file(&sync_path(&self.config.dir), &format!("{now}\n"))
            .map_err(|e| io("writing the sync file", e))?;
        Ok(now)
    }

    /// Has the service bring every volume in line with its image, and
    /// waits until it is done. An error is about `id`.
    pub(super) fn sync(&self, id: &VolumeId) -> Result<(), VolumeError> {
        let deadline = Instant::now() + self.config.mount_timeout;
        let mut asked = vec![self.request()?];
        let mut next = Instant::now() + ASK_AGAIN;
        loop {
            if let Some(report) = Report::read(&self.config.dir)
                && asked.contains(&report.token)
            {
                return match report.failed.get(&id.name()) {
                    Some(why) => Err(VolumeError::Service(format!("{}: {why}", id.name()))),
                    None => Ok(()),
                };
            }
            if Instant::now() >= deadline {
                return Err(VolumeError::Service(format!(
                    "it did not answer about {} within {} s; check keelhost-volumes.service",
                    id.name(),
                    self.config.mount_timeout.as_secs()
                )));
            }
            if Instant::now() >= next {
                asked.push(self.request()?);
                next = Instant::now() + ASK_AGAIN;
            }
            std::thread::sleep(POLL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_reads_back_and_nothing_else_does() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(Report::read(t.path()), None);
        assert_eq!(requested(t.path()), "");
        let report = Report {
            token: "17".into(),
            failed: BTreeMap::from([("blog".into(), "no \"room\"".into())]),
        };
        report.write(t.path()).unwrap();
        assert_eq!(Report::read(t.path()), Some(report));
        for bad in ["", "17", "{}", r#"{"token":17,"failed":{}}"#] {
            std::fs::write(report_path(t.path()), bad).unwrap();
            assert_eq!(Report::read(t.path()), None, "{bad}");
        }
        // A link in its place is not followed.
        std::fs::remove_file(report_path(t.path())).unwrap();
        let other = t.path().join("other");
        std::fs::write(&other, r#"{"token":"1","failed":{}}"#).unwrap();
        std::os::unix::fs::symlink(&other, report_path(t.path())).unwrap();
        assert_eq!(Report::read(t.path()), None);
    }
}
