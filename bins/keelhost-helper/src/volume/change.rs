//! Making a volume larger, and deleting one (ADR-0030). The helper only
//! ever changes the image; `keelhost-volumes.service` then makes the mount
//! follow (see `unit`).

use std::fs::{File, OpenOptions};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::{FallocateFlags, OFlags};

use super::{MIB, VolumeError, VolumeId, Volumes, free_and_reserve, io, paths, prepare};

/// Where an image waits for its volume to be unmounted before it is
/// deleted. No volume can have this name.
pub(super) fn doomed_path(image: &Path) -> PathBuf {
    image.with_extension("img.deleted")
}

/// Enlarges `file` from `have` to `want` bytes with all of its space, or
/// leaves it as it was. The space comes first and the new size last, in
/// one step: until then nothing that reads the size sees a difference.
fn enlarge(file: &File, have: u64, want: u64) -> std::io::Result<()> {
    if let Err(e) = rustix::fs::fallocate(file, FallocateFlags::KEEP_SIZE, have, want - have) {
        // Gives back what was taken beyond the end.
        let _ = file.set_len(have);
        return Err(e.into());
    }
    file.set_len(want)
}

impl Volumes {
    fn open_image(&self, id: &VolumeId) -> Result<(File, u64), VolumeError> {
        let image = paths(&self.config.dir, id).image;
        let file = match OpenOptions::new()
            .write(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC).bits() as i32)
            .open(&image)
        {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(VolumeError::Missing(id.name()));
            }
            opened => opened.map_err(|e| io("opening the volume image", e))?,
        };
        let meta = file
            .metadata()
            .map_err(|e| io("reading the volume image", e))?;
        if !meta.file_type().is_file() || meta.uid() != self.config.dir_owner {
            return Err(VolumeError::Unsafe(format!(
                "{} is not a regular file owned by uid {}",
                image.display(),
                self.config.dir_owner
            )));
        }
        Ok((file, meta.len()))
    }

    /// Makes the volume larger while it is in use and returns its size.
    /// Asking for the size it has finishes a growth that was interrupted.
    pub fn grow(&self, id: &VolumeId, size_mib: u32) -> Result<u64, VolumeError> {
        let dir = &self.config.dir;
        prepare(dir, self.config.dir_owner)?;
        let (file, have) = self.open_image(id)?;
        let want = u64::from(size_mib) * MIB;
        if want < have {
            return Err(VolumeError::TooSmall { have, want });
        }
        if want > have {
            let (avail, reserve) = free_and_reserve(dir, self.config.min_free_bytes)?;
            let need = want - have;
            if avail < need.saturating_add(reserve) {
                return Err(VolumeError::NoSpace { need, avail });
            }
            enlarge(&file, have, want).map_err(|e| match e.kind() {
                std::io::ErrorKind::StorageFull => VolumeError::NoSpace { need, avail },
                _ => io("enlarging the volume image", e),
            })?;
        }
        drop(file);
        self.sync(id)?;
        Ok(want)
    }

    fn has_mount(&self, id: &VolumeId) -> Result<bool, VolumeError> {
        let mount = paths(&self.config.dir, id).mount;
        let table = self.mount_table()?;
        Ok(
            super::unit::mounts_below(&table, &self.config.dir.join("mnt"))
                .iter()
                .any(|(point, _)| *point == mount),
        )
    }

    /// Deletes the volume with everything in it. The caller makes sure
    /// that no container has it. Returns whether there was one.
    ///
    /// The image is renamed first. Without its image a volume cannot be
    /// mounted again, and the new name tells the service to unmount it.
    /// Only then is the file deleted; if the volume stays mounted, the
    /// image gets its name back and nothing is lost.
    pub fn destroy(&self, id: &VolumeId) -> Result<bool, VolumeError> {
        prepare(&self.config.dir, self.config.dir_owner)?;
        let p = paths(&self.config.dir, id);
        let doomed = doomed_path(&p.image);
        let existed = match std::fs::rename(&p.image, &doomed) {
            Ok(()) => true,
            // An earlier try may have come this far.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => doomed.exists(),
            Err(e) => return Err(io("renaming the volume image", e)),
        };
        if self.has_mount(id)? {
            let gone = self.sync(id).and_then(|()| self.has_mount(id));
            if !matches!(gone, Ok(false)) {
                match std::fs::rename(&doomed, &p.image) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        return Err(io("putting the volume image back", e));
                    }
                    _ => {}
                }
                gone?;
                return Err(VolumeError::InUse(format!(
                    "{} is still mounted, so it was not deleted",
                    id.name()
                )));
            }
        }
        match std::fs::remove_file(&doomed) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io("deleting the volume image", e)),
        }
        // An empty directory, now that nothing is mounted on it.
        let _ = std::fs::remove_dir(&p.mount);
        Ok(existed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enlarging_takes_the_space_or_changes_nothing() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("blog.img");
        std::fs::write(&path, vec![7u8; 4096]).unwrap();
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        enlarge(&file, 4096, 3 * MIB).unwrap();
        let meta = file.metadata().unwrap();
        assert_eq!(meta.len(), 3 * MIB);
        assert!(meta.blocks() * 512 >= 3 * MIB, "the space is reserved");
        assert_eq!(&std::fs::read(&path).unwrap()[..4096], &[7u8; 4096]);

        // More than any disk has.
        assert!(enlarge(&file, 3 * MIB, 1 << 55).is_err());
        assert_eq!(file.metadata().unwrap().len(), 3 * MIB);
    }

    #[test]
    fn a_doomed_image_is_no_volume() {
        let doomed = doomed_path(Path::new("/v/images/blog.db.img"));
        assert_eq!(doomed, Path::new("/v/images/blog.db.img.deleted"));
        let name = doomed.file_name().unwrap().to_str().unwrap();
        assert_eq!(VolumeId::from_image(name), None);
    }
}
