//! Security regression tests for the helper and the process umask.
//!
//! The helper used to narrow the process-wide umask to 0o177 while it
//! bound its socket. Any directory another thread created at that moment
//! lost its search bit. In `helper_security`, where many helpers run as
//! threads of one process, a volume created during another test's bind
//! got `images/` and `mnt/` as 0o600, the next step failed with EACCES and
//! `volume.ensure` returned `Internal` (a rare CI failure). A systemd unit
//! with a strict `UMask=` would break volumes the same way.
//!
//! This is its own test binary because the umask is process-wide: the
//! tests here set it, or watch it, without racing other test files.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use keelhost_helper::volume::{VolumeConfig, VolumeError, VolumeId, VolumeOwner, Volumes};
use keelhost_helper::{Config, Server};
use keelhost_tests::{current_gid, current_uid};
use kh_protocol::AppName;
use kh_protocol::VolumeKind;
use rustix::fs::Mode;

/// The two tests here touch or watch the process umask, so they run one
/// at a time.
static UMASK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn mode(path: &std::path::Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn volume_directories_keep_their_modes_under_a_narrow_umask() {
    let _serial = UMASK.lock().unwrap_or_else(|e| e.into_inner());
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("volumes");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o711)).unwrap();
    std::fs::write(root.path().join("mountinfo"), "").unwrap();
    std::fs::create_dir(root.path().join("block")).unwrap();
    let mut config = VolumeConfig::new(dir.clone());
    config.dir_owner = current_uid();
    config.owner = VolumeOwner::Fixed {
        uid: current_uid(),
        gid: current_gid(),
    };
    config.mount_timeout = Duration::from_millis(200);
    config.min_free_bytes = 0;
    config.mountinfo = root.path().join("mountinfo");
    config.sys_block = root.path().join("block");
    let volumes = Volumes::new(config);
    let app = AppName::parse("blog").unwrap();

    // The same umask the helper uses while it binds its socket.
    let old = rustix::process::umask(Mode::from_raw_mode(0o177));
    let result = volumes.ensure(&VolumeId::new(&app, VolumeKind::App), 64);
    rustix::process::umask(old);

    // Nothing mounts the image here, so the only expected failure is the
    // wait for the mount unit; any I/O error means a mode was lost.
    assert!(
        matches!(result, Err(VolumeError::NotMounted(_))),
        "{result:?}"
    );
    assert_eq!(mode(&dir.join("images")), 0o700);
    assert_eq!(mode(&dir.join("mnt")), 0o711);
    assert_eq!(mode(&dir.join("mnt").join("blog")), 0o755);
    assert_eq!(mode(&dir.join("images").join("blog.img")), 0o600);
}

#[test]
fn binding_the_socket_never_changes_the_umask_other_threads_see() {
    let _serial = UMASK.lock().unwrap_or_else(|e| e.into_inner());
    let root = tempfile::tempdir().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    // Another thread keeps creating 0o755 directories while the helper
    // binds its socket again and again.
    let watcher = {
        let stop = Arc::clone(&stop);
        let dir = root.path().join("watch");
        std::fs::create_dir(&dir).unwrap();
        std::thread::spawn(move || {
            let mut bad = Vec::new();
            let mut n = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let d = dir.join(n.to_string());
                std::fs::DirBuilder::new().mode(0o755).create(&d).unwrap();
                let m = mode(&d);
                if m != 0o755 {
                    bad.push(m);
                }
                std::fs::remove_dir(&d).unwrap();
                n = n.wrapping_add(1);
            }
            bad
        })
    };
    let server = Server::new(Config {
        socket_path: root.path().join("helper.sock"),
        ..Config::default()
    });
    for _ in 0..300 {
        drop(server.bind().unwrap());
    }
    stop.store(true, Ordering::Relaxed);
    let bad = watcher.join().unwrap();
    assert!(
        bad.is_empty(),
        "{} directories lost mode bits while the socket was bound: {:o}",
        bad.len(),
        bad[0]
    );
    // The socket itself still ends with the configured mode.
    assert_eq!(mode(&root.path().join("helper.sock")), 0o660);
    // No staging leftovers next to it.
    let mut names: Vec<_> = std::fs::read_dir(root.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["helper.sock", "watch"]);
}
