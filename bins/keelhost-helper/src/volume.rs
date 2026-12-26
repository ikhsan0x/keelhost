//! App volumes: one fixed-size ext4 image per app, loop-mounted on the
//! host and bind-mounted into that app's containers only.
//!
//! The size of the image is the app's disk quota: a full volume returns
//! `ENOSPC` to the app and never fills the host disk. The image is
//! allocated up front (`fallocate`), so volumes cannot overcommit the disk.
//!
//! Layout under the volume directory (root-owned, not writable by
//! anyone else; checked before every use):
//!
//! ```text
//! images/<app>.img      the filesystem image (0600); <app>.db.img for its database
//! mnt/<app>/            its mount point
//! mnt/<app>/data/       what the container sees, owned by the container's root
//! mnt/<app>/.restore/   the new files while a backup is restored (see `restore`)
//! dumps/<app>.dump      the newest dump of its database (see `dumps`)
//! .sync                 written to ask `keelhost-volumes.service` to mount
//! ```
//!
//! The helper creates images but cannot mount them: its unit has no
//! `CAP_SYS_ADMIN` and runs in a private mount namespace, so a mount made
//! there would not reach Docker. Mounting is done by
//! `keelhost-helper mount-volumes`, run by a separate oneshot unit before
//! Docker starts at boot and again whenever `.sync` changes. Every path is
//! derived from the app name; no request names a file.
//!
//! The container side never sees the image's root, only `data/`, so
//! `lost+found` stays out of the way of apps that want an empty directory.
//! While a volume is not mounted, `mnt/<app>/data` does not exist and
//! Docker refuses to start the container instead of writing to the host
//! disk.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use kh_protocol::{AppName, VolumeInfo, VolumeKind};
use rustix::fs::{FallocateFlags, OFlags, ResolveFlags};

use crate::archive::IdBase;
use crate::invariants;

/// Mount options of every volume. `noexec`: a volume holds data, and a
/// program dropped there cannot be run from it.
pub const MOUNT_OPTIONS: &str = "loop,nosuid,nodev,noexec,noatime";

/// The filesystem every volume uses.
pub const FS_TYPE: &str = "ext4";

/// Mode of `data/`: anyone in the container may write, as in `/tmp`. The
/// container's processes may run as any uid, and containers have no
/// `CAP_CHOWN` to fix ownership themselves.
pub const DATA_MODE: u32 = 0o1777;

/// Who owns `data/` on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VolumeOwner {
    /// Root of Docker's user namespace remapping: the first subordinate id
    /// of `dockremap` in these files (`userns-remap: default`).
    DockerRemap { subuid: PathBuf, subgid: PathBuf },
    /// A fixed uid and gid (no remapping, or tests).
    Fixed { uid: u32, gid: u32 },
}

impl Default for VolumeOwner {
    fn default() -> Self {
        VolumeOwner::DockerRemap {
            subuid: PathBuf::from("/etc/subuid"),
            subgid: PathBuf::from("/etc/subgid"),
        }
    }
}

/// The user Docker creates for `userns-remap: default`.
pub const REMAP_USER: &str = "dockremap";

#[derive(Debug, Clone)]
pub struct VolumeConfig {
    pub dir: PathBuf,
    /// Required owner of `dir` (root in production).
    pub dir_owner: u32,
    pub owner: VolumeOwner,
    pub mkfs: PathBuf,
    /// How long `volume.ensure` waits for the mount unit.
    pub mount_timeout: Duration,
    /// Disk space that must stay free after a new volume is allocated,
    /// at least; 5 % of the disk is kept free if that is more.
    pub min_free_bytes: u64,
    /// Where to read the mount table and loop devices (tests may point
    /// these elsewhere).
    pub mountinfo: PathBuf,
    pub sys_block: PathBuf,
    /// A volume that uses at most this much is copied while its app is
    /// paused, for at most this long (see `server::transfer`).
    pub pause_max_bytes: u64,
    pub pause_limit: Duration,
    /// How long a backup or restore of a volume waits for the one before
    /// it, which may still be cleaning up after it broke off.
    pub transfer_wait: Duration,
    /// Tells how many bytes a mounted volume uses (tests replace it: their
    /// volumes are plain directories).
    pub used_bytes: fn(&OwnedFd) -> std::io::Result<u64>,
}

fn used_bytes(mount: &OwnedFd) -> std::io::Result<u64> {
    let st = rustix::fs::fstatvfs(mount)?;
    let blocks = st.f_blocks.saturating_sub(st.f_bfree);
    Ok(blocks.saturating_mul(st.f_frsize))
}

impl VolumeConfig {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            dir_owner: 0,
            owner: VolumeOwner::default(),
            mkfs: PathBuf::from("/usr/sbin/mkfs.ext4"),
            mount_timeout: Duration::from_secs(30),
            min_free_bytes: 1024 * 1024 * 1024,
            mountinfo: PathBuf::from("/proc/self/mountinfo"),
            sys_block: PathBuf::from("/sys/block"),
            pause_max_bytes: 2 * 1024 * 1024 * 1024,
            pause_limit: Duration::from_secs(20),
            transfer_wait: Duration::from_secs(5 * 60),
            used_bytes,
        }
    }
}

#[derive(Debug)]
pub enum VolumeError {
    /// The helper was started without a volume directory.
    Disabled,
    /// The volume directory or something in it is not what the helper
    /// made (wrong owner, writable by others, a symlink, …).
    Unsafe(String),
    /// The volume exists with another size.
    SizeMismatch {
        have: u64,
        want: u64,
    },
    NoSpace {
        need: u64,
        avail: u64,
    },
    /// The image exists but the mount unit has not mounted it.
    NotMounted(String),
    Mkfs(String),
    Io(String),
}

impl std::fmt::Display for VolumeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VolumeError::Disabled => f.write_str("volumes are not enabled on this server"),
            VolumeError::Unsafe(m) => write!(f, "volume directory is unsafe: {m}"),
            VolumeError::SizeMismatch { have, want } => write!(
                f,
                "the volume already exists with {} MiB, not {} MiB; resizing is not supported yet",
                have / MIB,
                want / MIB
            ),
            VolumeError::NoSpace { need, avail } => write!(
                f,
                "not enough disk space for the volume: it needs {} MiB plus the reserve, {} MiB are free",
                need / MIB,
                avail / MIB
            ),
            VolumeError::NotMounted(m) => write!(f, "volume is not mounted: {m}"),
            VolumeError::Mkfs(m) => write!(f, "could not format the volume: {m}"),
            VolumeError::Io(m) => write!(f, "volume I/O error: {m}"),
        }
    }
}

impl std::error::Error for VolumeError {}

const MIB: u64 = 1024 * 1024;

fn io(what: &str, e: impl std::fmt::Display) -> VolumeError {
    VolumeError::Io(format!("{what}: {e}"))
}

/// Names one volume: an app's own, or that of its database.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct VolumeId {
    pub app: AppName,
    pub kind: VolumeKind,
}

/// Ends the name of a database's volume. App names have no dot, so it
/// never looks like the volume of another app.
const DATABASE_SUFFIX: &str = ".db";

impl VolumeId {
    pub fn new(app: &AppName, kind: VolumeKind) -> Self {
        Self {
            app: app.clone(),
            kind,
        }
    }

    /// What its files and directories are called.
    pub fn name(&self) -> String {
        let suffix = match self.kind {
            VolumeKind::App => "",
            VolumeKind::Database => DATABASE_SUFFIX,
        };
        format!("{}{suffix}", self.app.as_str())
    }

    /// Reads an image's file name back; `None` for anything else.
    fn from_image(file: &str) -> Option<Self> {
        let name = file.strip_suffix(".img")?;
        let (app, kind) = match name.strip_suffix(DATABASE_SUFFIX) {
            Some(app) => (app, VolumeKind::Database),
            None => (name, VolumeKind::App),
        };
        let app = AppName::parse(app).ok()?;
        invariants::check_app(&app).ok()?;
        Some(Self { app, kind })
    }
}

/// Paths of one volume. Derived here, never taken from a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumePaths {
    pub image: PathBuf,
    pub mount: PathBuf,
    pub data: PathBuf,
}

pub fn paths(dir: &Path, id: &VolumeId) -> VolumePaths {
    let mount = dir.join("mnt").join(id.name());
    VolumePaths {
        image: dir.join("images").join(format!("{}.img", id.name())),
        data: mount.join("data"),
        mount,
    }
}

/// File whose change asks the mount unit to run.
pub fn sync_path(dir: &Path) -> PathBuf {
    dir.join(".sync")
}

/// Checks that `path` is a real directory (not a symlink) owned by `owner`
/// and writable by nobody else.
pub fn check_dir(path: &Path, owner: u32) -> Result<(), VolumeError> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| VolumeError::Unsafe(format!("{}: {e}", path.display())))?;
    if !meta.file_type().is_dir() {
        return Err(VolumeError::Unsafe(format!(
            "{} is not a directory",
            path.display()
        )));
    }
    if meta.uid() != owner {
        return Err(VolumeError::Unsafe(format!(
            "{} is owned by uid {}, not {owner}",
            path.display(),
            meta.uid()
        )));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(VolumeError::Unsafe(format!(
            "{} is writable by group or others",
            path.display()
        )));
    }
    Ok(())
}

/// Creates the directory `path` with exactly `mode`.
///
/// `mkdir` applies the process umask, which is process-wide: the helper
/// narrows it to 0o177 while it binds its socket, and a unit may set a
/// strict `UMask=`. A directory without its search bit breaks the next
/// step, so the mode is set again on the new directory itself (opened
/// with `O_NOFOLLOW`, never through a path that could be swapped).
fn create_dir_with_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    std::fs::DirBuilder::new().mode(mode).create(path)?;
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )?;
    rustix::fs::fchmod(&fd, rustix::fs::Mode::from_raw_mode(mode))?;
    Ok(())
}

/// Creates `path` with `mode` if missing, then checks it like [`check_dir`].
pub(crate) fn ensure_dir(path: &Path, mode: u32, owner: u32) -> Result<(), VolumeError> {
    match create_dir_with_mode(path, mode) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(io(&format!("creating {}", path.display()), e)),
    }
    check_dir(path, owner)
}

/// Free bytes on the disk of `dir`, and how many of them must stay free.
pub(crate) fn free_and_reserve(dir: &Path, min_free: u64) -> Result<(u64, u64), VolumeError> {
    let stat = rustix::fs::statvfs(dir).map_err(|e| io("statvfs", e))?;
    let total = stat.f_blocks.saturating_mul(stat.f_frsize);
    let free = stat.f_bavail.saturating_mul(stat.f_frsize);
    Ok((free, min_free.max(total / 20)))
}

/// Checks the volume directory and creates `images/` and `mnt/` in it.
pub fn prepare(dir: &Path, owner: u32) -> Result<(), VolumeError> {
    check_dir(dir, owner)?;
    ensure_dir(&dir.join("images"), 0o700, owner)?;
    // Traversable, not listable: the container's remapped root may have
    // to walk to `data/` when Docker sets up the bind mount.
    ensure_dir(&dir.join("mnt"), 0o711, owner)
}

/// Undoes the octal escapes of `/proc/self/mountinfo` (`\040` for space).
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let v = (bytes[i + 1] - b'0') * 64 + (bytes[i + 2] - b'0') * 8 + (bytes[i + 3] - b'0');
            out.push(v);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The source device of the last `fstype` mount at exactly `point`, from
/// the text of a mountinfo file.
pub fn mount_source(mountinfo: &str, point: &Path, fstype: &str) -> Option<String> {
    let want = point.to_str()?;
    let mut found = None;
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let Some(mp) = left.split(' ').nth(4) else {
            continue;
        };
        if unescape(mp) != want {
            continue;
        }
        let mut r = right.split(' ');
        // A later mount at the same point hides the earlier ones.
        found = (r.next() == Some(fstype))
            .then(|| r.next().map(unescape))
            .flatten();
    }
    found
}

/// First subordinate id of `user` in a `/etc/subuid`-style file.
pub fn subid_start(content: &str, user: &str) -> Option<u32> {
    content.lines().find_map(|line| {
        let mut parts = line.trim().split(':');
        (parts.next()? == user).then_some(())?;
        let start: u32 = parts.next()?.parse().ok()?;
        let count: u32 = parts.next()?.parse().ok()?;
        (count >= 65_536).then_some(start)
    })
}

#[derive(Debug)]
pub struct Volumes {
    config: VolumeConfig,
}

impl Volumes {
    pub fn new(config: VolumeConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &VolumeConfig {
        &self.config
    }

    fn owner(&self) -> Result<(u32, u32), VolumeError> {
        match &self.config.owner {
            VolumeOwner::Fixed { uid, gid } => Ok((*uid, *gid)),
            VolumeOwner::DockerRemap { subuid, subgid } => {
                let read = |p: &Path| {
                    std::fs::read_to_string(p).map_err(|e| io(&p.display().to_string(), e))
                };
                let missing = || {
                    VolumeError::Unsafe(format!(
                        "no subordinate id range of at least 65536 for {REMAP_USER}; is Docker's userns-remap on?"
                    ))
                };
                let uid = subid_start(&read(subuid)?, REMAP_USER).ok_or_else(missing)?;
                let gid = subid_start(&read(subgid)?, REMAP_USER).ok_or_else(missing)?;
                Ok((uid, gid))
            }
        }
    }

    /// True when the app's image is mounted at its mount point through a
    /// loop device backed by that same image file.
    pub fn is_mounted(&self, id: &VolumeId) -> Result<bool, VolumeError> {
        let p = paths(&self.config.dir, id);
        let table = std::fs::read_to_string(&self.config.mountinfo)
            .map_err(|e| io("reading the mount table", e))?;
        let Some(source) = mount_source(&table, &p.mount, FS_TYPE) else {
            return Ok(false);
        };
        let Some(loop_name) = source.strip_prefix("/dev/").filter(|n| {
            n.strip_prefix("loop")
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        }) else {
            return Ok(false);
        };
        let backing = self
            .config
            .sys_block
            .join(loop_name)
            .join("loop")
            .join("backing_file");
        let backing = std::fs::read_to_string(&backing).unwrap_or_default();
        Ok(Path::new(backing.trim_end_matches('\n')) == p.image)
    }

    /// Creates the volume if needed and waits until it is mounted.
    /// Returns whether it was created and its size in bytes.
    pub fn ensure(&self, id: &VolumeId, size_mib: u32) -> Result<(bool, u64), VolumeError> {
        let dir = &self.config.dir;
        prepare(dir, self.config.dir_owner)?;
        let p = paths(dir, id);
        let want = u64::from(size_mib) * MIB;
        let created = match std::fs::symlink_metadata(&p.image) {
            Ok(m) if m.file_type().is_file() => {
                if m.len() != want {
                    return Err(VolumeError::SizeMismatch {
                        have: m.len(),
                        want,
                    });
                }
                false
            }
            Ok(_) => {
                return Err(VolumeError::Unsafe(format!(
                    "{} is not a regular file",
                    p.image.display()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.create(id, &p, want)?;
                true
            }
            Err(e) => return Err(io("reading the volume image", e)),
        };
        ensure_dir(&p.mount, 0o755, self.config.dir_owner)?;
        if !self.is_mounted(id)? {
            self.request_sync()?;
            self.wait_mounted(id)?;
        }
        self.check_data(&p)?;
        Ok((created, want))
    }

    fn create(&self, id: &VolumeId, p: &VolumePaths, len: u64) -> Result<(), VolumeError> {
        let dir = &self.config.dir;
        let (avail, reserve) = free_and_reserve(dir, self.config.min_free_bytes)?;
        if avail < len.saturating_add(reserve) {
            return Err(VolumeError::NoSpace { need: len, avail });
        }
        let (uid, gid) = self.owner()?;

        // `data/` is put into the image by mkfs itself (`-d`), owned by
        // the container's root, so nothing has to write into a mounted
        // volume before its app runs.
        let stage = dir.join(format!(".stage-{}", id.name()));
        let tmp = p.image.with_extension("img.tmp");
        let cleanup = || {
            let _ = std::fs::remove_dir_all(&stage);
            let _ = std::fs::remove_file(&tmp);
        };
        cleanup();
        let result = (|| {
            create_dir_with_mode(&stage, 0o700)
                .map_err(|e| io("creating the staging directory", e))?;
            let data = stage.join("data");
            create_dir_with_mode(&data, 0o700)
                .map_err(|e| io("creating the staging directory", e))?;
            std::os::unix::fs::chown(&data, Some(uid), Some(gid))
                .map_err(|e| io("chown of data/", e))?;
            std::fs::set_permissions(&data, std::fs::Permissions::from_mode(DATA_MODE))
                .map_err(|e| io("chmod of data/", e))?;

            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags((OFlags::NOFOLLOW | OFlags::CLOEXEC).bits() as i32)
                .open(&tmp)
                .map_err(|e| io("creating the volume image", e))?;
            rustix::fs::fallocate(&file, FallocateFlags::empty(), 0, len).map_err(|e| {
                if e == rustix::io::Errno::NOSPC {
                    VolumeError::NoSpace { need: len, avail }
                } else {
                    io("allocating the volume image", e)
                }
            })?;
            drop(file);
            self.mkfs(&stage, &tmp)?;
            std::fs::rename(&tmp, &p.image).map_err(|e| io("renaming the volume image", e))
        })();
        cleanup();
        result
    }

    fn mkfs(&self, stage: &Path, image: &Path) -> Result<(), VolumeError> {
        let out = Command::new(&self.config.mkfs)
            .args([
                "-q",
                "-F",
                "-t",
                FS_TYPE,
                "-m",
                "0",
                "-E",
                "root_owner=0:0",
                "-d",
            ])
            .arg(stage)
            .arg(image)
            .env_clear()
            .stdin(Stdio::null())
            .output()
            .map_err(|e| VolumeError::Mkfs(format!("{}: {e}", self.config.mkfs.display())))?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err
            .trim()
            .chars()
            .rev()
            .take(300)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        Err(VolumeError::Mkfs(format!("{}: {tail}", out.status)))
    }

    /// Asks the mount unit to run by changing the sync file.
    pub fn request_sync(&self) -> Result<(), VolumeError> {
        let path = sync_path(&self.config.dir);
        let mut file: File = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::CLOEXEC).bits() as i32)
            .open(&path)
            .map_err(|e| io("writing the sync file", e))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        writeln!(file, "{now}").map_err(|e| io("writing the sync file", e))
    }

    fn wait_mounted(&self, id: &VolumeId) -> Result<(), VolumeError> {
        let deadline = Instant::now() + self.config.mount_timeout;
        loop {
            if self.is_mounted(id)? {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(VolumeError::NotMounted(format!(
                    "{} was not mounted within {} s; check keelhost-volumes.service",
                    id.name(),
                    self.config.mount_timeout.as_secs()
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn check_data(&self, p: &VolumePaths) -> Result<(), VolumeError> {
        match std::fs::symlink_metadata(&p.data) {
            Ok(m) if m.file_type().is_dir() => Ok(()),
            Ok(_) => Err(VolumeError::Unsafe(format!(
                "{} is not a directory",
                p.data.display()
            ))),
            Err(e) => Err(VolumeError::NotMounted(format!(
                "{}: {e}",
                p.data.display()
            ))),
        }
    }

    /// The host directory to bind into the app's container. Fails unless
    /// the app's own image is mounted right now.
    pub fn bind_source(&self, id: &VolumeId) -> Result<PathBuf, VolumeError> {
        check_dir(&self.config.dir, self.config.dir_owner)?;
        if !self.is_mounted(id)? {
            return Err(VolumeError::NotMounted(format!(
                "{} has no mounted volume; deploy again to create it",
                id.name()
            )));
        }
        let p = paths(&self.config.dir, id);
        self.check_data(&p)?;
        Ok(p.data)
    }

    /// Host ids of the container's root, which volumes belong to.
    pub fn id_base(&self) -> Result<IdBase, VolumeError> {
        self.owner().map(|(uid, gid)| IdBase { uid, gid })
    }

    /// The root of a mounted volume, one level above what its containers
    /// see. A restore prepares the new files there.
    pub fn open_mount(&self, id: &VolumeId) -> Result<OwnedFd, VolumeError> {
        self.bind_source(id)?;
        rustix::fs::openat2(
            rustix::fs::CWD,
            paths(&self.config.dir, id).mount,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )
        .map_err(|e| io("opening the volume", e))
    }

    /// Size of the volume's image in bytes.
    pub fn size(&self, id: &VolumeId) -> Result<u64, VolumeError> {
        let p = paths(&self.config.dir, id);
        std::fs::symlink_metadata(&p.image)
            .map(|m| m.len())
            .map_err(|e| io("reading the volume image", e))
    }

    /// Every volume image, with usage for the mounted ones.
    pub fn list(&self) -> Result<(Vec<VolumeInfo>, bool), VolumeError> {
        let dir = &self.config.dir;
        prepare(dir, self.config.dir_owner)?;
        let mut ids: Vec<VolumeId> = std::fs::read_dir(dir.join("images"))
            .map_err(|e| io("listing volumes", e))?
            .filter_map(Result::ok)
            .filter_map(|e| VolumeId::from_image(e.file_name().to_str()?))
            .collect();
        ids.sort();
        let truncated = ids.len() > VolumeInfo::MAX_PER_ANSWER;
        ids.truncate(VolumeInfo::MAX_PER_ANSWER);
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let p = paths(dir, &id);
            let Ok(meta) = std::fs::symlink_metadata(&p.image) else {
                continue;
            };
            if !meta.file_type().is_file() {
                continue;
            }
            let mounted = self.is_mounted(&id)?;
            let usage = mounted
                .then(|| rustix::fs::statvfs(&p.mount).ok())
                .flatten()
                .map(|s| {
                    let used = s
                        .f_blocks
                        .saturating_sub(s.f_bfree)
                        .saturating_mul(s.f_frsize);
                    (used, s.f_bavail.saturating_mul(s.f_frsize))
                });
            out.push(VolumeInfo {
                app: id.app,
                kind: id.kind,
                size_bytes: meta.len(),
                mounted,
                used_bytes: usage.map(|u| u.0),
                avail_bytes: usage.map(|u| u.1),
            });
        }
        Ok((out, truncated))
    }
}

/// `keelhost-helper mount-volumes`: mounts every volume image that is not
/// mounted yet. Run as root in the host's mount namespace by
/// `keelhost-volumes.service`, never by the helper itself. Returns the
/// number of volumes it could not mount.
pub fn mount_all(config: &VolumeConfig, mount: &Path) -> Result<usize, VolumeError> {
    let dir = &config.dir;
    prepare(dir, config.dir_owner)?;
    let volumes = Volumes::new(config.clone());
    let mut failed = 0;
    let mut names: Vec<String> = std::fs::read_dir(dir.join("images"))
        .map_err(|e| io("listing volumes", e))?
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    names.sort();
    for name in names {
        let Some(id) = VolumeId::from_image(&name) else {
            continue;
        };
        let p = paths(dir, &id);
        let ok = (|| {
            let meta = std::fs::symlink_metadata(&p.image).map_err(|e| io("image", e))?;
            if !meta.file_type().is_file() || meta.uid() != config.dir_owner {
                return Err(VolumeError::Unsafe(format!(
                    "{} is not a regular file owned by uid {}",
                    p.image.display(),
                    config.dir_owner
                )));
            }
            ensure_dir(&p.mount, 0o755, config.dir_owner)?;
            if volumes.is_mounted(&id)? {
                return Ok(false);
            }
            let out = Command::new(mount)
                .args(["-t", FS_TYPE, "-o", MOUNT_OPTIONS])
                .arg(&p.image)
                .arg(&p.mount)
                .env_clear()
                .stdin(Stdio::null())
                .output()
                .map_err(|e| io(&mount.display().to_string(), e))?;
            if !out.status.success() {
                return Err(VolumeError::Io(format!(
                    "mount: {}: {}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            Ok(true)
        })();
        match ok {
            Ok(true) => eprintln!("keelhost-helper: mounted the volume of {}", id.name()),
            Ok(false) => {}
            Err(e) => {
                failed += 1;
                eprintln!(
                    "keelhost-helper: could not mount the volume of {}: {e}",
                    id.name()
                );
            }
        }
    }
    Ok(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "\
22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw
90 22 7:3 / /var/lib/keelhost-volumes/mnt/blog rw,nosuid,nodev,noexec,noatime shared:50 - ext4 /dev/loop3 rw
91 22 0:50 / /var/lib/keelhost-volumes/mnt/shop rw shared:51 - tmpfs tmpfs rw
92 22 7:4 / /var/lib/keelhost-volumes/mnt/my\\040app rw shared:52 - ext4 /dev/loop4 rw
";

    #[test]
    fn finds_ext4_mounts_at_exact_points() {
        let src = |p: &str| mount_source(TABLE, Path::new(p), FS_TYPE);
        assert_eq!(
            src("/var/lib/keelhost-volumes/mnt/blog").as_deref(),
            Some("/dev/loop3")
        );
        assert_eq!(src("/var/lib/keelhost-volumes/mnt/shop"), None);
        assert_eq!(src("/var/lib/keelhost-volumes/mnt/blo"), None);
        assert_eq!(src("/var/lib/keelhost-volumes/mnt"), None);
        assert_eq!(
            src("/var/lib/keelhost-volumes/mnt/my app").as_deref(),
            Some("/dev/loop4")
        );
        // A tmpfs mounted over a volume hides it.
        let hidden =
            format!("{TABLE}93 90 0:60 / /var/lib/keelhost-volumes/mnt/blog rw - tmpfs tmpfs rw\n");
        assert_eq!(
            mount_source(
                &hidden,
                Path::new("/var/lib/keelhost-volumes/mnt/blog"),
                FS_TYPE
            ),
            None
        );
    }

    #[test]
    fn reads_the_remap_range() {
        let file = "kevin:100000:65536\ndockremap:165536:65536\nshort:1:10\n";
        assert_eq!(subid_start(file, "dockremap"), Some(165_536));
        assert_eq!(subid_start(file, "short"), None);
        assert_eq!(subid_start(file, "nobody"), None);
        assert_eq!(subid_start("dockremap:x:65536", "dockremap"), None);
    }

    #[test]
    fn paths_stay_under_the_volume_dir() {
        let app = AppName::parse("blog").unwrap();
        let p = paths(Path::new("/v"), &VolumeId::new(&app, VolumeKind::App));
        assert_eq!(p.image, Path::new("/v/images/blog.img"));
        assert_eq!(p.mount, Path::new("/v/mnt/blog"));
        assert_eq!(p.data, Path::new("/v/mnt/blog/data"));
        assert_eq!(sync_path(Path::new("/v")), Path::new("/v/.sync"));
        let db = VolumeId::new(&app, VolumeKind::Database);
        let p = paths(Path::new("/v"), &db);
        assert_eq!(p.image, Path::new("/v/images/blog.db.img"));
        assert_eq!(p.data, Path::new("/v/mnt/blog.db/data"));
        assert_eq!(VolumeId::from_image("blog.db.img"), Some(db));
        for bad in [
            "blog",
            "blog.db",
            ".db.img",
            "blog.db.db.img",
            "caddy.db.img",
            "blog.img.tmp",
        ] {
            assert_eq!(VolumeId::from_image(bad), None, "{bad}");
        }
    }

    #[test]
    fn unsafe_directories_are_refused() {
        use std::os::unix::fs::symlink;
        let me = rustix::process::getuid().as_raw();
        let t = tempfile::tempdir().unwrap();
        let good = t.path().join("good");
        std::fs::DirBuilder::new()
            .mode(0o711)
            .create(&good)
            .unwrap();
        assert!(check_dir(&good, me).is_ok());
        assert!(check_dir(&good, me.wrapping_add(1)).is_err());
        let open = t.path().join("open");
        std::fs::DirBuilder::new()
            .mode(0o777)
            .create(&open)
            .unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(check_dir(&open, me).is_err());
        let link = t.path().join("link");
        symlink(&good, &link).unwrap();
        assert!(check_dir(&link, me).is_err());
    }
}
