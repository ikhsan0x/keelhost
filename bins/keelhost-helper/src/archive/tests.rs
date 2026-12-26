use super::*;
use std::collections::BTreeMap;
use std::hash::Hasher;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;

/// The ids of this test: files it makes are the container root's.
fn me() -> IdBase {
    IdBase {
        uid: rustix::process::getuid().as_raw(),
        gid: rustix::process::getgid().as_raw(),
    }
}

fn open(path: &Path) -> OwnedFd {
    File::open(path).unwrap().into()
}

fn pack_dir(path: &Path) -> (Vec<u8>, Packed) {
    let mut tar = Vec::new();
    let packed = pack(&open(path), me(), &mut tar).unwrap();
    (tar, packed)
}

fn unpack_to(path: &Path, tar: &[u8]) -> Result<Unpacked, UnpackError> {
    unpack(tar, &open(path), me())
}

/// Path -> (kind and mode, size, modified, hash of the contents or target).
type Tree = BTreeMap<String, (u32, u64, i64, u64)>;

fn tree(root: &Path) -> Tree {
    fn walk(root: &Path, dir: &Path, out: &mut Tree) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let name = path.strip_prefix(root).unwrap().to_string_lossy();
            let data = if meta.is_symlink() {
                std::fs::read_link(&path)
                    .unwrap()
                    .into_os_string()
                    .into_encoded_bytes()
            } else if meta.is_file() {
                std::fs::read(&path).unwrap()
            } else {
                Vec::new()
            };
            let mut hash = std::hash::DefaultHasher::new();
            hash.write(&data);
            let size = if meta.is_dir() { 0 } else { meta.len() };
            let seen = (meta.mode(), size, meta.mtime(), hash.finish());
            out.insert(name.into(), seen);
            if meta.is_dir() {
                walk(root, &path, out);
            }
        }
    }
    let mut out = Tree::new();
    walk(root, root, &mut out);
    out
}

fn age(path: &Path, modified: i64) {
    rustix::fs::utimensat(
        rustix::fs::CWD,
        path,
        &times(modified),
        AtFlags::SYMLINK_NOFOLLOW,
    )
    .unwrap();
}

/// A bit of everything an app may keep.
fn fill(root: &Path) {
    let long = "n".repeat(255);
    std::fs::create_dir_all(root.join("uploads/2026").join(&long)).unwrap();
    std::fs::create_dir(root.join("empty dir")).unwrap();
    std::fs::write(root.join("app.db"), vec![7u8; 200_000]).unwrap();
    std::fs::write(root.join("empty"), "").unwrap();
    let deep = root.join("uploads/2026").join(&long).join("é.jpg");
    std::fs::write(&deep, "photo").unwrap();
    std::fs::hard_link(&deep, root.join("linked")).unwrap();
    symlink("../../elsewhere/file", root.join("uploads/link")).unwrap();
    symlink("x".repeat(400), root.join("nowhere")).unwrap();
    let mode = |p: &str, m| {
        std::fs::set_permissions(root.join(p), std::fs::Permissions::from_mode(m)).unwrap();
    };
    mode("app.db", 0o600);
    mode("empty", 0o755);
    mode("empty dir", 0o1777);
    age(&root.join("app.db"), 1_000_000_000);
    age(&root.join("nowhere"), -5);
    age(&deep, 1);
    age(&root.join("uploads/2026"), 1_100_000_000);
}

#[test]
fn a_volume_comes_back_as_it_was() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fill(from.path());
    let (tar, packed) = pack_dir(from.path());
    assert_eq!(packed.left_out, LeftOut::default());
    assert_eq!((packed.files, packed.bytes), (4, 200_005));
    let unpacked = unpack_to(to.path(), &tar).unwrap();
    assert_eq!((unpacked.files, unpacked.bytes), (4, 200_005));
    assert_eq!(tree(to.path()), tree(from.path()));
    // Two names, still one file.
    let linked = std::fs::metadata(to.path().join("linked")).unwrap();
    assert_eq!(linked.nlink(), 2);
    let root = std::fs::metadata(to.path()).unwrap();
    assert_eq!(root.mode() & 0o7777, DATA_MODE);
    // The same volume gives the same archive, so restic stores it once.
    assert!(pack_dir(from.path()).0 == tar);
}

/// Runs the system's tar, or gives `None` where there is none.
fn system_tar(args: &[&std::ffi::OsStr]) -> Option<String> {
    let done = std::process::Command::new("tar").args(args).output().ok()?;
    let errors = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{errors}");
    Some(String::from_utf8_lossy(&done.stdout).into_owned())
}

#[test]
fn any_tar_can_unpack_it() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fill(from.path());
    let holes = File::create(from.path().join("holes")).unwrap();
    for i in 0..40 {
        holes.write_all_at(b"data", i * 1_000_000).unwrap();
    }
    holes.set_len(100_000_000).unwrap();
    age(&from.path().join("holes"), 5);
    let file = to.path().join("v.tar");

    // Some systems have a tar that saves a link leading out of the archive
    // as a plain file. So such a link is checked in the listing only.
    std::fs::write(&file, pack_dir(from.path()).0).unwrap();
    let Some(list) = system_tar(&["-tvf".as_ref(), file.as_ref()]) else {
        return;
    };
    assert!(list.contains("uploads/link -> ../../elsewhere/file"));

    std::fs::remove_file(from.path().join("uploads/link")).unwrap();
    age(&from.path().join("uploads"), 7);
    std::fs::write(&file, pack_dir(from.path()).0).unwrap();
    let out = to.path().join("out");
    std::fs::create_dir(&out).unwrap();
    system_tar(&["-xpf".as_ref(), file.as_ref(), "-C".as_ref(), out.as_ref()]).unwrap();
    assert_eq!(tree(&out), tree(from.path()));
}

#[test]
fn files_with_holes_stay_small() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = File::create(from.path().join("sparse")).unwrap();
    file.write_all_at(b"start", 0).unwrap();
    file.write_all_at(b"middle", 1 << 30).unwrap();
    // Reading this to its end would take hours.
    file.set_len(1 << 42).unwrap();
    File::create(from.path().join("nothing"))
        .unwrap()
        .set_len(1 << 40)
        .unwrap();
    let (tar, packed) = pack_dir(from.path());
    assert!(tar.len() < 1 << 20, "{} bytes", tar.len());
    assert_eq!(packed.files, 2);
    unpack_to(to.path(), &tar).unwrap();
    let back = File::open(to.path().join("sparse")).unwrap();
    let meta = back.metadata().unwrap();
    assert_eq!(meta.len(), 1 << 42);
    assert!(meta.blocks() * 512 < 1 << 20);
    let mut middle = [0u8; 6];
    back.read_exact_at(&mut middle, 1 << 30).unwrap();
    assert_eq!(&middle, b"middle");
    let nothing = std::fs::metadata(to.path().join("nothing")).unwrap();
    assert_eq!((nothing.len(), nothing.blocks()), (1 << 40, 0));
}

#[test]
fn special_files_are_ignored_and_deep_ones_reported() {
    let t = tempfile::tempdir().unwrap();
    let fifo = t.path().join("pipe");
    let mode = Mode::from_raw_mode(0o600);
    rustix::fs::mknodat(rustix::fs::CWD, &fifo, FileType::Fifo, mode, 0).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(t.path().join("sock")).unwrap();
    let (tar, packed) = pack_dir(t.path());
    assert_eq!(packed, Packed::default());
    assert_eq!(tar, [0u8; 1024]);

    let deep = vec!["d"; MAX_DEPTH + 5].join("/");
    std::fs::create_dir_all(t.path().join(&deep)).unwrap();
    std::fs::write(t.path().join(&deep).join("f"), "x").unwrap();
    std::fs::write(t.path().join("kept"), "x").unwrap();
    let (tar, packed) = pack_dir(t.path());
    assert_eq!((packed.files, packed.left_out.count), (1, 1));
    assert!(packed.left_out.first[0].ends_with("nested too deeply"));
    let to = tempfile::tempdir().unwrap();
    unpack_to(to.path(), &tar).unwrap();
    assert!(to.path().join("kept").exists());
}

/// The app keeps growing, shrinking and replacing files while the volume
/// is read. The archive must stay readable.
#[test]
fn a_volume_that_changes_still_gives_a_whole_archive() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let t = tempfile::tempdir().unwrap();
    for i in 0..20 {
        std::fs::write(t.path().join(format!("f{i}")), vec![1u8; 300_000]).unwrap();
    }
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let (flag, dir) = (stop.clone(), t.path().to_path_buf());
    let app = std::thread::spawn(move || {
        for i in (0..20).cycle() {
            if flag.load(Ordering::Relaxed) {
                break;
            }
            let path = dir.join(format!("f{i}"));
            let file = File::options().write(true).open(&path).unwrap();
            file.set_len(1000 * i).unwrap();
            file.set_len(500_000).unwrap();
            let new = dir.join("new");
            std::fs::write(&new, vec![2u8; 300_000]).unwrap();
            std::fs::rename(&new, &path).unwrap();
        }
    });
    for _ in 0..30 {
        let (tar, _) = pack_dir(t.path());
        let to = tempfile::tempdir().unwrap();
        unpack_to(to.path(), &tar).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    app.join().unwrap();
}

#[test]
fn ids_are_the_containers() {
    let base = 165_536;
    assert_eq!(to_container(base, base), 0);
    assert_eq!(to_container(base + 33, base), 33);
    assert_eq!(to_container(base + 65_535, base), 65_535);
    // Host ids that no container has.
    for host in [0, 1000, base - 1, base + 65_536, u32::MAX] {
        assert_eq!(to_container(host, base), 0, "{host}");
    }
    assert_eq!(to_host(33, 100_000), Some(100_033));
    assert_eq!(to_host(65_536, 100_000), None);
    assert_eq!(to_host(1, u32::MAX), None);
}

/// Needs root, to give files away.
#[test]
fn owners_move_to_another_range() {
    if !rustix::process::getuid().is_root() {
        return;
    }
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ids = |uid, gid| IdBase { uid, gid };
    let make = |p: &str, id| {
        let path = from.path().join(p);
        std::fs::write(&path, p).unwrap();
        std::os::unix::fs::lchown(&path, Some(id), Some(id + 1)).unwrap();
    };
    make("www", 1033);
    make("not the container's", 0);
    symlink("www", from.path().join("link")).unwrap();
    std::os::unix::fs::lchown(from.path().join("link"), Some(1001), None).unwrap();
    let mut tar = Vec::new();
    pack(&open(from.path()), ids(1000, 1000), &mut tar).unwrap();
    unpack(tar.as_slice(), &open(to.path()), ids(2000, 3000)).unwrap();
    let owner = |p: &str| {
        let m = std::fs::symlink_metadata(to.path().join(p)).unwrap();
        (m.uid(), m.gid())
    };
    assert_eq!(owner("www"), (2033, 3034));
    assert_eq!(owner("not the container's"), (2000, 3000));
    assert_eq!(owner("link").0, 2001);
    assert_eq!(owner(""), (2000, 3000));
}

/// An archive of the given entries, whatever they are.
fn forged(entries: &[(&[u8], Kind, u32)]) -> Vec<u8> {
    let mut b = Builder::new(Vec::new());
    for (name, kind, mode) in entries {
        let entry = Entry {
            name: name.to_vec(),
            kind: kind.clone(),
            mode: *mode,
            uid: 0,
            gid: 0,
            modified: 0,
        };
        b.entry(&entry).unwrap();
        let stored = entry.stored();
        let data = vec![b'!'; usize::try_from(stored).unwrap()];
        b.out().write_all(&data).unwrap();
        b.pad(stored).unwrap();
    }
    b.finish().unwrap()
}

fn plain() -> Kind {
    Kind::File {
        size: 4,
        extents: None,
    }
}

fn to(target: &[u8]) -> Kind {
    Kind::Symlink {
        target: target.to_vec(),
    }
}

fn again(first: &[u8]) -> Kind {
    Kind::HardLink {
        first: first.to_vec(),
    }
}

#[test]
fn a_forged_archive_never_leaves_the_directory() {
    let t = tempfile::tempdir().unwrap();
    let outside = t.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret"), "secret").unwrap();
    let bytes = |p: std::path::PathBuf| p.into_os_string().into_encoded_bytes();
    let new = bytes(outside.join("new"));
    let secret = bytes(outside.join("secret"));
    let dir = bytes(outside.clone());
    let deep = vec!["d"; MAX_DEPTH + 1].join("/").into_bytes();
    let cases: Vec<Vec<(&[u8], Kind, u32)>> = vec![
        vec![(b"../outside/new", plain(), 0o644)],
        vec![(b"a/../../outside/new", plain(), 0o644)],
        vec![(&new, plain(), 0o644)],
        vec![(b"..", Kind::Dir, 0o755)],
        vec![(b".", Kind::Dir, 0o755)],
        vec![(b"", plain(), 0o644)],
        vec![(b"a//b", plain(), 0o644)],
        vec![(&deep, plain(), 0o644)],
        // Through a link that the archive brings along.
        vec![(b"l", to(&dir), 0o777), (b"l/new", plain(), 0o644)],
        vec![(b"l", to(b"../outside"), 0o777), (b"l/new", plain(), 0o644)],
        vec![(b"l", to(&dir), 0o777), (b"l", Kind::Dir, 0o777)],
        vec![(b"l", to(&new), 0o777), (b"l", plain(), 0o644)],
        // Another name for a file outside.
        vec![(b"h", again(b"../outside/secret"), 0o644)],
        vec![(b"h", again(&secret), 0o644)],
        vec![(b"l", to(&dir), 0o777), (b"h", again(b"l/secret"), 0o644)],
        vec![(b"l", to(&secret), 0o777), (b"h", again(b"l"), 0o644)],
        vec![(b"h", again(b"missing"), 0o644)],
        vec![(b"f", plain(), 0o644), (b"f", plain(), 0o644)],
        vec![(b"f", plain(), 0o644), (b"f/x", plain(), 0o644)],
        vec![(b"l", to(b""), 0o777)],
    ];
    for (i, case) in cases.iter().enumerate() {
        let data = t.path().join(format!("data{i}"));
        std::fs::create_dir(&data).unwrap();
        assert!(unpack_to(&data, &forged(case)).is_err(), "{case:?}");
    }
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    let meta = std::fs::metadata(outside.join("secret")).unwrap();
    assert_eq!((meta.len(), meta.nlink()), (6, 1));
}

#[test]
fn set_id_bits_do_not_come_back() {
    let t = tempfile::tempdir().unwrap();
    let tar = forged(&[(b"f", plain(), 0o6755), (b"d", Kind::Dir, 0o7777)]);
    unpack_to(t.path(), &tar).unwrap();
    let mode = |p: &str| {
        let meta = std::fs::metadata(t.path().join(p)).unwrap();
        meta.mode() & 0o7777
    };
    assert_eq!((mode("f"), mode("d")), (0o755, 0o1777));
}

#[test]
fn an_owner_outside_the_container_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let mut b = Builder::new(Vec::new());
    b.entry(&Entry {
        name: b"f".to_vec(),
        kind: Kind::Dir,
        mode: 0o755,
        uid: ID_RANGE,
        gid: 0,
        modified: 0,
    })
    .unwrap();
    let tar = b.finish().unwrap();
    let error = unpack_to(t.path(), &tar).unwrap_err().to_string();
    assert!(error.contains("owner"), "{error}");
}
