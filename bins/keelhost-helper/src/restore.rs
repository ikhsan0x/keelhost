//! Puts an archive in place of what a volume holds (ADR-0021).
//!
//! The new files are unpacked into `.restore/data` on the volume itself,
//! above the directory that containers see. Only when the archive turned
//! out to be complete do the two directories change places, in one step.
//! Until then the old files are untouched, unless the owner asked to
//! delete them first because the volume has no room for both.

use std::io::Read;
use std::os::fd::OwnedFd;

use rustix::fs::{AtFlags, Mode, RenameFlags};
use rustix::io::Errno;

use crate::archive::{self, IdBase, UnpackError, Unpacked};
use crate::files::{FileError, clear_dir, open_dir};
use crate::tar::{BLOCK, TarError};

const STAGE: &str = ".restore";
const DATA: &str = "data";

#[derive(Debug)]
pub enum RestoreError {
    Unpack(UnpackError),
    Volume(FileError),
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RestoreError::Unpack(e) => e.fmt(f),
            RestoreError::Volume(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for RestoreError {}

impl From<FileError> for RestoreError {
    fn from(e: FileError) -> Self {
        RestoreError::Volume(e)
    }
}

impl From<Errno> for RestoreError {
    fn from(e: Errno) -> Self {
        RestoreError::Volume(e.into())
    }
}

/// Removes what an earlier restore left behind when it was interrupted:
/// half of the new files, or the old ones.
pub fn clean(mount: &OwnedFd) -> Result<(), FileError> {
    match open_dir(mount, STAGE) {
        Err(FileError::NotFound) => return Ok(()),
        other => clear_dir(&other?)?,
    }
    Ok(rustix::fs::unlinkat(mount, STAGE, AtFlags::REMOVEDIR)?)
}

/// `mount` is the root of a mounted volume that no container uses.
pub fn replace(
    mount: &OwnedFd,
    ids: IdBase,
    delete_first: bool,
    mut input: impl Read,
) -> Result<Unpacked, RestoreError> {
    clean(mount)?;
    // The old files go only when something is really coming.
    let mut first = [0u8; BLOCK];
    if let Err(e) = input.read_exact(&mut first) {
        return Err(RestoreError::Unpack(TarError::Read(e).into()));
    }
    let input = first.as_slice().chain(input);
    if delete_first {
        clear_dir(&open_dir(mount, DATA)?)?;
    }
    let result = stage(mount, ids, input);
    // On success this removes the old files: they have changed places.
    let cleaned = clean(mount);
    if let (Ok(_), Err(e)) = (&result, cleaned) {
        // The next backup or restore of this volume tries again.
        eprintln!("keelhost-helper: removing the replaced files: {e}");
    }
    result
}

fn stage(mount: &OwnedFd, ids: IdBase, input: impl Read) -> Result<Unpacked, RestoreError> {
    let private = Mode::from_raw_mode(0o700);
    rustix::fs::mkdirat(mount, STAGE, private)?;
    let stage = open_dir(mount, STAGE)?;
    rustix::fs::mkdirat(&stage, DATA, private)?;
    let data = open_dir(&stage, DATA)?;
    let unpacked = archive::unpack(input, &data, ids).map_err(RestoreError::Unpack)?;
    // On disk before they count, or a crash could leave empty files.
    rustix::fs::syncfs(&data)?;
    match rustix::fs::renameat_with(&stage, DATA, mount, DATA, RenameFlags::EXCHANGE) {
        Err(Errno::NOENT) => rustix::fs::renameat(&stage, DATA, mount, DATA)?,
        other => other?,
    }
    rustix::fs::fsync(mount)?;
    Ok(unpacked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::pack;
    use std::path::Path;

    fn me() -> IdBase {
        IdBase {
            uid: rustix::process::getuid().as_raw(),
            gid: rustix::process::getgid().as_raw(),
        }
    }

    fn open(path: &Path) -> OwnedFd {
        std::fs::File::open(path).unwrap().into()
    }

    /// A volume whose `data/` holds `name` with its own name as contents.
    fn volume(name: &str) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join(DATA)).unwrap();
        std::fs::write(t.path().join(DATA).join(name), name).unwrap();
        t
    }

    fn archive_of(t: &tempfile::TempDir) -> Vec<u8> {
        let mut tar = Vec::new();
        pack(&open(&t.path().join(DATA)), me(), &mut tar).unwrap();
        tar
    }

    fn names(t: &tempfile::TempDir) -> Vec<String> {
        let names = |dir: &Path| -> Vec<String> {
            std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        };
        assert_eq!(names(t.path()), [DATA], "something was left behind");
        names(&t.path().join(DATA))
    }

    #[test]
    fn the_new_files_replace_the_old_ones() {
        let (old, new) = (volume("old"), volume("new"));
        let tar = archive_of(&new);
        for delete_first in [false, true] {
            let done = replace(&open(old.path()), me(), delete_first, tar.as_slice()).unwrap();
            assert_eq!(done, Unpacked { files: 1, bytes: 3 });
            assert_eq!(names(&old), ["new"]);
        }
    }

    #[test]
    fn an_incomplete_archive_changes_nothing() {
        let (old, new) = (volume("old"), volume("new"));
        let tar = archive_of(&new);
        for end in [0, 600, tar.len() - 1024, tar.len() - 1] {
            let cut = replace(&open(old.path()), me(), false, &tar[..end]);
            assert!(cut.unwrap_err().to_string().contains("incomplete"));
            assert_eq!(names(&old), ["old"]);
        }
        // Asked to delete first, the old files are gone. Nothing half
        // done takes their place.
        assert!(replace(&open(old.path()), me(), true, &tar[..600]).is_err());
        assert!(names(&old).is_empty());
    }

    #[test]
    fn leftovers_of_an_interrupted_restore_are_removed() {
        let (t, other) = (volume("old"), volume("other"));
        let deep = (0..200).map(|_| "d").collect::<Vec<_>>().join("/");
        std::fs::create_dir_all(t.path().join(STAGE).join(DATA).join(deep)).unwrap();
        std::os::unix::fs::symlink(other.path(), t.path().join(STAGE).join("link")).unwrap();
        clean(&open(t.path())).unwrap();
        clean(&open(t.path())).unwrap();
        assert_eq!(names(&t), ["old"]);
        // The link went, not what it pointed to.
        assert_eq!(names(&other), ["other"]);
    }
}
