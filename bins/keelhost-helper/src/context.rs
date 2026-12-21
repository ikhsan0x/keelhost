//! Files the panel leaves for the helper: build contexts, and uploads for
//! an app's volume.
//!
//! The panel writes `<build dir>/<app>/<build>.tar` or
//! `<upload dir>/<upload>.bin`; the request names
//! neither the directory nor the file. The helper derives the path, opens
//! it with `openat2` so that no component may be a symlink or a magic
//! link, and then checks the open file itself: a regular file, owned by an
//! allowed panel UID, with a single link and a bounded size. A root-owned
//! file such as `/etc/shadow` therefore cannot reach Docker or a volume,
//! whether the
//! panel tries a symlink, a hard link or a renamed directory.

use std::fs::File;
use std::path::Path;

use kh_protocol::AppName;
use rustix::fs::{FileType, Mode, OFlags, ResolveFlags};

#[derive(Debug)]
pub enum ContextError {
    /// The directory or file could not be opened (missing, symlink, …).
    Open(std::io::Error),
    NotRegular,
    WrongOwner(u32),
    Linked(u64),
    TooLarge {
        size: u64,
        max: u64,
    },
    Empty,
}

impl std::fmt::Display for ContextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ContextError::Open(e) => write!(f, "cannot open the panel's file: {e}"),
            ContextError::NotRegular => f.write_str("the panel's file is not a regular file"),
            ContextError::WrongOwner(uid) => {
                write!(f, "the panel's file is owned by uid {uid}, not the panel")
            }
            ContextError::Linked(n) => write!(f, "the panel's file has {n} hard links"),
            ContextError::TooLarge { size, max } => {
                write!(f, "the panel's file is {size} bytes; the limit is {max}")
            }
            ContextError::Empty => f.write_str("the build context is empty"),
        }
    }
}

impl std::error::Error for ContextError {}

/// Path of a context relative to the build directory. Derived here, never
/// taken from the request.
pub fn relative_path(app: &AppName, build: u64) -> String {
    format!("{}/{build}.tar", app.as_str())
}

/// Opens and checks one build context. Returns the file and its size.
pub fn open(
    build_dir: &Path,
    app: &AppName,
    build: u64,
    owners: &[u32],
    max_bytes: u64,
) -> Result<(File, u64), ContextError> {
    let (file, size) = open_panel_file(build_dir, &relative_path(app, build), owners, max_bytes)?;
    if size == 0 {
        return Err(ContextError::Empty);
    }
    Ok((file, size))
}

/// Opens and checks one upload, which may be empty.
pub fn open_upload(
    upload_dir: &Path,
    upload: u64,
    owners: &[u32],
    max_bytes: u64,
) -> Result<(File, u64), ContextError> {
    open_panel_file(upload_dir, &format!("{upload}.bin"), owners, max_bytes)
}

fn open_panel_file(
    base: &Path,
    relative: &str,
    owners: &[u32],
    max_bytes: u64,
) -> Result<(File, u64), ContextError> {
    let no_links = ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    let dir = rustix::fs::openat2(
        rustix::fs::CWD,
        base,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        no_links,
    )
    .map_err(|e| ContextError::Open(e.into()))?;
    // NONBLOCK: opening a FIFO must not hang the helper; it is refused by
    // the file-type check right after.
    let fd = rustix::fs::openat2(
        &dir,
        relative,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NOCTTY | OFlags::NONBLOCK,
        Mode::empty(),
        no_links | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV,
    )
    .map_err(|e| ContextError::Open(e.into()))?;
    let st = rustix::fs::fstat(&fd).map_err(|e| ContextError::Open(e.into()))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(ContextError::NotRegular);
    }
    if !owners.contains(&st.st_uid) {
        return Err(ContextError::WrongOwner(st.st_uid));
    }
    #[allow(clippy::useless_conversion)] // nlink_t is u32 on some targets
    let links = u64::from(st.st_nlink);
    if links != 1 {
        return Err(ContextError::Linked(links));
    }
    let size = u64::try_from(st.st_size).unwrap_or(u64::MAX);
    if size > max_bytes {
        return Err(ContextError::TooLarge {
            size,
            max: max_bytes,
        });
    }
    Ok((File::from(fd), size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn uid() -> u32 {
        rustix::process::getuid().as_raw()
    }

    fn setup() -> (tempfile::TempDir, AppName) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("blog")).unwrap();
        (dir, AppName::parse("blog").unwrap())
    }

    #[test]
    fn opens_a_plain_file() {
        let (dir, app) = setup();
        std::fs::write(dir.path().join("blog/3.tar"), b"tar bytes").unwrap();
        let (_, size) = open(dir.path(), &app, 3, &[uid()], 1024).unwrap();
        assert_eq!(size, 9);
    }

    #[test]
    fn refuses_symlinks_anywhere_on_the_path() {
        let (dir, app) = setup();
        let secret = dir.path().join("secret");
        std::fs::write(&secret, b"root only").unwrap();
        symlink(&secret, dir.path().join("blog/1.tar")).unwrap();
        assert!(matches!(
            open(dir.path(), &app, 1, &[uid()], 1024),
            Err(ContextError::Open(_))
        ));

        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("2.tar"), b"x").unwrap();
        symlink(&elsewhere, dir.path().join("other")).unwrap();
        let other = AppName::parse("other").unwrap();
        assert!(matches!(
            open(dir.path(), &other, 2, &[uid()], 1024),
            Err(ContextError::Open(_))
        ));

        // A symlinked build directory itself is refused too.
        let link = dir.path().join("builds-link");
        symlink(dir.path(), &link).unwrap();
        std::fs::write(dir.path().join("blog/4.tar"), b"x").unwrap();
        assert!(matches!(
            open(&link, &app, 4, &[uid()], 1024),
            Err(ContextError::Open(_))
        ));
    }

    #[test]
    fn refuses_hard_links_other_owners_and_odd_files() {
        let (dir, app) = setup();
        let original = dir.path().join("original");
        std::fs::write(&original, b"x").unwrap();
        std::fs::hard_link(&original, dir.path().join("blog/1.tar")).unwrap();
        assert!(matches!(
            open(dir.path(), &app, 1, &[uid()], 1024),
            Err(ContextError::Linked(2))
        ));

        std::fs::write(dir.path().join("blog/2.tar"), b"x").unwrap();
        assert!(matches!(
            open(dir.path(), &app, 2, &[uid().wrapping_add(1)], 1024),
            Err(ContextError::WrongOwner(_))
        ));

        std::fs::create_dir(dir.path().join("blog/3.tar")).unwrap();
        assert!(matches!(
            open(dir.path(), &app, 3, &[uid()], 1024),
            Err(ContextError::NotRegular)
        ));

        rustix::fs::mknodat(
            rustix::fs::CWD,
            dir.path().join("blog/4.tar"),
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        assert!(matches!(
            open(dir.path(), &app, 4, &[uid()], 1024),
            Err(ContextError::NotRegular)
        ));
    }

    #[test]
    fn enforces_the_size_limit() {
        let (dir, app) = setup();
        std::fs::write(dir.path().join("blog/1.tar"), vec![0u8; 2048]).unwrap();
        assert!(matches!(
            open(dir.path(), &app, 1, &[uid()], 1024),
            Err(ContextError::TooLarge { size: 2048, .. })
        ));
        std::fs::write(dir.path().join("blog/2.tar"), b"").unwrap();
        assert!(matches!(
            open(dir.path(), &app, 2, &[uid()], 1024),
            Err(ContextError::Empty)
        ));
    }
}
