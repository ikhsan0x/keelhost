//! A helper whose volumes look mounted without loop devices or root.

use std::time::Duration;

use keelhost_helper::volume::{VolumeConfig, VolumeOwner};

use crate::{Harness, current_gid, current_uid};

/// A helper with a fake mount table and a fake /sys/block, so a mounted
/// volume can be simulated without root.
#[derive(Debug)]
pub struct VolumeEnv {
    pub h: Harness,
    pub dir: std::path::PathBuf,
    pub root: std::path::PathBuf,
}

impl VolumeEnv {
    pub fn start() -> Self {
        Self::start_with(|_| {})
    }

    /// Like `start`, with a hook to adjust the volume config.
    pub fn start_with(adjust: impl FnOnce(&mut VolumeConfig)) -> Self {
        let mut paths = None;
        let h = Harness::start_with(None, vec![], |c| {
            use std::os::unix::fs::PermissionsExt;
            let root = c.build_dir.parent().unwrap().to_path_buf();
            let dir = root.join("volumes");
            std::fs::create_dir(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o711)).unwrap();
            std::fs::write(root.join("mountinfo"), "").unwrap();
            std::fs::create_dir(root.join("block")).unwrap();
            // These tests connect once per request, faster than a busy machine
            // notices that the connections before are closed.
            c.max_connections = 64;
            let mut v = VolumeConfig::new(dir.clone());
            v.dir_owner = current_uid();
            v.owner = VolumeOwner::Fixed {
                uid: current_uid(),
                gid: current_gid(),
            };
            v.mount_timeout = Duration::from_millis(300);
            v.min_free_bytes = 0;
            v.mountinfo = root.join("mountinfo");
            v.sys_block = root.join("block");
            v.used_bytes = |_| Ok(1);
            v.transfer_wait = Duration::from_secs(10);
            adjust(&mut v);
            c.volumes = Some(v);
            paths = Some((dir, root));
        });
        let (dir, root) = paths.unwrap();
        VolumeEnv { h, dir, root }
    }

    /// Creates `app`'s volume and marks it mounted. Returns its `data/`.
    pub fn mounted(&self, app: &str, n: u32) -> std::path::PathBuf {
        std::fs::create_dir_all(self.dir.join("images")).unwrap();
        let image = self.image(app);
        std::fs::write(&image, "image").unwrap();
        self.fake_mount(app, n, &image);
        self.dir.join("mnt").join(app).join("data")
    }

    pub fn image(&self, app: &str) -> std::path::PathBuf {
        self.dir.join("images").join(format!("{app}.img"))
    }

    /// Pretends `keelhost-volumes.service` mounted `app`'s image from
    /// /dev/loop<n>, with `backing` as the loop device's file.
    pub fn fake_mount(&self, app: &str, n: u32, backing: &std::path::Path) {
        let mount = self.dir.join("mnt").join(app);
        std::fs::create_dir_all(mount.join("data")).unwrap();
        let line = format!(
            "90 29 7:{n} / {} rw,nosuid,nodev,noexec,noatime - ext4 /dev/loop{n} rw\n",
            mount.display()
        );
        let table = self.root.join("mountinfo");
        let mut all = std::fs::read_to_string(&table).unwrap();
        all.push_str(&line);
        std::fs::write(&table, all).unwrap();
        let sys = self
            .root
            .join("block")
            .join(format!("loop{n}"))
            .join("loop");
        std::fs::create_dir_all(&sys).unwrap();
        std::fs::write(sys.join("backing_file"), format!("{}\n", backing.display())).unwrap();
    }
}
