//! `keelhost-helper mount-volumes`: brings the mounts in line with the
//! images. Run as root in the host's mount namespace by
//! `keelhost-volumes.service`, never by the helper itself.
//!
//! It takes no orders. An image that is not mounted gets mounted, a volume
//! smaller than its image grows to fill it, and a volume whose image the
//! helper renamed to be deleted is unmounted (ADR-0012, ADR-0030).

use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::change::doomed_path;
use super::sync::{Report, requested};
use super::{
    FS_TYPE, MOUNT_OPTIONS, VolumeConfig, VolumeError, VolumeId, Volumes, ensure_dir, io,
    loop_name, mount_source, paths, prepare, unescape,
};

/// The programs the unit runs, and where devices are.
#[derive(Debug, Clone)]
pub struct Tools {
    pub mount: PathBuf,
    pub umount: PathBuf,
    pub losetup: PathBuf,
    pub resize2fs: PathBuf,
    pub dev: PathBuf,
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            mount: PathBuf::from("/usr/bin/mount"),
            umount: PathBuf::from("/usr/bin/umount"),
            losetup: PathBuf::from("/usr/sbin/losetup"),
            resize2fs: PathBuf::from("/usr/sbin/resize2fs"),
            dev: PathBuf::from("/dev"),
        }
    }
}

/// Rounds in one run, if requests keep coming in.
const MAX_ROUNDS: usize = 20;

/// Every mount directly below `base`, with its source device. Of several
/// at the same point, the last one counts.
pub(super) fn mounts_below(mountinfo: &str, base: &Path) -> Vec<(PathBuf, Option<String>)> {
    let mut points: Vec<PathBuf> = mountinfo
        .lines()
        .filter_map(|line| line.split(' ').nth(4))
        .map(|point| PathBuf::from(unescape(point)))
        .filter(|point| point.parent() == Some(base))
        .collect();
    points.sort();
    points.dedup();
    points
        .into_iter()
        .map(|point| {
            let source = mount_source(mountinfo, &point, FS_TYPE);
            (point, source)
        })
        .collect()
}

fn run(program: &Path, args: &[&dyn AsRef<std::ffi::OsStr>]) -> Result<(), VolumeError> {
    let name = program.display();
    let out = Command::new(program)
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .map_err(|e| io(&name.to_string(), e))?;
    if out.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&out.stderr);
    let error: String = error.trim().chars().take(300).collect();
    Err(VolumeError::Io(format!("{name}: {}: {error}", out.status)))
}

/// How many bytes the ext4 filesystem on `device` covers, from its
/// superblock. While it is mounted, the kernel's own copy is read.
fn filesystem_len(device: &Path) -> Result<u64, VolumeError> {
    let mut block = [0u8; 1024];
    std::fs::File::open(device)
        .and_then(|mut f| {
            f.seek(SeekFrom::Start(1024))?;
            f.read_exact(&mut block)
        })
        .map_err(|e| io(&device.display().to_string(), e))?;
    parse_superblock(&block)
        .ok_or_else(|| VolumeError::Unsafe(format!("{} holds no ext4", device.display())))
}

fn parse_superblock(b: &[u8; 1024]) -> Option<u64> {
    let u32_at = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    if [b[0x38], b[0x39]] != [0x53, 0xef] {
        return None;
    }
    let block_size = 1024u64.checked_shl(u32_at(0x18)).filter(|_| b[0x18] < 7)?;
    const INCOMPAT_64BIT: u32 = 0x80;
    let high = match u32_at(0x60) & INCOMPAT_64BIT {
        0 => 0,
        _ => u64::from(u32_at(0x150)),
    };
    (high << 32 | u64::from(u32_at(0x4))).checked_mul(block_size)
}

struct Unit<'a> {
    volumes: Volumes,
    config: &'a VolumeConfig,
    tools: &'a Tools,
}

impl Unit<'_> {
    /// Unmounts volumes whose image is about to be deleted. Nothing else
    /// is ever unmounted.
    fn unmount_doomed(&self, report: &mut Report) -> Result<(), VolumeError> {
        let table = self.volumes.mount_table()?;
        for (point, source) in mounts_below(&table, &self.config.dir.join("mnt")) {
            let name = point.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let Some(id) = VolumeId::from_image(&format!("{name}.img")) else {
                continue;
            };
            let Some(device) = source.as_deref().and_then(loop_name) else {
                continue;
            };
            let doomed = doomed_path(&paths(&self.config.dir, &id).image);
            let backing = self.volumes.backing_file(device);
            // The kernel adds this to the name of a file that is gone.
            let backing = backing.strip_suffix(" (deleted)").unwrap_or(&backing);
            if Path::new(backing) != doomed {
                continue;
            }
            match run(&self.tools.umount, &[&point]) {
                Ok(()) => eprintln!("keelhost-helper: unmounted the volume of {name}"),
                Err(e) => fail(report, &id, &e),
            }
        }
        Ok(())
    }

    /// Mounts the image if it is not mounted. Returns whether it did.
    fn mount(&self, id: &VolumeId) -> Result<bool, VolumeError> {
        let p = paths(&self.config.dir, id);
        let meta = std::fs::symlink_metadata(&p.image).map_err(|e| io("image", e))?;
        if !meta.file_type().is_file() || meta.uid() != self.config.dir_owner {
            return Err(VolumeError::Unsafe(format!(
                "{} is not a regular file owned by uid {}",
                p.image.display(),
                self.config.dir_owner
            )));
        }
        ensure_dir(&p.mount, 0o755, self.config.dir_owner)?;
        if self.volumes.is_mounted(id)? {
            return Ok(false);
        }
        run(
            &self.tools.mount,
            &[&"-t", &FS_TYPE, &"-o", &MOUNT_OPTIONS, &p.image, &p.mount],
        )?;
        Ok(true)
    }

    /// Makes the filesystem fill its image, while it is in use. The device
    /// follows the file first, then the filesystem the device. Either step
    /// may have been interrupted before, so each is checked on its own.
    fn fill(&self, id: &VolumeId) -> Result<bool, VolumeError> {
        let want = self.volumes.size(id)?;
        let Some(name) = self.volumes.loop_device(id)? else {
            return Ok(false);
        };
        let device = self.tools.dev.join(&name);
        let sectors = self.config.sys_block.join(&name).join("size");
        let have = std::fs::read_to_string(&sectors)
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok())
            .map(|sectors| sectors.saturating_mul(512))
            .ok_or_else(|| VolumeError::Io(format!("cannot read {}", sectors.display())))?;
        if have < want {
            run(&self.tools.losetup, &[&"-c", &device])?;
        }
        let before = filesystem_len(&device)?;
        if before >= want {
            return Ok(false);
        }
        // ext4 leaves out a last piece that is too small to be useful, so
        // there may be nothing to do.
        run(&self.tools.resize2fs, &[&device])?;
        Ok(filesystem_len(&device)? > before)
    }

    fn round(&self, token: String) -> Result<Report, VolumeError> {
        let mut report = Report {
            token,
            ..Report::default()
        };
        self.unmount_doomed(&mut report)?;
        let mut names: Vec<String> = std::fs::read_dir(self.config.dir.join("images"))
            .map_err(|e| io("listing volumes", e))?
            .filter_map(Result::ok)
            .filter_map(|e| e.file_name().to_str().map(str::to_owned))
            .collect();
        names.sort();
        for id in names.iter().filter_map(|n| VolumeId::from_image(n)) {
            let name = id.name();
            match self.mount(&id) {
                Ok(true) => eprintln!("keelhost-helper: mounted the volume of {name}"),
                Ok(false) => {}
                Err(e) => {
                    fail(&mut report, &id, &e);
                    continue;
                }
            }
            match self.fill(&id) {
                Ok(true) => eprintln!("keelhost-helper: the volume of {name} fills its image"),
                Ok(false) => {}
                Err(e) => fail(&mut report, &id, &e),
            }
        }
        Ok(report)
    }
}

fn fail(report: &mut Report, id: &VolumeId, e: &VolumeError) {
    eprintln!("keelhost-helper: the volume of {}: {e}", id.name());
    report.failed.insert(id.name(), e.to_string());
}

/// Does everything there is to do and reports it to the helper. Returns
/// the number of volumes that are not as they should be.
pub fn mount_all(config: &VolumeConfig, tools: &Tools) -> Result<usize, VolumeError> {
    prepare(&config.dir, config.dir_owner)?;
    let unit = Unit {
        volumes: Volumes::new(config.clone()),
        config,
        tools,
    };
    let mut failed = 0;
    for _ in 0..MAX_ROUNDS {
        let report = unit.round(requested(&config.dir))?;
        failed = report.failed.len();
        report.write(&config.dir)?;
        // Asked for again meanwhile: systemd may not start this twice.
        if requested(&config.dir) == report.token {
            break;
        }
    }
    Ok(failed)
}

#[cfg(test)]
mod tests;
