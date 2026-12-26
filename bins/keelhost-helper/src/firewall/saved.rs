//! The confirmed rules on disk. The directory belongs to root alone, so a
//! compromised panel cannot edit them behind the helper's back.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use kh_protocol::FirewallRules;
use rustix::fs::FlockOperation;
use serde_json::{Value, json};

const FILE: &str = "rules.json";
const LOCK: &str = "lock";
/// Bumped when an older helper could not read the file.
const FORMAT: u64 = 1;

/// The rules the owner confirmed, and the SSH ports that were in use when
/// they were last loaded. The ports matter early at boot, when sshd cannot
/// be asked yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Saved {
    pub(super) revision: u64,
    pub(super) rules: FirewallRules,
    pub(super) ssh_ports: Vec<u16>,
}

fn damaged(what: &str) -> std::io::Error {
    std::io::Error::new(ErrorKind::InvalidData, format!("{FILE} is damaged: {what}"))
}

/// Held while the rules are read and changed, by the service or by a
/// `keelhost-helper firewall ...` command.
pub(super) fn lock(dir: &Path) -> std::io::Result<File> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join(LOCK))?;
    rustix::fs::flock(&file, FlockOperation::LockExclusive)?;
    Ok(file)
}

impl Saved {
    /// The saved rules; the firewall is off when nothing was ever saved.
    pub(super) fn load(dir: &Path) -> std::io::Result<Self> {
        let text = match std::fs::read_to_string(dir.join(FILE)) {
            Ok(t) => t,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut all: Value = serde_json::from_str(&text).map_err(|e| damaged(&e.to_string()))?;
        if all.get("format").and_then(Value::as_u64) != Some(FORMAT) {
            return Err(damaged("unknown format"));
        }
        let mut take = |key: &str| all.get_mut(key).map(Value::take).unwrap_or_default();
        Ok(Self {
            revision: serde_json::from_value(take("revision"))
                .map_err(|e| damaged(&e.to_string()))?,
            rules: serde_json::from_value(take("rules")).map_err(|e| damaged(&e.to_string()))?,
            ssh_ports: serde_json::from_value(take("ssh_ports"))
                .map_err(|e| damaged(&e.to_string()))?,
        })
    }

    /// Replaces the file in one step, so a crash leaves the old or the new
    /// rules and never half of them.
    pub(super) fn store(&self, dir: &Path) -> std::io::Result<()> {
        let text = json!({
            "format": FORMAT,
            "revision": self.revision,
            "rules": self.rules,
            "ssh_ports": self.ssh_ports,
        })
        .to_string();
        let staged = dir.join(".rules.json.new");
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&staged)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&staged, dir.join(FILE))?;
        File::open(dir)?.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn round_trip_and_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("fw");
        let _lock = lock(&dir).unwrap();
        assert_eq!(Saved::load(&dir).unwrap(), Saved::default());
        let saved = Saved {
            revision: 7,
            rules: FirewallRules {
                enabled: true,
                ..FirewallRules::default()
            },
            ssh_ports: vec![22, 2222],
        };
        saved.store(&dir).unwrap();
        assert_eq!(Saved::load(&dir).unwrap(), saved);
        for (path, mode) in [(dir.clone(), 0o700), (dir.join(FILE), 0o600)] {
            let have = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(have, mode, "{}", path.display());
        }
    }

    #[test]
    fn a_damaged_file_is_an_error_and_not_an_empty_rule_set() {
        let tmp = tempfile::tempdir().unwrap();
        for text in ["", "{}", "{\"format\":2}", "{\"format\":1,\"revision\":1}"] {
            std::fs::write(tmp.path().join(FILE), text).unwrap();
            assert!(Saved::load(tmp.path()).is_err(), "{text:?}");
        }
    }
}
