//! Everything in one app's volume, to and from an archive (ADR-0023).
//!
//! The app may change its volume while it is read, and the archive that is
//! unpacked comes from the panel, so neither is trusted. Both directions
//! work relative to open directories, never follow a link and never leave
//! the directory they were given (see `files`).
//!
//! Owners are stored as the container sees them: 0 is the container's
//! root, whatever id that is on this host. A backup made on one server
//! therefore fits another one with a different `dockremap` range, and an
//! archive cannot name a user of the host.

use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;

use kh_protocol::LeftOut;
use rustix::fs::{
    AtFlags, Dir, FileType, Gid, Mode, OFlags, SeekFrom, Stat, Timespec, Timestamps, Uid,
};
use rustix::io::Errno;

use crate::files::{FileError, confined, open_dir};
use crate::tar::{Builder, Entries, Entry, Extents, Kind, MAX_EXTENTS, TarError};
use crate::volume::DATA_MODE;

/// Directories inside each other. Each level keeps one open.
pub const MAX_DEPTH: usize = 128;

/// Files with several names that are remembered. One that is not is
/// stored once per name.
const MAX_LINKED: usize = 100_000;

const BUFFER: usize = 64 * 1024;

/// Container ids per namespace, as Docker maps them.
const ID_RANGE: u32 = 65_536;

/// The host ids of the container's root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdBase {
    pub uid: u32,
    pub gid: u32,
}

/// Ids outside the container's range belong to nobody the app knows. They
/// become its root, which owns the volume.
fn to_container(host: u32, base: u32) -> u32 {
    host.checked_sub(base)
        .filter(|id| *id < ID_RANGE)
        .unwrap_or(0)
}

fn to_host(id: u32, base: u32) -> Option<u32> {
    if id < ID_RANGE {
        base.checked_add(id)
    } else {
        None
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Packed {
    pub files: u64,
    pub bytes: u64,
    pub left_out: LeftOut,
}

/// Why one entry could not be read. The rest of the volume still can.
enum Skip {
    /// Gone, or replaced by something else, since its directory was read.
    Gone,
    Because(String),
}

impl From<Errno> for Skip {
    fn from(e: Errno) -> Self {
        match e {
            Errno::NOENT | Errno::LOOP | Errno::NOTDIR => Skip::Gone,
            e => Skip::Because(FileError::from(e).to_string()),
        }
    }
}

struct Packer<W> {
    tar: Builder<W>,
    ids: IdBase,
    /// Inode -> the first name it was stored under.
    linked: HashMap<u64, Vec<u8>>,
    packed: Packed,
    buffer: Vec<u8>,
}

/// Writes everything below `root` to `out`. Only a failure of `out` ends
/// it early. Sockets, pipes and devices hold no data and are not stored.
pub fn pack<W: Write>(root: &OwnedFd, ids: IdBase, out: W) -> std::io::Result<Packed> {
    let mut p = Packer {
        tar: Builder::new(out),
        ids,
        linked: HashMap::new(),
        packed: Packed::default(),
        buffer: vec![0; BUFFER],
    };
    p.directory(root, &mut Vec::new(), 0)?;
    p.tar.finish()?;
    Ok(p.packed)
}

impl<W: Write> Packer<W> {
    fn leave_out(&mut self, path: &[u8], skip: Skip) {
        if let Skip::Because(why) = skip {
            self.packed.left_out.add(path, &why);
        }
    }

    /// Stores what is in `dir`. The order is that of the directory, which
    /// stays the same between backups of the same volume, so restic finds
    /// the unchanged parts again.
    fn directory(
        &mut self,
        dir: &OwnedFd,
        path: &mut Vec<u8>,
        depth: usize,
    ) -> std::io::Result<()> {
        let entries = match Dir::read_from(dir) {
            Ok(entries) => entries,
            Err(e) => {
                self.leave_out(path, e.into());
                return Ok(());
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    self.leave_out(path, e.into());
                    break;
                }
            };
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            let parent = path.len();
            if parent > 0 {
                path.push(b'/');
            }
            path.extend_from_slice(name);
            self.member(dir, name, path, depth)?;
            path.truncate(parent);
        }
        Ok(())
    }

    fn member(
        &mut self,
        dir: &OwnedFd,
        name: &[u8],
        path: &mut Vec<u8>,
        depth: usize,
    ) -> std::io::Result<()> {
        let done = match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => match FileType::from_raw_mode(st.st_mode) {
                FileType::Directory => return self.subdirectory(dir, name, path, depth),
                FileType::RegularFile => return self.file(dir, name, path),
                FileType::Symlink => match rustix::fs::readlinkat(dir, name, Vec::new()) {
                    Ok(target) => {
                        let target = target.into_bytes();
                        let entry = self.entry(path, Kind::Symlink { target }, &st);
                        return self.tar.entry(&entry);
                    }
                    // INVAL: it is no link any more.
                    Err(Errno::INVAL) => Err(Skip::Gone),
                    Err(e) => Err(e.into()),
                },
                _ => Ok(()),
            },
            Err(e) => Err(Skip::from(e)),
        };
        if let Err(skip) = done {
            self.leave_out(path, skip);
        }
        Ok(())
    }

    fn entry(&self, path: &[u8], kind: Kind, st: &Stat) -> Entry {
        Entry {
            name: path.to_vec(),
            kind,
            mode: st.st_mode & 0o7777,
            uid: to_container(st.st_uid, self.ids.uid),
            gid: to_container(st.st_gid, self.ids.gid),
            modified: st.st_mtime,
        }
    }

    /// The directory itself comes after its contents. Whoever unpacks that
    /// in order can set its time and mode at once and be done with it.
    fn subdirectory(
        &mut self,
        dir: &OwnedFd,
        name: &[u8],
        path: &mut Vec<u8>,
        depth: usize,
    ) -> std::io::Result<()> {
        if depth + 1 >= MAX_DEPTH {
            self.leave_out(path, Skip::Because("nested too deeply".into()));
            return Ok(());
        }
        let opened = open_below(dir, name, OFlags::DIRECTORY)
            .and_then(|sub| rustix::fs::fstat(&sub).map(|st| (sub, st)));
        match opened {
            Ok((sub, st)) => {
                self.directory(&sub, path, depth + 1)?;
                let entry = self.entry(path, Kind::Dir, &st);
                self.tar.entry(&entry)
            }
            Err(e) => {
                self.leave_out(path, e.into());
                Ok(())
            }
        }
    }

    fn file(&mut self, dir: &OwnedFd, name: &[u8], path: &[u8]) -> std::io::Result<()> {
        // NONBLOCK: a pipe that took its place must not hang the helper.
        let opened = open_below(dir, name, OFlags::NONBLOCK | OFlags::NOCTTY)
            .map_err(Skip::from)
            .and_then(|fd| {
                let st = rustix::fs::fstat(&fd)?;
                if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
                    return Err(Skip::Gone);
                }
                let extents = extents(&fd, &st)?;
                Ok((File::from(fd), st, extents))
            });
        let (file, st, extents) = match opened {
            Ok(opened) => opened,
            Err(skip) => {
                self.leave_out(path, skip);
                return Ok(());
            }
        };
        self.packed.files += 1;
        if st.st_nlink > 1 {
            if let Some(first) = self.linked.get(&st.st_ino) {
                let first = first.clone();
                let entry = self.entry(path, Kind::HardLink { first }, &st);
                return self.tar.entry(&entry);
            }
            if self.linked.len() < MAX_LINKED {
                self.linked.insert(st.st_ino, path.to_vec());
            }
        }
        let size = u64::try_from(st.st_size).unwrap_or(0);
        let whole = [(0, size)];
        let pieces = extents.clone();
        let entry = self.entry(path, Kind::File { size, extents }, &st);
        self.tar.entry(&entry)?;
        let mut complete = true;
        for (at, len) in pieces.as_deref().unwrap_or(&whole) {
            complete &= self.data(&file, *at, *len)?;
        }
        let stored = entry.stored();
        self.packed.bytes = self.packed.bytes.saturating_add(stored);
        if !complete {
            let why = Skip::Because("part of it could not be read".into());
            self.leave_out(path, why);
        }
        self.tar.pad(stored)
    }

    /// Copies exactly `len` bytes from `at`: the header promised them. A
    /// file that got shorter meanwhile is filled up with zeros, as GNU tar
    /// does. Returns false if reading failed.
    fn data(&mut self, file: &File, at: u64, len: u64) -> std::io::Result<bool> {
        let (mut done, mut complete) = (0, true);
        while done < len {
            let want = usize::try_from(len - done).map_or(BUFFER, |n| n.min(BUFFER));
            let n = match file.read_at(&mut self.buffer[..want], at + done) {
                Ok(0) => {
                    self.buffer[..want].fill(0);
                    want
                }
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    complete = false;
                    self.buffer[..want].fill(0);
                    want
                }
            };
            self.tar.out().write_all(&self.buffer[..n])?;
            done += n as u64;
        }
        Ok(complete)
    }
}

fn open_below(dir: impl AsFd, name: &[u8], flags: OFlags) -> Result<OwnedFd, Errno> {
    rustix::fs::openat2(
        dir,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | flags,
        Mode::empty(),
        confined(),
    )
}

/// Where a file with holes has data. Without this, a file that takes a few
/// KiB but claims to be terabytes long would be read to its end.
fn extents(fd: &OwnedFd, st: &Stat) -> Result<Option<Extents>, Skip> {
    let size = u64::try_from(st.st_size).unwrap_or(0);
    let allocated = u64::try_from(st.st_blocks).unwrap_or(0).saturating_mul(512);
    if allocated >= size {
        return Ok(None);
    }
    let mut extents = Extents::new();
    let mut at = 0;
    while at < size {
        let start = match rustix::fs::seek(fd, SeekFrom::Data(at)) {
            Ok(start) => start,
            Err(Errno::NXIO) => break,
            Err(e) => return Err(e.into()),
        };
        if start >= size {
            break;
        }
        // There is always a hole at the end of the file.
        let end = rustix::fs::seek(fd, SeekFrom::Hole(start))?.min(size);
        if end <= start {
            break;
        }
        if extents.len() == MAX_EXTENTS {
            return Err(Skip::Because("it has too many holes".into()));
        }
        extents.push((start, end - start));
        at = end;
    }
    Ok(Some(extents))
}

#[derive(Debug)]
pub enum UnpackError {
    Archive(TarError),
    /// The volume did not take it, usually because it is full.
    Volume {
        name: String,
        error: FileError,
    },
}

impl std::fmt::Display for UnpackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnpackError::Archive(e) => e.fmt(f),
            UnpackError::Volume { name, error } => write!(f, "{error} (at {name:?})"),
        }
    }
}

impl std::error::Error for UnpackError {}

impl From<TarError> for UnpackError {
    fn from(e: TarError) -> Self {
        UnpackError::Archive(e)
    }
}

const fn invalid(why: &'static str) -> UnpackError {
    UnpackError::Archive(TarError::Invalid(why))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Unpacked {
    pub files: u64,
    pub bytes: u64,
}

/// Splits a path into its directory (empty for the top) and last name.
/// Only plain names, so it stays below wherever it starts.
fn split(path: &[u8]) -> Result<(&[u8], &[u8]), UnpackError> {
    let mut depth = 0;
    for name in path.split(|b| *b == b'/') {
        depth += 1;
        if name.is_empty()
            || name == b"."
            || name == b".."
            || name.len() > 255
            || name.contains(&0)
            || depth > MAX_DEPTH
        {
            return Err(invalid("a path that is not allowed"));
        }
    }
    Ok(match path.iter().rposition(|b| *b == b'/') {
        Some(at) => (&path[..at], &path[at + 1..]),
        None => (&[], path),
    })
}

struct Unpacker<'a> {
    root: &'a OwnedFd,
    ids: IdBase,
    /// The directory of the last entry: the next is usually beside it.
    last: Option<(Vec<u8>, OwnedFd)>,
    buffer: Vec<u8>,
    unpacked: Unpacked,
}

/// Unpacks an archive into `root`, an empty directory that nobody else
/// can reach yet. Fails on anything [`pack`] would not have written.
pub fn unpack(input: impl Read, root: &OwnedFd, ids: IdBase) -> Result<Unpacked, UnpackError> {
    let mut entries = Entries::new(input);
    let mut u = Unpacker {
        root,
        ids,
        last: None,
        buffer: vec![0; BUFFER],
        unpacked: Unpacked::default(),
    };
    while let Some(entry) = entries.next_entry()? {
        let stored = entry.stored();
        u.entry(&entry, entries.input())?;
        entries.skip_padding(stored)?;
    }
    own(root, (ids.uid, ids.gid), DATA_MODE)
        .map_err(|e| volume(b"", e))
        .map(|()| u.unpacked)
}

fn volume(name: &[u8], error: impl Into<FileError>) -> UnpackError {
    UnpackError::Volume {
        name: String::from_utf8_lossy(name).chars().take(200).collect(),
        error: error.into(),
    }
}

fn own(fd: impl AsFd, (uid, gid): (u32, u32), mode: u32) -> Result<(), Errno> {
    let fd = fd.as_fd();
    rustix::fs::fchown(fd, Some(Uid::from_raw(uid)), Some(Gid::from_raw(gid)))?;
    // Never set-uid or set-gid.
    rustix::fs::fchmod(fd, Mode::from_raw_mode(mode & 0o1777))
}

fn times(modified: i64) -> Timestamps {
    let at = Timespec {
        tv_sec: modified,
        tv_nsec: 0,
    };
    Timestamps {
        last_access: at,
        last_modification: at,
    }
}

impl Unpacker<'_> {
    fn owner(&self, e: &Entry) -> Result<(u32, u32), UnpackError> {
        to_host(e.uid, self.ids.uid)
            .zip(to_host(e.gid, self.ids.gid))
            .ok_or(invalid("an owner outside the container"))
    }

    /// Opens a directory below the root, making what is missing. A
    /// directory gets its own owner, mode and time when its entry comes.
    fn parent(&mut self, path: &[u8]) -> Result<OwnedFd, UnpackError> {
        if let Some((last, fd)) = &self.last
            && last == path
        {
            return fd.try_clone().map_err(|e| volume(path, e));
        }
        let mut dir = open_dir(self.root, "").map_err(|e| volume(path, e))?;
        for name in path.split(|b| *b == b'/').filter(|n| !n.is_empty()) {
            let next = match open_below(&dir, name, OFlags::DIRECTORY) {
                Err(Errno::NOENT) => rustix::fs::mkdirat(&dir, name, Mode::from_raw_mode(0o700))
                    .and_then(|()| open_below(&dir, name, OFlags::DIRECTORY))
                    .and_then(|new| own(&new, (self.ids.uid, self.ids.gid), 0o755).map(|()| new)),
                other => other,
            };
            dir = next.map_err(|e| volume(path, e))?;
        }
        let copy = dir.try_clone().map_err(|e| volume(path, e))?;
        self.last = Some((path.to_vec(), copy));
        Ok(dir)
    }

    fn entry(&mut self, e: &Entry, input: &mut impl Read) -> Result<(), UnpackError> {
        let owner = self.owner(e)?;
        let (dir, name) = split(&e.name)?;
        let dir = self.parent(dir)?;
        let fail = |error: Errno| match error {
            Errno::EXIST => invalid("the same name twice"),
            error => volume(&e.name, error),
        };
        match &e.kind {
            Kind::Dir => {
                match rustix::fs::mkdirat(&dir, name, Mode::from_raw_mode(0o700)) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(error) => return Err(fail(error)),
                }
                let new = open_below(&dir, name, OFlags::DIRECTORY).map_err(fail)?;
                own(&new, owner, e.mode)
                    .and_then(|()| rustix::fs::futimens(&new, &times(e.modified)))
                    .map_err(fail)
            }
            Kind::File { size, extents } => {
                self.unpacked.files += 1;
                let fd = rustix::fs::openat(
                    &dir,
                    name,
                    OFlags::WRONLY
                        | OFlags::CREATE
                        | OFlags::EXCL
                        | OFlags::NOFOLLOW
                        | OFlags::CLOEXEC,
                    Mode::from_raw_mode(0o600),
                )
                .map_err(fail)?;
                let file = File::from(fd);
                match extents {
                    Some(extents) => {
                        file.set_len(*size).map_err(|e2| volume(&e.name, e2))?;
                        for (at, len) in extents {
                            self.data(&e.name, input, &file, *at, *len)?;
                        }
                    }
                    None => self.data(&e.name, input, &file, 0, *size)?,
                }
                own(&file, owner, e.mode)
                    .and_then(|()| rustix::fs::futimens(&file, &times(e.modified)))
                    .map_err(fail)
            }
            Kind::Symlink { target } => {
                if target.is_empty() || target.len() > 4095 || target.contains(&0) {
                    return Err(invalid("a link to nowhere"));
                }
                let (uid, gid) = (Uid::from_raw(owner.0), Gid::from_raw(owner.1));
                let flags = AtFlags::SYMLINK_NOFOLLOW;
                rustix::fs::symlinkat(target.as_slice(), &dir, name)
                    .and_then(|()| rustix::fs::chownat(&dir, name, Some(uid), Some(gid), flags))
                    .and_then(|()| rustix::fs::utimensat(&dir, name, &times(e.modified), flags))
                    .map_err(fail)
            }
            Kind::HardLink { first } => {
                self.unpacked.files += 1;
                let (first_dir, first_name) = split(first)?;
                let first_dir = self.parent(first_dir)?;
                match rustix::fs::statat(&first_dir, first_name, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile => {}
                    Ok(_) | Err(Errno::NOENT) => {
                        return Err(invalid("a second name without a first"));
                    }
                    Err(error) => return Err(fail(error)),
                }
                rustix::fs::linkat(&first_dir, first_name, &dir, name, AtFlags::empty())
                    .map_err(fail)
            }
        }
    }

    fn data(
        &mut self,
        name: &[u8],
        input: &mut impl Read,
        file: &File,
        at: u64,
        len: u64,
    ) -> Result<(), UnpackError> {
        let mut done = 0;
        while done < len {
            let want = usize::try_from(len - done).map_or(BUFFER, |n| n.min(BUFFER));
            let n = match input.read(&mut self.buffer[..want]) {
                Ok(0) => return Err(TarError::Read(ErrorKind::UnexpectedEof.into()).into()),
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(TarError::Read(e).into()),
            };
            file.write_all_at(&self.buffer[..n], at + done)
                .map_err(|e| volume(name, e))?;
            done += n as u64;
        }
        self.unpacked.bytes = self.unpacked.bytes.saturating_add(len);
        Ok(())
    }
}

#[cfg(test)]
#[path = "archive/tests.rs"]
mod tests;
