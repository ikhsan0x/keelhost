//! Security regression tests for what frees disk space on the helper
//! socket (ADR-0030, ADR-0031): a volume or an image that anything uses
//! survives whatever the panel asks for, and so does everything on the
//! server that is not Keelhost's.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use keelhost_tests::{Harness, VolumeEnv};
use kh_protocol::{
    AppName, CleanImages, DestroyVolume, EnsureVolume, ErrorCode, ImageDigest, ImageRef, OkDetail,
    Operation, Outcome, Request, VolumeKind,
};
use serde_json::{Value, json};

const MIB: u64 = 1024 * 1024;

fn app(name: &str) -> AppName {
    AppName::parse(name).unwrap()
}

fn grow(name: &str, size_mib: u32) -> Operation {
    Operation::VolumeGrow(EnsureVolume {
        app: app(name),
        kind: VolumeKind::App,
        size_mib,
    })
}

fn destroy(name: &str, kind: VolumeKind) -> Operation {
    Operation::VolumeDestroy(DestroyVolume {
        app: app(name),
        kind,
    })
}

fn call(h: &Harness, op: Operation) -> Result<OkDetail, (ErrorCode, String)> {
    match h.call(&Request::new(5, op)).unwrap().outcome {
        Outcome::Ok(detail) => Ok(detail),
        Outcome::Err { code, message } => Err((code, message)),
    }
}

/// Answers the helper's requests as `keelhost-volumes.service` would, and
/// unmounts what was renamed for deletion.
struct Service {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Service {
    fn start(env: &VolumeEnv, unmounts: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (dir, root, stopped) = (env.dir.clone(), env.root.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
                let Ok(token) = std::fs::read_to_string(dir.join(".sync")) else {
                    continue;
                };
                if unmounts {
                    unmount_doomed(&dir, &root);
                }
                let report = json!({ "token": token.trim(), "failed": {} }).to_string();
                std::fs::write(dir.join(".synced.new"), report).unwrap();
                std::fs::rename(dir.join(".synced.new"), dir.join(".synced")).unwrap();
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
        let _ = self.thread.take().unwrap().join();
    }
}

fn unmount_doomed(dir: &Path, root: &Path) {
    let table = std::fs::read_to_string(root.join("mountinfo")).unwrap();
    let kept: String = table
        .lines()
        .filter(|line| {
            let point = Path::new(line.split(' ').nth(4).unwrap());
            let name = point.file_name().unwrap().to_str().unwrap();
            !dir.join("images")
                .join(format!("{name}.img.deleted"))
                .exists()
        })
        .map(|l| format!("{l}\n"))
        .collect();
    if kept != table {
        std::fs::write(root.join("mountinfo"), kept).unwrap();
    }
}

fn container(env: &VolumeEnv, name: &str, source: &Path, running: bool) {
    let create = json!({"Labels": {}, "Image": "nginx", "HostConfig": {"Mounts": [
        {"Type": "bind", "Source": source, "Target": "/data"}]}});
    let mut docker = env.h.docker.state.lock().unwrap();
    docker.containers.insert(name.into(), (create, running));
}

#[test]
fn a_volume_that_any_container_has_is_not_deleted() {
    let env = VolumeEnv::start();
    let _service = Service::start(&env, true);
    let data = env.mounted("blog", 1);
    std::fs::write(data.join("photo"), "x").unwrap();
    // Stopped, and not even made by Keelhost.
    container(&env, "backup-tool", &data, false);
    let (code, message) = call(&env.h, destroy("blog", VolumeKind::App)).unwrap_err();
    assert_eq!(code, ErrorCode::Conflict);
    assert!(message.contains("backup-tool"), "{message}");
    assert!(env.image("blog").exists() && data.join("photo").exists());

    env.h.docker.state.lock().unwrap().containers.clear();
    let gone = call(&env.h, destroy("blog", VolumeKind::App)).unwrap();
    assert_eq!(gone, OkDetail::VolumeDestroyed { existed: true });
    assert!(!env.image("blog").exists());
    let again = call(&env.h, destroy("blog", VolumeKind::App)).unwrap();
    assert_eq!(again, OkDetail::VolumeDestroyed { existed: false });
}

#[test]
fn deleting_one_volume_leaves_its_neighbours_alone() {
    let env = VolumeEnv::start();
    let _service = Service::start(&env, true);
    for (n, name) in ["blog", "blog.db", "blog2"].into_iter().enumerate() {
        env.mounted(name, n as u32);
    }
    call(&env.h, destroy("blog", VolumeKind::Database)).unwrap();
    assert!(env.image("blog").exists() && !env.image("blog.db").exists());
    call(&env.h, destroy("blog", VolumeKind::App)).unwrap();
    assert!(!env.image("blog").exists() && env.image("blog2").exists());
    // Reserved names have no volume.
    let refused = call(&env.h, destroy("caddy", VolumeKind::App)).unwrap_err();
    assert_eq!(refused.0, ErrorCode::InvariantViolation);
}

#[test]
fn a_volume_that_stays_mounted_keeps_its_data() {
    let env = VolumeEnv::start();
    let _service = Service::start(&env, false);
    env.mounted("blog", 1);
    let (code, message) = call(&env.h, destroy("blog", VolumeKind::App)).unwrap_err();
    assert_eq!(code, ErrorCode::Conflict, "{message}");
    assert!(env.image("blog").exists());
    assert!(!env.dir.join("images/blog.img.deleted").exists());
}

#[test]
fn a_volume_only_grows_and_only_within_the_disk() {
    let env = VolumeEnv::start_with(|v| v.min_free_bytes = 0);
    let _service = Service::start(&env, false);
    env.mounted("blog", 1);
    std::fs::write(env.image("blog"), vec![7u8; 65 * MIB as usize]).unwrap();
    let len = || std::fs::metadata(env.image("blog")).unwrap().len();

    let (code, message) = call(&env.h, grow("blog", 64)).unwrap_err();
    assert_eq!(code, ErrorCode::Conflict);
    assert!(message.contains("cannot shrink"), "{message}");
    assert_eq!(len(), 65 * MIB);
    // 1 TiB is a valid size, but more than this disk has.
    let (code, message) = call(&env.h, grow("blog", 1_048_576)).unwrap_err();
    assert_eq!(code, ErrorCode::Conflict);
    assert!(message.contains("not enough disk space"), "{message}");
    assert_eq!(len(), 65 * MIB);
    let (code, _) = call(&env.h, grow("shop", 100)).unwrap_err();
    assert_eq!(code, ErrorCode::NotFound);
    assert!(!env.image("shop").exists());

    let grown = OkDetail::VolumeReady {
        created: false,
        size_bytes: 70 * MIB,
    };
    assert_eq!(call(&env.h, grow("blog", 70)).unwrap(), grown);
    assert_eq!(len(), 70 * MIB);
    // Once more finishes what was interrupted, and changes nothing else.
    assert_eq!(call(&env.h, grow("blog", 70)).unwrap(), grown);

    // A deploy that still asks for the old size gets the volume as it is.
    let ensure = |size_mib| {
        Operation::VolumeEnsure(EnsureVolume {
            app: app("blog"),
            kind: VolumeKind::App,
            size_mib,
        })
    };
    assert_eq!(call(&env.h, ensure(65)).unwrap(), grown);
    assert_eq!(call(&env.h, ensure(71)).unwrap_err().0, ErrorCode::Conflict);
}

#[test]
fn a_link_in_place_of_an_image_is_never_enlarged() {
    let env = VolumeEnv::start();
    let _service = Service::start(&env, false);
    env.mounted("blog", 1);
    let target = env.root.join("precious");
    std::fs::write(&target, "x").unwrap();
    std::fs::remove_file(env.image("blog")).unwrap();
    std::os::unix::fs::symlink(&target, env.image("blog")).unwrap();
    assert!(call(&env.h, grow("blog", 64)).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"x");
}

fn id(n: u8) -> String {
    format!("sha256:{n:064x}")
}

fn image(n: u8, tag: &str, app: Option<&str>) -> Value {
    let repo = tag.rsplit_once(':').map_or(tag, |(r, _)| r);
    json!({
        "Id": id(n),
        "RepoTags": [tag],
        "RepoDigests": match app { None => json!([format!("{repo}@{}", id(n))]), Some(_) => json!([]) },
        "Labels": app.map(|a| json!({"keelhost.managed": "true", "keelhost.app": a})),
        "Size": 100,
        "SharedSize": 0,
    })
}

fn clean(keep: &[u8], drop: &[ImageRef], dry_run: bool) -> Operation {
    Operation::DockerCleanImages(CleanImages {
        keep: keep
            .iter()
            .map(|n| ImageDigest::parse(&id(*n)).unwrap())
            .collect(),
        drop: drop.to_vec(),
        dry_run,
    })
}

#[test]
fn cleaning_up_takes_only_what_keelhost_no_longer_needs() {
    let h = Harness::start(None, vec![]);
    let pinned = |n: u8, repo: &str| {
        let digest = ImageDigest::parse(&id(n)).unwrap();
        ImageRef::parse(repo).unwrap().pinned_to(&digest)
    };
    {
        let mut docker = h.docker.state.lock().unwrap();
        docker.images = vec![
            image(1, "keelhost.invalid/blog:1", Some("blog")),
            image(2, "keelhost.invalid/blog:2", Some("blog")),
            image(3, "keelhost.invalid/blog:3", Some("blog")),
            image(4, "nginx:1.27", None),
            image(5, "postgres:18-alpine", None),
            image(6, "portainer/portainer:latest", None),
        ];
        let uses = |n: u8| json!({"Labels": {}, "Image": id(n), "HostConfig": {}});
        docker.containers.insert("live".into(), (uses(3), true));
        docker.containers.insert("stopped".into(), (uses(5), false));
    }
    let drop = [pinned(4, "nginx"), pinned(5, "postgres")];
    let counted = call(&h, clean(&[2], &drop, true)).unwrap();
    let left = |h: &Harness| h.docker.state.lock().unwrap().images.len();
    let OkDetail::ImagesCleaned {
        removed,
        freed_bytes,
        images,
        total_bytes,
    } = counted
    else {
        panic!("{counted:?}");
    };
    assert_eq!(
        (removed, freed_bytes, images, total_bytes),
        (2, 200, 6, 600)
    );
    assert_eq!(left(&h), 6, "counting removes nothing");
    let asked = |h: &Harness| h.docker.requests().iter().any(|r| r.method == "DELETE");
    assert!(!asked(&h));

    let done = call(&h, clean(&[2], &drop, false)).unwrap();
    assert_eq!(
        done,
        OkDetail::ImagesCleaned {
            removed: 2,
            freed_bytes: 200,
            images: 4,
            total_bytes: 400,
        }
    );
    let docker = h.docker.state.lock().unwrap();
    let ids: Vec<_> = docker.images.iter().map(|i| i["Id"].clone()).collect();
    assert_eq!(ids, [id(2), id(3), id(5), id(6)]);
}

#[test]
fn a_cleanup_names_pulled_images_by_digest_only() {
    let h = Harness::start(None, vec![]);
    let digest = ImageDigest::parse(&id(1)).unwrap();
    for bad in [
        ImageRef::parse("nginx:1.27").unwrap(),
        ImageRef::built(&app("blog"), &digest),
    ] {
        let refused = call(&h, clean(&[], &[bad], false)).unwrap_err();
        assert_eq!(refused.0, ErrorCode::InvariantViolation);
    }
    assert!(h.docker.requests().is_empty());
}
