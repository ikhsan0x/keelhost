//! Growing and deleting a volume for real (ADR-0030): mkfs.ext4, loop
//! mounts, an online resize and an unmount. Ignored by default, because it
//! needs root with CAP_SYS_ADMIN and CAP_SYS_RESOURCE, loop devices and
//! about 1 GiB of disk, which containers rarely have:
//!
//!   KEELHOST_TEST_VOLUMES=1 cargo test -p keelhost-tests --test volume_disk -- --ignored
//!
//! With `KEELHOST_TEST_VOLUMES=/var/lib/keelhost-volumes` it uses that
//! directory and leaves the mounting to `keelhost-volumes.service`, which
//! has to be installed with its path unit. So it also tries the units.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use keelhost_helper::volume::{
    Tools, VolumeConfig, VolumeError, VolumeId, VolumeOwner, Volumes, mount_all, paths, sync_path,
};
use kh_protocol::{AppName, VolumeKind};

const MIB: u64 = 1024 * 1024;

/// Stands in for the path unit: runs what the service runs when asked.
struct Service {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Service {
    fn start(config: VolumeConfig) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut seen = String::new();
            while !done.load(Ordering::Relaxed) {
                let asked = std::fs::read_to_string(sync_path(&config.dir)).unwrap_or_default();
                if asked != seen {
                    seen = asked;
                    mount_all(&config, &Tools::default()).unwrap();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn fill(path: &Path, mib: u64, byte: u8) -> std::io::Result<File> {
    let mut file = OpenOptions::new().create_new(true).write(true).open(path)?;
    let chunk = vec![byte; MIB as usize];
    for _ in 0..mib {
        file.write_all(&chunk)?;
    }
    file.sync_all()?;
    Ok(file)
}

/// Whether e2fsck finds nothing to repair in an image that is not mounted.
fn is_clean(image: &Path) -> bool {
    let out = Command::new("e2fsck").arg("-fn").arg(image).output();
    out.unwrap().status.success()
}

fn uid() -> u32 {
    rustix::process::getuid().as_raw()
}

#[test]
#[ignore = "needs root, loop devices and KEELHOST_TEST_VOLUMES"]
fn a_volume_grows_in_use_and_goes_away_only_when_nothing_has_it() {
    let Ok(wanted) = std::env::var("KEELHOST_TEST_VOLUMES") else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let units = wanted.starts_with('/');
    let dir = if units {
        PathBuf::from(&wanted)
    } else {
        tmp.path().join("volumes")
    };
    if !units {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o711).create(&dir).unwrap();
    }
    let mut config = VolumeConfig::new(dir.clone());
    config.dir_owner = uid();
    config.owner = VolumeOwner::Fixed {
        uid: 100_000,
        gid: 100_000,
    };
    let _service = (!units).then(|| Service::start(config.clone()));
    let volumes = Volumes::new(config);
    let id = VolumeId::new(&AppName::parse("grow-test").unwrap(), VolumeKind::App);
    let p = paths(&dir, &id);

    let (created, size) = volumes.ensure(&id, 64).unwrap();
    assert!(created);
    assert_eq!(size, 64 * MIB);
    let old = p.data.join("old");
    drop(fill(&old, 20, 7).unwrap());
    assert!(
        fill(&p.data.join("too-much"), 100, 1).is_err(),
        "it is full"
    );
    std::fs::remove_file(p.data.join("too-much")).unwrap();

    // Something keeps writing while it grows.
    let writing = Arc::new(AtomicBool::new(true));
    let writer = {
        let (writing, path) = (writing.clone(), p.data.join("log"));
        std::thread::spawn(move || {
            let mut file = File::create(path).unwrap();
            let mut lines = 0u32;
            while writing.load(Ordering::Relaxed) {
                writeln!(file, "{lines}").unwrap();
                file.sync_data().unwrap();
                lines += 1;
            }
            lines
        })
    };
    assert_eq!(volumes.grow(&id, 300).unwrap(), 300 * MIB);
    writing.store(false, Ordering::Relaxed);
    let lines = writer.join().unwrap();
    let log = std::fs::read_to_string(p.data.join("log")).unwrap();
    assert_eq!(log.lines().count() as u32, lines);
    assert_eq!(log.lines().last().unwrap(), (lines - 1).to_string());
    assert_eq!(std::fs::read(&old).unwrap(), vec![7u8; 20 * MIB as usize]);

    let fs = rustix::fs::statvfs(&p.data).unwrap();
    let total = fs.f_blocks * fs.f_frsize;
    assert!(total > 270 * MIB, "the filesystem has only {total} bytes");
    drop(fill(&p.data.join("new"), 200, 9).unwrap());
    // Asking again changes nothing, and it never shrinks.
    assert_eq!(volumes.grow(&id, 300).unwrap(), 300 * MIB);
    assert!(matches!(
        volumes.grow(&id, 299),
        Err(VolumeError::TooSmall { .. })
    ));

    // The kernel does not unmount what is in use, so nothing is lost.
    let open = File::open(&old).unwrap();
    let refused = volumes.destroy(&id).unwrap_err();
    assert!(volumes.is_mounted(&id).unwrap(), "{refused}");
    assert_eq!(std::fs::read(&old).unwrap().len() as u64, 20 * MIB);
    drop(open);

    // Not damaged, seen from outside; then mounted again as after a boot.
    // Not with the units: their mounts belong to another namespace.
    if !units {
        let status = Command::new("umount").arg(&p.mount).status().unwrap();
        assert!(status.success());
        assert!(is_clean(&p.image));
        assert_eq!(volumes.ensure(&id, 64).unwrap(), (false, 300 * MIB));
        assert_eq!(std::fs::read(&old).unwrap().len() as u64, 20 * MIB);
    }

    assert!(volumes.destroy(&id).unwrap());
    assert!(!p.image.exists() && !p.mount.exists());
    assert_eq!(std::fs::read_dir(dir.join("images")).unwrap().count(), 0);
    assert!(!volumes.destroy(&id).unwrap(), "it is already gone");
}
