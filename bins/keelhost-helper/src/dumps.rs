//! The newest dump of each database, in `dumps/` under the volume
//! directory: root-owned, 0600, one file per app, named by the helper.
//! The panel reads them in pieces (`database.read_dump`).

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use kh_protocol::{AppName, FileVersion, ReadFile};
use rustix::fs::OFlags;

use crate::files::{self, FileError};
use crate::volume::{VolumeConfig, VolumeError, ensure_dir, free_and_reserve};

/// How often the free disk space is looked at while a dump grows.
const CHECK_EVERY: u64 = 8 * 1024 * 1024;

#[derive(Debug)]
pub struct Dumps<'a> {
    config: &'a VolumeConfig,
}

/// Stops writing before the disk is full: a dump must never take the space
/// the apps on this server need.
#[derive(Debug)]
pub struct Guarded<'a> {
    file: File,
    dir: &'a Path,
    min_free: u64,
    until_check: u64,
}

impl Write for Guarded<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.until_check == 0 {
            let (free, reserve) =
                free_and_reserve(self.dir, self.min_free).map_err(std::io::Error::other)?;
            if free < reserve.saturating_add(CHECK_EVERY) {
                return Err(std::io::Error::new(
                    ErrorKind::StorageFull,
                    "not enough free disk space on the server for the dump",
                ));
            }
            self.until_check = CHECK_EVERY;
        }
        let max = usize::try_from(self.until_check).unwrap_or(usize::MAX);
        let n = self.file.write(&buf[..buf.len().min(max)])?;
        self.until_check -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl<'a> Dumps<'a> {
    pub fn new(config: &'a VolumeConfig) -> Self {
        Self { config }
    }

    fn dir(&self) -> PathBuf {
        self.config.dir.join("dumps")
    }

    fn path(&self, app: &AppName) -> PathBuf {
        self.dir().join(format!("{}.dump", app.as_str()))
    }

    /// Has `fill` write a new dump. It replaces the last one only when
    /// `fill` succeeds. Returns its size.
    pub fn write<E: From<VolumeError>>(
        &self,
        app: &AppName,
        fill: impl FnOnce(&mut dyn Write) -> Result<(), E>,
    ) -> Result<u64, E> {
        let io = |e: std::io::Error| VolumeError::Io(format!("writing the dump: {e}"));
        crate::volume::prepare(&self.config.dir, self.config.dir_owner)?;
        let dir = self.dir();
        ensure_dir(&dir, 0o700, self.config.dir_owner)?;
        let tmp = dir.join(format!("{}.tmp", app.as_str()));
        let _ = std::fs::remove_file(&tmp);
        let result = (|| {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags((OFlags::NOFOLLOW | OFlags::CLOEXEC).bits() as i32)
                .open(&tmp)
                .map_err(io)?;
            let mut out = Guarded {
                file,
                dir: &dir,
                min_free: self.config.min_free_bytes,
                until_check: 0,
            };
            fill(&mut out)?;
            out.file.sync_all().map_err(io)?;
            let size = out.file.metadata().map_err(io)?.size();
            std::fs::rename(&tmp, self.path(app)).map_err(io)?;
            Ok(size)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    /// Up to [`ReadFile::CHUNK`] bytes, the size and the version.
    pub fn read(
        &self,
        app: &AppName,
        offset: u64,
    ) -> Result<(Vec<u8>, u64, FileVersion), FileError> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::CLOEXEC).bits() as i32)
            .open(self.path(app))?;
        let mut data = Vec::new();
        // Past what the kernel accepts is past the end.
        if i64::try_from(offset.saturating_add(ReadFile::CHUNK as u64)).is_ok() {
            data.reserve(ReadFile::CHUNK);
            At(&file, offset)
                .take(ReadFile::CHUNK as u64)
                .read_to_end(&mut data)?;
        }
        let st = rustix::fs::fstat(&file).map_err(std::io::Error::from)?;
        Ok((data, file.metadata()?.size(), files::version(&st)?))
    }

    pub fn remove(&self, app: &AppName) -> Result<(), FileError> {
        match std::fs::remove_file(self.path(app)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

/// A nameless file for the copy of a volume that uses `need` bytes. It is
/// gone when it is closed, whatever happens. `None` if there is no room.
pub fn spool<'a>(config: &'a VolumeConfig, need: u64) -> Result<Option<Guarded<'a>>, VolumeError> {
    let io = |e: std::io::Error| VolumeError::Io(format!("making room for a copy: {e}"));
    crate::volume::prepare(&config.dir, config.dir_owner)?;
    let (free, reserve) = free_and_reserve(&config.dir, config.min_free_bytes)?;
    if free < reserve.saturating_add(need).saturating_add(CHECK_EVERY) {
        return Ok(None);
    }
    let dumps = config.dir.join("dumps");
    ensure_dir(&dumps, 0o700, config.dir_owner)?;
    let path = dumps.join("copy.tmp");
    let _ = std::fs::remove_file(&path);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags((OFlags::NOFOLLOW | OFlags::CLOEXEC).bits() as i32)
        .open(&path)
        .map_err(io)?;
    std::fs::remove_file(&path).map_err(io)?;
    Ok(Some(Guarded {
        file,
        dir: &config.dir,
        min_free: config.min_free_bytes,
        until_check: 0,
    }))
}

impl Guarded<'_> {
    /// What was written, from the start.
    pub fn into_reader(mut self) -> std::io::Result<File> {
        self.file.seek(SeekFrom::Start(0))?;
        Ok(self.file)
    }
}

/// Reads a file from a position without moving its cursor.
struct At<'a>(&'a File, u64);

impl Read for At<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read_at(buf, self.1)?;
        self.1 += n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(dir: &Path) -> VolumeConfig {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o711)).unwrap();
        let mut c = VolumeConfig::new(dir.to_path_buf());
        c.dir_owner = rustix::process::getuid().as_raw();
        c.min_free_bytes = 0;
        c
    }

    fn fill(bytes: Vec<u8>) -> impl FnOnce(&mut dyn Write) -> Result<(), VolumeError> {
        move |w| {
            w.write_all(&bytes)
                .map_err(|e| VolumeError::Io(e.to_string()))
        }
    }

    #[test]
    fn a_dump_is_replaced_whole_and_read_in_pieces() {
        let t = tempfile::tempdir().unwrap();
        let c = config(t.path());
        let dumps = Dumps::new(&c);
        let app = AppName::parse("blog").unwrap();
        assert!(matches!(dumps.read(&app, 0), Err(FileError::NotFound)));

        let bytes: Vec<u8> = (0..70_000u32).map(|n| (n % 251) as u8).collect();
        assert_eq!(dumps.write(&app, fill(bytes.clone())).unwrap(), 70_000);
        let (mut got, mut versions) = (Vec::new(), std::collections::BTreeSet::new());
        loop {
            let (data, size, version) = dumps.read(&app, got.len() as u64).unwrap();
            assert_eq!(size, 70_000);
            versions.insert(String::from(version));
            if data.is_empty() {
                break;
            }
            got.extend(data);
        }
        assert_eq!(got, bytes);
        assert_eq!(versions.len(), 1);
        assert!(dumps.read(&app, u64::MAX).unwrap().0.is_empty());

        // One that breaks off leaves the last good one and no scraps.
        let broken = dumps.write(&app, |w| {
            fill(vec![1; 10])(w)?;
            Err(VolumeError::Io("cut".into()))
        });
        assert!(broken.is_err());
        assert_eq!(dumps.read(&app, 0).unwrap().1, 70_000);
        let left = std::fs::read_dir(t.path().join("dumps")).unwrap().count();
        assert_eq!(left, 1);
        let mode = std::fs::metadata(dumps.path(&app)).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
        dumps.remove(&app).unwrap();
        dumps.remove(&app).unwrap();
        assert!(dumps.read(&app, 0).is_err());
    }

    #[test]
    fn a_dump_leaves_the_reserve_free() {
        let t = tempfile::tempdir().unwrap();
        let mut c = config(t.path());
        c.min_free_bytes = u64::MAX / 2;
        let app = AppName::parse("blog").unwrap();
        let e = Dumps::new(&c).write(&app, fill(vec![1])).unwrap_err();
        assert!(e.to_string().contains("free disk space"), "{e}");
    }
}
