use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc::RecvTimeoutError;

use super::super::{VolumeKind, sync_path};
use super::*;
use kh_protocol::AppName;

const MIB: u64 = 1024 * 1024;

/// A volume directory whose mounts, devices and programs are made up. The
/// programs write down how they were called.
struct Fake {
    root: tempfile::TempDir,
    config: VolumeConfig,
    tools: Tools,
}

impl Fake {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let at = |p: &str| root.path().join(p);
        for dir in ["v", "block", "dev", "bin"] {
            std::fs::create_dir(at(dir)).unwrap();
        }
        std::fs::set_permissions(at("v"), PermissionsExt::from_mode(0o711)).unwrap();
        std::fs::write(at("mountinfo"), "").unwrap();
        let mut config = VolumeConfig::new(at("v"));
        config.dir_owner = rustix::process::getuid().as_raw();
        config.mountinfo = at("mountinfo");
        config.sys_block = at("block");
        prepare(&config.dir, config.dir_owner).unwrap();
        let tools = Tools {
            mount: at("bin/mount"),
            umount: at("bin/umount"),
            losetup: at("bin/losetup"),
            resize2fs: at("bin/resize2fs"),
            dev: at("dev"),
        };
        let fake = Self {
            root,
            config,
            tools,
        };
        for tool in ["mount", "umount", "losetup", "resize2fs"] {
            fake.program(tool, "");
        }
        fake
    }

    /// Replaces a program: it notes its call, then does `then`.
    fn program(&self, name: &str, then: &str) {
        let path = self.root.path().join("bin").join(name);
        let log = self.root.path().join("log");
        let text = format!(
            "#!/bin/sh\necho {name} \"$@\" >> {}\n{then}\n",
            log.display()
        );
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
    }

    fn calls(&self) -> Vec<String> {
        let log = self.root.path().join("log");
        let root = format!("{}/", self.root.path().display());
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(|l| l.replace(&root, ""))
            .collect()
    }

    fn image(&self, name: &str, len: u64) -> PathBuf {
        let path = self.config.dir.join("images").join(format!("{name}.img"));
        std::fs::File::create(&path).unwrap().set_len(len).unwrap();
        path
    }

    /// Loop device `n` with `backing` behind it, mounted for `name`.
    fn mounted(&self, name: &str, n: u32, backing: &str, device_len: u64, fs_len: u64) {
        let mut table = std::fs::read_to_string(&self.config.mountinfo).unwrap();
        let point = self.config.dir.join("mnt").join(name);
        std::fs::create_dir_all(&point).unwrap();
        table.push_str(&format!(
            "9 2 7:{n} / {} rw - ext4 /dev/loop{n} rw\n",
            point.display()
        ));
        std::fs::write(&self.config.mountinfo, table).unwrap();
        let block = self.config.sys_block.join(format!("loop{n}"));
        std::fs::create_dir_all(block.join("loop")).unwrap();
        std::fs::write(block.join("loop/backing_file"), format!("{backing}\n")).unwrap();
        std::fs::write(block.join("size"), format!("{}\n", device_len / 512)).unwrap();
        self.superblock(n, fs_len);
    }

    fn superblock(&self, n: u32, fs_len: u64) {
        let mut disk = vec![0u8; 1024];
        disk.extend(superblock(fs_len));
        std::fs::write(self.tools.dev.join(format!("loop{n}")), disk).unwrap();
    }

    fn run(&self) -> (usize, Report) {
        let failed = mount_all(&self.config, &self.tools).unwrap();
        (failed, Report::read(&self.config.dir).unwrap())
    }
}

/// An ext4 superblock with 4 KiB blocks and the 64-bit feature.
fn superblock(fs_len: u64) -> [u8; 1024] {
    let mut b = [0u8; 1024];
    let blocks = fs_len / 4096;
    b[0x4..0x8].copy_from_slice(&(blocks as u32).to_le_bytes());
    b[0x18] = 2;
    b[0x38..0x3a].copy_from_slice(&[0x53, 0xef]);
    b[0x60] = 0x80;
    b[0x150..0x154].copy_from_slice(&((blocks >> 32) as u32).to_le_bytes());
    b
}

#[test]
fn the_superblock_says_how_large_it_is() {
    for len in [64 * MIB, 1 << 40, 17 << 44] {
        assert_eq!(parse_superblock(&superblock(len)), Some(len));
    }
    // Without the 64-bit feature the high half means nothing.
    let mut old = superblock(17 << 44);
    old[0x60] = 0;
    assert_eq!(parse_superblock(&old), Some(0));
    let mut other = superblock(MIB);
    other[0x38] = 0;
    assert_eq!(parse_superblock(&other), None);
    let mut absurd = superblock(MIB);
    absurd[0x18] = 40;
    assert_eq!(parse_superblock(&absurd), None);
}

#[test]
fn a_volume_grows_to_fill_its_image() {
    let f = Fake::new();
    let image = f.image("blog", 8 * MIB);
    f.mounted("blog", 3, image.to_str().unwrap(), 4 * MIB, 4 * MIB);
    let (failed, _) = f.run();
    assert_eq!(failed, 0);
    assert_eq!(f.calls(), ["losetup -c dev/loop3", "resize2fs dev/loop3"]);

    // Interrupted between the two steps: only the second is left.
    let f = Fake::new();
    let image = f.image("blog", 8 * MIB);
    f.mounted("blog", 3, image.to_str().unwrap(), 8 * MIB, 4 * MIB);
    f.run();
    assert_eq!(f.calls(), ["resize2fs dev/loop3"]);

    // Nothing to do, and never smaller.
    let f = Fake::new();
    let image = f.image("blog", 8 * MIB);
    f.mounted("blog", 3, image.to_str().unwrap(), 8 * MIB, 8 * MIB);
    let image = f.image("shop.db", 4 * MIB);
    f.mounted("shop.db", 4, image.to_str().unwrap(), 8 * MIB, 8 * MIB);
    f.run();
    assert!(f.calls().is_empty(), "{:?}", f.calls());
}

#[test]
fn only_a_volume_marked_for_deletion_is_unmounted() {
    let f = Fake::new();
    let images = f.config.dir.join("images");
    let at = |name: &str| images.join(name).display().to_string();
    // Renamed by the helper, and one whose file is gone already.
    f.mounted("blog", 1, &at("blog.img.deleted"), MIB, MIB);
    f.mounted("wiki.db", 2, &at("wiki.db.img.deleted (deleted)"), MIB, MIB);
    // Gone or strange for any other reason: someone should look at it.
    f.mounted("shop", 3, &at("shop.img (deleted)"), MIB, MIB);
    f.mounted("docs", 4, &at("blog.img.deleted"), MIB, MIB);
    f.mounted("caddy", 5, &at("caddy.img.deleted"), MIB, MIB);
    f.mounted("news", 6, "/srv/news.img.deleted", MIB, MIB);
    f.run();
    assert_eq!(f.calls(), ["umount v/mnt/blog", "umount v/mnt/wiki.db"]);
}

#[test]
fn failures_are_reported_by_volume_and_do_not_stop_the_others() {
    let f = Fake::new();
    f.image("aaa", MIB);
    let image = f.image("blog", 8 * MIB);
    f.mounted("blog", 3, image.to_str().unwrap(), 8 * MIB, 4 * MIB);
    f.image("shop", MIB);
    f.program(
        "mount",
        "case \"$*\" in *aaa*) echo 'wrong fs' >&2; exit 32;; esac",
    );
    f.program("resize2fs", "echo 'Permission denied' >&2; exit 1");
    std::fs::write(sync_path(&f.config.dir), "42\n").unwrap();
    let (failed, report) = f.run();
    assert_eq!((failed, report.token.as_str()), (2, "42"));
    assert!(report.failed["aaa"].contains("wrong fs"));
    assert!(report.failed["blog"].contains("Permission denied"));
    // The others got their turn.
    assert!(f.calls().iter().any(|c| c.contains("images/shop.img")));
}

#[test]
fn a_request_that_comes_in_meanwhile_is_answered_too() {
    let f = Fake::new();
    let sync = sync_path(&f.config.dir);
    std::fs::write(&sync, "1\n").unwrap();
    f.image("blog", MIB);
    f.program(
        "mount",
        &format!("grep -q 1 {0} && echo 2 > {0}; exit 0", sync.display()),
    );
    let (_, report) = f.run();
    assert_eq!(report.token, "2");
    assert_eq!(f.calls().len(), 2);
}

/// The helper's side: it gives the image back if the volume stays mounted.
#[test]
fn a_volume_that_stays_mounted_is_not_deleted() {
    let f = Fake::new();
    let image = f.image("blog", MIB);
    f.mounted("blog", 1, image.to_str().unwrap(), MIB, MIB);
    let app = AppName::parse("blog").unwrap();
    let id = VolumeId::new(&app, VolumeKind::App);
    let mut config = f.config.clone();
    config.mount_timeout = std::time::Duration::from_millis(200);
    let impatient = Volumes::new(config);
    assert!(impatient.destroy(&id).is_err(), "the service is not there");
    assert!(image.exists());
    // It answers, but the volume is still in the mount table. It goes on
    // until it is told to stop, however slow this machine is.
    let volumes = Volumes::new(f.config.clone());
    let dir = f.config.dir.clone();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let service = std::thread::spawn(move || {
        let pause = std::time::Duration::from_millis(5);
        while stopped.recv_timeout(pause) == Err(RecvTimeoutError::Timeout) {
            let token = requested(&dir);
            Report {
                token,
                ..Report::default()
            }
            .write(&dir)
            .unwrap();
        }
    });
    let refused = volumes.destroy(&id).unwrap_err();
    assert!(refused.to_string().contains("still mounted"), "{refused}");
    assert!(image.exists());
    drop(stop);
    service.join().unwrap();

    // Not mounted: nothing to wait for.
    std::fs::write(&f.config.mountinfo, "").unwrap();
    assert!(volumes.destroy(&id).unwrap());
    assert!(!image.exists() && !doomed_path(&image).exists());
    assert!(!f.config.dir.join("mnt/blog").exists());
    assert!(!volumes.destroy(&id).unwrap());
    // What an earlier try left behind goes too.
    std::fs::write(doomed_path(&image), "x").unwrap();
    assert!(volumes.destroy(&id).unwrap());
    assert!(!doomed_path(&image).exists());
}
