//! Files inside one app's volume (ADR-0017).
//!
//! The app can change its volume at any moment, so nothing here trusts a
//! path twice. Every operation starts from an open descriptor of the
//! volume's `data/` directory and resolves each path with `openat2`:
//! nothing outside that directory, no symlink in any component, no other
//! mount. The last name is then used relative to its open parent, with
//! calls that never follow a symlink.

use std::ffi::CStr;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use kh_protocol::{FileEntry, FileKind, FileVersion, ReadFile, VolumePath, WriteFile, WriteMode};
use rustix::fs::{AtFlags, Dir, FileType, Gid, Mode, OFlags, RenameFlags, ResolveFlags, Stat, Uid};
use rustix::io::Errno;

/// Entries read from one directory. The rest is reported as `incomplete`.
pub const MAX_SCAN: usize = 20_000;
/// Serialized size of one page; the rest of the frame is the envelope.
const MAX_PAGE_BYTES: usize = 48 * 1024;
/// Directories below the removed one that are followed.
const MAX_REMOVE_DEPTH: usize = 64;
/// How long one removal may take before it stops and says so.
const REMOVE_BUDGET: Duration = Duration::from_secs(60);
const REMOVE_BATCH: usize = 1000;

/// New files and directories: the app can read them as any user, and write
/// them as the owner of the directory they are in.
const NEW_FILE_MODE: u32 = 0o644;
const NEW_DIR_MODE: u32 = 0o755;

#[derive(Debug)]
pub enum FileError {
    NotFound,
    /// The state of the volume does not allow it. The text is for the owner.
    Refused(String),
    Io(String),
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FileError::NotFound => f.write_str("no such file or directory in the volume"),
            FileError::Refused(m) => f.write_str(m),
            FileError::Io(m) => write!(f, "volume I/O error: {m}"),
        }
    }
}

impl std::error::Error for FileError {}

fn refused<T>(m: &str) -> Result<T, FileError> {
    Err(FileError::Refused(m.into()))
}

impl From<Errno> for FileError {
    fn from(e: Errno) -> Self {
        let text = match e {
            Errno::NOENT => return FileError::NotFound,
            Errno::LOOP => "symbolic links are not followed",
            Errno::XDEV => "the path leaves the volume",
            Errno::NOTDIR => "part of the path is not a directory",
            Errno::ISDIR => "that is a directory",
            Errno::EXIST => "something with that name already exists",
            Errno::NOTEMPTY => "the directory is not empty",
            Errno::NOSPC | Errno::DQUOT => "the volume is full",
            Errno::INVAL => "a directory cannot be moved into itself",
            Errno::NAMETOOLONG => "the name is too long",
            Errno::ROFS => "the volume is read-only; it may be damaged",
            Errno::PERM => "the file is protected against changes",
            Errno::AGAIN | Errno::BUSY | Errno::TXTBSY => "the file is in use; try again",
            _ => return FileError::Io(e.to_string()),
        };
        FileError::Refused(text.into())
    }
}

impl From<std::io::Error> for FileError {
    fn from(e: std::io::Error) -> Self {
        match Errno::from_io_error(&e) {
            Some(errno) => errno.into(),
            None => FileError::Io(e.to_string()),
        }
    }
}

type Outcome<T> = Result<T, FileError>;

pub(crate) fn confined() -> ResolveFlags {
    ResolveFlags::BENEATH
        | ResolveFlags::NO_SYMLINKS
        | ResolveFlags::NO_MAGICLINKS
        | ResolveFlags::NO_XDEV
}

pub(crate) fn open_dir(base: impl AsFd, path: &str) -> Outcome<OwnedFd> {
    let path = if path.is_empty() { "." } else { path };
    Ok(rustix::fs::openat2(
        base,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        confined(),
    )?)
}

fn kind(st: &Stat) -> FileKind {
    match FileType::from_raw_mode(st.st_mode) {
        FileType::RegularFile => FileKind::File,
        FileType::Directory => FileKind::Dir,
        FileType::Symlink => FileKind::Symlink,
        _ => FileKind::Other,
    }
}

fn size(st: &Stat) -> u64 {
    u64::try_from(st.st_size).unwrap_or(0)
}

/// Inode, change time and size. An app can set a file's modification time
/// but not its change time.
pub(crate) fn version(st: &Stat) -> Outcome<FileVersion> {
    let text = format!(
        "{}-{}-{}-{}",
        st.st_ino,
        st.st_ctime,
        st.st_ctime_nsec,
        size(st)
    );
    FileVersion::parse(&text).map_err(FileError::Io)
}

fn stat_name(dir: impl AsFd, name: &str) -> Outcome<Option<Stat>> {
    match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => Ok(Some(st)),
        Err(Errno::NOENT) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Gives something new the owner of the directory it is in. That owner is
/// one the app's containers already use, never host root (ADR-0012).
fn adopt(new: impl AsFd, parent: impl AsFd, mode: u32) -> Outcome<()> {
    let owner = rustix::fs::fstat(parent)?;
    set_owner_and_mode(new, &owner, mode)
}

fn set_owner_and_mode(file: impl AsFd, owner: &Stat, mode: u32) -> Outcome<()> {
    let file = file.as_fd();
    let (uid, gid) = (Uid::from_raw(owner.st_uid), Gid::from_raw(owner.st_gid));
    rustix::fs::fchown(file, Some(uid), Some(gid))?;
    // Never set-uid, set-gid or sticky.
    rustix::fs::fchmod(file, Mode::from_raw_mode(mode & 0o777))?;
    Ok(())
}

/// One page of a directory.
#[derive(Debug)]
pub struct Page {
    pub entries: Vec<FileEntry>,
    pub next: Option<u32>,
    pub incomplete: bool,
}

/// The files of one app's mounted volume.
#[derive(Debug)]
pub struct VolumeFiles {
    root: OwnedFd,
}

impl VolumeFiles {
    /// `data` is the derived path of a volume that is mounted right now.
    pub fn open(data: &Path) -> Result<Self, FileError> {
        let root = rustix::fs::openat2(
            rustix::fs::CWD,
            data,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )?;
        Ok(Self { root })
    }

    /// The volume's `data/` directory.
    pub fn root(&self) -> &OwnedFd {
        &self.root
    }

    /// Opens the directory that holds `path` and returns it with the name.
    fn parent<'p>(&self, path: &'p VolumePath) -> Outcome<(OwnedFd, &'p str)> {
        let Some((dir, name)) = path.split_last() else {
            return refused("the volume itself cannot be changed");
        };
        Ok((open_dir(&self.root, dir)?, name))
    }

    pub fn list(&self, path: &VolumePath, offset: u32) -> Result<Page, FileError> {
        let dir = open_dir(&self.root, path.as_str())?;
        let mut names: Vec<(bool, String)> = Vec::new();
        let mut incomplete = false;
        for entry in Dir::read_from(&dir)? {
            let entry = entry?;
            let raw = entry.file_name().to_bytes();
            if raw == b"." || raw == b".." {
                continue;
            }
            if names.len() == MAX_SCAN {
                incomplete = true;
                break;
            }
            match std::str::from_utf8(raw) {
                Ok(name) if VolumePath::is_name(name) => {
                    names.push((entry.file_type() != FileType::Directory, name.to_owned()));
                }
                _ => incomplete = true,
            }
        }
        names.sort_unstable();
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        let mut entries = Vec::new();
        let mut bytes = 0;
        let mut read = 0;
        for (_, name) in names.iter().skip(start) {
            if entries.len() == FileEntry::MAX_PER_ANSWER {
                break;
            }
            // Gone since the directory was read: skip it.
            if let Some(st) = stat_name(&dir, name)? {
                let entry = FileEntry {
                    name: name.clone(),
                    kind: kind(&st),
                    size: size(&st),
                    modified: st.st_mtime,
                };
                bytes += serde_json::to_string(&entry).map_or(MAX_PAGE_BYTES, |s| s.len() + 1);
                if bytes > MAX_PAGE_BYTES {
                    break;
                }
                entries.push(entry);
            }
            read += 1;
        }
        let end = start.saturating_add(read);
        Ok(Page {
            entries,
            next: (end < names.len())
                .then(|| u32::try_from(end).ok())
                .flatten(),
            incomplete,
        })
    }

    /// Up to [`ReadFile::CHUNK`] bytes from `offset`, the size and version.
    pub fn read(
        &self,
        path: &VolumePath,
        offset: u64,
    ) -> Result<(Vec<u8>, u64, FileVersion), FileError> {
        // NONBLOCK: a pipe or a leased file must not hang the helper.
        let fd = rustix::fs::openat2(
            &self.root,
            path.as_str(),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NOCTTY | OFlags::NONBLOCK,
            Mode::empty(),
            confined(),
        )?;
        let st = rustix::fs::fstat(&fd)?;
        match kind(&st) {
            FileKind::File => {}
            FileKind::Dir => return refused("that is a directory"),
            _ => return refused("only regular files can be read"),
        }
        let file = File::from(fd);
        let mut data = vec![0; ReadFile::CHUNK];
        let mut filled = 0;
        while filled < data.len() {
            let at = offset.saturating_add(u64::try_from(filled).unwrap_or(u64::MAX));
            // An offset past what the kernel accepts is past the end.
            if i64::try_from(at).is_err() {
                break;
            }
            match file.read_at(&mut data[filled..], at) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        data.truncate(filled);
        Ok((data, size(&st), version(&st)?))
    }

    /// Copies `upload` to a temporary name next to the target and renames
    /// it into place, so the app never sees half a file.
    pub fn write(
        &self,
        path: &VolumePath,
        upload: &mut File,
        write: &WriteMode,
    ) -> Result<FileVersion, FileError> {
        let (dir, name) = self.parent(path)?;
        let old = check_target(&dir, name, write)?;

        static WRITES: AtomicU64 = AtomicU64::new(0);
        let temp = format!(
            ".keelhost-{}-{}.tmp",
            std::process::id(),
            WRITES.fetch_add(1, Ordering::Relaxed)
        );
        let fd = rustix::fs::openat(
            &dir,
            &temp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?;
        let mut file = File::from(fd);
        let result = (|| {
            // The size was checked, but the panel still has the file open.
            let copied = std::io::copy(&mut upload.take(WriteFile::MAX_BYTES + 1), &mut file)?;
            if copied > WriteFile::MAX_BYTES {
                return refused("the upload is too large");
            }
            match &old {
                Some(st) => set_owner_and_mode(&file, st, st.st_mode)?,
                None => adopt(&file, &dir, NEW_FILE_MODE)?,
            }
            file.sync_all()?;
            // The app may have changed the target while this was copying.
            check_target(&dir, name, write)?;
            let flags = match write {
                WriteMode::Create => RenameFlags::NOREPLACE,
                WriteMode::Replace | WriteMode::Update { .. } => RenameFlags::empty(),
            };
            rustix::fs::renameat_with(&dir, &temp, &dir, name, flags)?;
            // After the rename: it changes the file's change time.
            version(&rustix::fs::fstat(&file)?)
        })();
        if result.is_err() {
            let _ = rustix::fs::unlinkat(&dir, &temp, AtFlags::empty());
        }
        result
    }

    pub fn make_dir(&self, path: &VolumePath) -> Result<(), FileError> {
        let (dir, name) = self.parent(path)?;
        rustix::fs::mkdirat(&dir, name, Mode::from_raw_mode(0o700))?;
        adopt(open_dir(&dir, name)?, &dir, NEW_DIR_MODE)
    }

    pub fn rename(&self, from: &VolumePath, to: &VolumePath) -> Result<(), FileError> {
        let (from_dir, from_name) = self.parent(from)?;
        let (to_dir, to_name) = self.parent(to)?;
        rustix::fs::renameat_with(
            &from_dir,
            from_name,
            &to_dir,
            to_name,
            RenameFlags::NOREPLACE,
        )?;
        Ok(())
    }

    /// Removes a file, a link itself (not its target) or a directory.
    pub fn remove(&self, path: &VolumePath, recursive: bool) -> Result<(), FileError> {
        let (dir, name) = self.parent(path)?;
        let st = stat_name(&dir, name)?.ok_or(FileError::NotFound)?;
        if kind(&st) != FileKind::Dir {
            return Ok(rustix::fs::unlinkat(&dir, name, AtFlags::empty())?);
        }
        if recursive {
            let until = Instant::now() + REMOVE_BUDGET;
            let mut deeper = |_: &OwnedFd, _: &CStr| {
                refused("the directory is nested too deeply; remove inner ones first")
            };
            let dir = open_dir(&dir, name)?;
            empty_dir(&dir, MAX_REMOVE_DEPTH, until, &mut deeper)?;
        }
        Ok(rustix::fs::unlinkat(&dir, name, AtFlags::REMOVEDIR)?)
    }
}

/// What is at the target now, if `write` may replace it.
fn check_target(dir: impl AsFd, name: &str, write: &WriteMode) -> Outcome<Option<Stat>> {
    let old = stat_name(dir, name)?;
    let regular = old.as_ref().is_none_or(|st| kind(st) == FileKind::File);
    match (write, &old) {
        (WriteMode::Create, Some(_)) => refused("something with that name already exists"),
        (_, Some(_)) if !regular => refused("only regular files can be replaced"),
        (WriteMode::Update { version: want }, Some(st)) if version(st)? != *want => {
            refused("the file changed since it was opened")
        }
        (WriteMode::Update { .. }, None) => Err(FileError::NotFound),
        _ => Ok(old),
    }
}

/// Removes everything in an open directory, however long it takes and
/// however deep it is nested. For a directory no container uses.
pub(crate) fn clear_dir(dir: &OwnedFd) -> Result<(), FileError> {
    let mut moved = 0u64;
    // What is nested too deeply is moved up to `dir`, where `empty_dir`
    // looks again before it is done.
    let mut deeper = |parent: &OwnedFd, name: &CStr| loop {
        moved += 1;
        let up = format!(".keelhost-deep-{moved}");
        match rustix::fs::renameat_with(parent, name, dir, &up, RenameFlags::NOREPLACE) {
            Err(Errno::EXIST) => {}
            other => return Ok(other?),
        }
    };
    let far = Instant::now() + Duration::from_secs(24 * 3600);
    empty_dir(dir, MAX_REMOVE_DEPTH, far, &mut deeper)
}

fn is_dot(name: &CStr) -> bool {
    matches!(name.to_bytes(), b"." | b"..")
}

/// Removes everything in an open directory, never leaving it: each
/// subdirectory is opened relative to its parent without following links.
/// `deeper` gets a subdirectory that is nested too deeply, and must get rid
/// of it or fail.
fn empty_dir(
    dir: &OwnedFd,
    depth: usize,
    until: Instant,
    deeper: &mut dyn FnMut(&OwnedFd, &CStr) -> Outcome<()>,
) -> Outcome<()> {
    loop {
        let mut batch = Vec::with_capacity(REMOVE_BATCH);
        for entry in Dir::read_from(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if !is_dot(name) {
                batch.push(name.to_owned());
            }
            if batch.len() == REMOVE_BATCH {
                break;
            }
        }
        if batch.is_empty() {
            return Ok(());
        }
        for name in batch {
            if Instant::now() > until {
                return refused("not everything is removed yet; remove it again to go on");
            }
            match rustix::fs::unlinkat(dir, &name, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => continue,
                Err(Errno::ISDIR) => {}
                Err(e) => return Err(e.into()),
            }
            if depth == 0 {
                deeper(dir, &name)?;
                continue;
            }
            let sub = rustix::fs::openat2(
                dir,
                &name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
                confined(),
            )?;
            empty_dir(&sub, depth - 1, until, deeper)?;
            match rustix::fs::unlinkat(dir, &name, AtFlags::REMOVEDIR) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}
