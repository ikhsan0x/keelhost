//! Security regression tests for files in app volumes (ADR-0017): whatever
//! the panel asks for and whatever the app put into its volume, the helper
//! never leaves that volume's `data/` directory.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use keelhost_tests::{Harness, VolumeEnv};
use kh_protocol::{
    AppName, ErrorCode, FRAME_HEADER_LEN, FileKind, FileVersion, ListDir, MakeDir, OkDetail,
    Operation, Outcome, ReadFile, RemovePath, RenamePath, Request, VolumePath, WriteFile,
    WriteMode,
};

fn app(name: &str) -> AppName {
    AppName::parse(name).unwrap()
}

fn path(p: &str) -> VolumePath {
    VolumePath::parse(p).unwrap()
}

fn list(name: &str, p: &str, offset: u32) -> Operation {
    Operation::VolumeListDir(ListDir {
        app: app(name),
        path: path(p),
        offset,
    })
}

fn read(name: &str, p: &str, offset: u64) -> Operation {
    Operation::VolumeReadFile(ReadFile {
        app: app(name),
        path: path(p),
        offset,
    })
}

fn write(p: &str, upload: u64, write: WriteMode) -> Operation {
    Operation::VolumeWriteFile(WriteFile {
        app: app("blog"),
        path: path(p),
        upload,
        write,
    })
}

fn make_dir(p: &str) -> Operation {
    Operation::VolumeMakeDir(MakeDir {
        app: app("blog"),
        path: path(p),
    })
}

fn rename(from: &str, to: &str) -> Operation {
    Operation::VolumeRename(RenamePath {
        app: app("blog"),
        from: path(from),
        to: path(to),
    })
}

fn remove(p: &str, recursive: bool) -> Operation {
    Operation::VolumeRemove(RemovePath {
        app: app("blog"),
        path: path(p),
        recursive,
    })
}

fn call(h: &Harness, op: Operation) -> Result<OkDetail, ErrorCode> {
    match h.call(&Request::new(5, op)).unwrap().outcome {
        Outcome::Ok(detail) => Ok(detail),
        Outcome::Err { code, .. } => Err(code),
    }
}

fn content(h: &Harness, p: &str) -> Result<(Vec<u8>, FileVersion), ErrorCode> {
    match call(h, read("blog", p, 0))? {
        OkDetail::FileChunk { data, version, .. } => Ok((data.0, version)),
        other => panic!("expected FileChunk, got {other:?}"),
    }
}

fn names(h: &Harness, p: &str) -> Vec<(String, FileKind)> {
    match call(h, list("blog", p, 0)) {
        Ok(OkDetail::DirListed { entries, .. }) => {
            entries.into_iter().map(|e| (e.name, e.kind)).collect()
        }
        other => panic!("expected DirListed, got {other:?}"),
    }
}

#[test]
fn files_are_written_read_listed_renamed_and_removed() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    let h = &v.h;
    call(h, make_dir("uploads")).unwrap();
    let bytes: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
    h.write_upload(7, &bytes);
    call(h, write("uploads/photo 1.jpg", 7, WriteMode::Create)).unwrap();
    let meta = std::fs::metadata(data.join("uploads/photo 1.jpg")).unwrap();
    assert_eq!(meta.permissions().mode() & 0o7777, 0o644);
    assert_eq!(meta.uid(), std::fs::metadata(&data).unwrap().uid());

    // Read in pieces, all of one version.
    let (mut got, mut versions) = (Vec::new(), Vec::new());
    loop {
        let at = got.len() as u64;
        let Ok(OkDetail::FileChunk {
            data,
            size,
            version,
        }) = call(h, read("blog", "uploads/photo 1.jpg", at))
        else {
            panic!("read failed at {at}");
        };
        assert_eq!(size, 70_000);
        versions.push(version);
        if data.0.is_empty() {
            break;
        }
        got.extend(data.0);
    }
    assert!(got == bytes);
    versions.dedup();
    assert_eq!(versions.len(), 1);
    assert!(matches!(
        call(h, read("blog", "uploads/photo 1.jpg", u64::MAX)),
        Ok(OkDetail::FileChunk { data, .. }) if data.0.is_empty()
    ));

    std::fs::write(data.join("a.txt"), "a").unwrap();
    assert_eq!(
        names(h, ""),
        [
            ("uploads".into(), FileKind::Dir),
            ("a.txt".into(), FileKind::File)
        ]
    );
    call(h, rename("a.txt", "uploads/b.txt")).unwrap();
    assert!(!data.join("a.txt").exists());
    // Never over something, and a full directory needs `recursive`.
    std::fs::write(data.join("a.txt"), "a").unwrap();
    assert_eq!(
        call(h, rename("a.txt", "uploads/b.txt")),
        Err(ErrorCode::Conflict)
    );
    assert_eq!(call(h, make_dir("uploads")), Err(ErrorCode::Conflict));
    assert_eq!(call(h, remove("uploads", false)), Err(ErrorCode::Conflict));
    call(h, remove("uploads", true)).unwrap();
    call(h, remove("a.txt", false)).unwrap();
    assert!(names(h, "").is_empty());
    assert_eq!(call(h, remove("a.txt", false)), Err(ErrorCode::NotFound));
    assert_eq!(call(h, list("blog", "gone", 0)), Err(ErrorCode::NotFound));
}

#[test]
fn an_edit_never_overwrites_a_newer_version() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    let h = &v.h;
    let file = data.join("config.yml");
    std::fs::write(&file, "one").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o6600)).unwrap();
    let (_, version) = content(h, "config.yml").unwrap();
    h.write_upload(1, b"two");
    let edit = write("config.yml", 1, WriteMode::Update { version });
    let Ok(OkDetail::FileWritten { version: new }) = call(h, edit.clone()) else {
        panic!("the edit failed");
    };
    // Keeps the mode, without set-uid and set-gid.
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o600);
    assert_eq!(content(h, "config.yml").unwrap(), (b"two".to_vec(), new));
    assert_eq!(call(h, edit.clone()), Err(ErrorCode::Conflict));
    std::fs::remove_file(&file).unwrap();
    assert_eq!(call(h, edit), Err(ErrorCode::NotFound));
    assert!(names(h, "").is_empty(), "a temporary file was left behind");
    // An empty file is fine, and `Create` does not replace.
    h.write_upload(2, b"");
    call(h, write("empty", 2, WriteMode::Create)).unwrap();
    assert_eq!(
        call(h, write("empty", 1, WriteMode::Create)),
        Err(ErrorCode::Conflict)
    );
    call(h, write("empty", 1, WriteMode::Replace)).unwrap();
    assert_eq!(content(h, "empty").unwrap().0, b"two");
}

/// Puts a secret next to the volume and links to it from inside.
fn with_links(v: &VolumeEnv) -> std::path::PathBuf {
    let data = v.mounted("blog", 1);
    let other = v.mounted("shop", 2);
    std::fs::write(other.join("secret"), "secret").unwrap();
    std::fs::create_dir(other.join("dir")).unwrap();
    std::fs::write(other.join("dir/keep"), "keep").unwrap();
    symlink(other.join("secret"), data.join("abs")).unwrap();
    symlink("../../shop/data/secret", data.join("rel")).unwrap();
    symlink(&other, data.join("dir")).unwrap();
    symlink("/proc/self/root", data.join("magic")).unwrap();
    other
}

#[test]
fn symlinks_are_shown_and_never_followed() {
    let v = VolumeEnv::start();
    let other = with_links(&v);
    let h = &v.h;
    assert!(names(h, "").iter().all(|(_, k)| *k == FileKind::Symlink));
    h.write_upload(1, b"evil");
    for op in [
        read("blog", "abs", 0),
        read("blog", "rel", 0),
        read("blog", "dir/secret", 0),
        read("blog", "magic/etc/hostname", 0),
        list("blog", "dir", 0),
        list("blog", "magic", 0),
        write("abs", 1, WriteMode::Replace),
        write("dir/secret", 1, WriteMode::Replace),
        write("dir/new", 1, WriteMode::Create),
        make_dir("dir/new"),
        rename("dir/secret", "mine"),
        rename("abs", "dir/abs"),
        remove("dir/secret", false),
        remove("dir/dir", true),
    ] {
        assert_eq!(call(h, op.clone()), Err(ErrorCode::Conflict), "{op:?}");
    }
    // Removing a link removes the link, also inside a directory.
    call(h, make_dir("d")).unwrap();
    call(h, rename("dir", "d/dir")).unwrap();
    call(h, remove("d", true)).unwrap();
    call(h, remove("abs", true)).unwrap();
    assert_eq!(
        std::fs::read_to_string(other.join("secret")).unwrap(),
        "secret"
    );
    assert!(other.join("dir/keep").exists());
    assert_eq!(std::fs::read_dir(&other).unwrap().count(), 2);
}

#[test]
fn other_volumes_and_unmounted_volumes_are_out_of_reach() {
    let v = VolumeEnv::start();
    v.mounted("blog", 1);
    // Only a directory: its image is not mounted.
    std::fs::create_dir_all(v.dir.join("mnt/wiki/data")).unwrap();
    std::fs::write(v.dir.join("mnt/wiki/data/f"), "x").unwrap();
    for name in ["wiki", "none"] {
        assert_eq!(call(&v.h, list(name, "", 0)), Err(ErrorCode::Upstream));
        assert_eq!(call(&v.h, read(name, "f", 0)), Err(ErrorCode::Upstream));
    }
    // Without a volume directory the operations are off.
    let h = Harness::start(None, vec![]);
    assert_eq!(call(&h, list("blog", "", 0)), Err(ErrorCode::Conflict));
}

#[test]
fn the_volume_itself_cannot_be_changed() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    v.h.write_upload(1, b"x");
    for op in [
        read("blog", "", 0),
        write("", 1, WriteMode::Replace),
        write("f", 0, WriteMode::Replace),
        make_dir(""),
        rename("", "x"),
        rename("x", ""),
        remove("", true),
        list("keelhost", "", 0),
    ] {
        assert_eq!(
            call(&v.h, op.clone()),
            Err(ErrorCode::InvariantViolation),
            "{op:?}"
        );
    }
    assert!(data.is_dir());
}

#[test]
fn bad_paths_and_extra_fields_do_not_parse() {
    let v = VolumeEnv::start();
    v.mounted("blog", 1);
    for args in [
        r#"{"name":"volume.read_file","args":{"app":"blog","path":"../x","offset":0}}"#,
        r#"{"name":"volume.read_file","args":{"app":"blog","path":"/etc/shadow","offset":0}}"#,
        r#"{"name":"volume.list_dir","args":{"app":"../blog","path":"","offset":0}}"#,
        r#"{"name":"volume.write_file","args":{"app":"blog","path":"a","upload":1,"write":{"mode":"create"},"source":"/etc/shadow"}}"#,
        r#"{"name":"volume.write_file","args":{"app":"blog","path":"a","upload":"../1","write":{"mode":"create"}}}"#,
        r#"{"name":"volume.make_dir","args":{"app":"blog","path":"a","mode":511}}"#,
    ] {
        let body = format!(r#"{{"version":17,"id":1,"op":{args}}}"#);
        let mut frame = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
        assert_eq!(frame.len(), FRAME_HEADER_LEN);
        frame.extend(body.as_bytes());
        match v.h.call_raw(&frame).unwrap().outcome {
            Outcome::Err { code, .. } => assert_eq!(code, ErrorCode::Malformed, "{args}"),
            other => panic!("{args}: {other:?}"),
        }
    }
}

#[test]
fn uploads_must_be_the_panels_own_plain_files() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    let uploads = v.h.dir.path().join("uploads");
    let secret = v.root.join("secret");
    std::fs::write(&secret, "secret").unwrap();
    symlink(&secret, uploads.join("1.bin")).unwrap();
    std::fs::hard_link(&secret, uploads.join("2.bin")).unwrap();
    std::fs::create_dir(uploads.join("3.bin")).unwrap();
    // Sparse, one byte over the limit.
    std::fs::File::create(uploads.join("4.bin"))
        .unwrap()
        .set_len(WriteFile::MAX_BYTES + 1)
        .unwrap();
    for upload in 1..=5 {
        assert_eq!(
            call(&v.h, write("f", upload, WriteMode::Create)),
            Err(ErrorCode::InvariantViolation),
            "{upload}"
        );
    }
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
}

#[test]
fn special_files_do_not_hang_the_helper() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    rustix::fs::mknodat(
        rustix::fs::CWD,
        data.join("pipe"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    assert_eq!(names(&v.h, ""), [("pipe".into(), FileKind::Other)]);
    v.h.write_upload(1, b"x");
    assert_eq!(
        call(&v.h, read("blog", "pipe", 0)),
        Err(ErrorCode::Conflict)
    );
    assert_eq!(
        call(&v.h, write("pipe", 1, WriteMode::Replace)),
        Err(ErrorCode::Conflict)
    );
    call(&v.h, remove("pipe", false)).unwrap();
}

#[test]
fn large_directories_come_in_pages_and_odd_names_are_reported() {
    use std::os::unix::ffi::OsStrExt;
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    // Long names of quotes, which double in JSON.
    for i in 0..700 {
        std::fs::write(data.join(format!("{i:04}{}", "\"".repeat(150))), "").unwrap();
    }
    std::fs::write(data.join(std::ffi::OsStr::from_bytes(b"\xff")), "").unwrap();
    let (mut seen, mut offset, mut pages) = (Vec::new(), 0, 0);
    loop {
        let Ok(OkDetail::DirListed {
            entries,
            next,
            incomplete,
        }) = call(&v.h, list("blog", "", offset))
        else {
            panic!("list failed at {offset}");
        };
        assert!(incomplete, "the unreadable name was not reported");
        seen.extend(entries.into_iter().map(|e| e.name));
        pages += 1;
        match next {
            Some(n) => offset = n,
            None => break,
        }
    }
    assert!(pages > 1);
    assert_eq!(seen.len(), 700);
    assert!(seen.is_sorted());
    // More than one batch of removals.
    let sub = data.join("many");
    std::fs::create_dir_all(sub.join("x/y")).unwrap();
    for i in 0..2500 {
        std::fs::write(sub.join(format!("x/{i}")), "").unwrap();
    }
    call(&v.h, remove("many", true)).unwrap();
    assert!(!sub.exists());
}

/// The app swaps a directory for a link to someone else's data as fast as
/// it can while the panel works in that directory.
#[test]
fn swapping_a_directory_for_a_link_wins_nothing() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    let other = v.mounted("shop", 2);
    std::fs::create_dir(other.join("in")).unwrap();
    std::fs::write(other.join("in/secret"), "secret").unwrap();
    std::fs::create_dir_all(data.join("real/in")).unwrap();
    symlink(&other, data.join("link")).unwrap();
    v.h.write_upload(1, b"evil");

    let stop = Arc::new(AtomicBool::new(false));
    let (flag, dir) = (stop.clone(), data.clone());
    let swapper = std::thread::spawn(move || {
        let swap = |a: &Path, b: &Path| {
            let _ = rustix::fs::renameat_with(
                rustix::fs::CWD,
                a,
                rustix::fs::CWD,
                b,
                rustix::fs::RenameFlags::EXCHANGE,
            );
        };
        while !flag.load(Ordering::Relaxed) {
            swap(&dir.join("real"), &dir.join("link"));
        }
    });
    for _ in 0..300 {
        for op in [
            read("blog", "real/in/secret", 0),
            write("real/in/new", 1, WriteMode::Replace),
            remove("real/in/secret", false),
            remove("real/in", true),
            make_dir("real/in"),
        ] {
            if let Ok(OkDetail::FileChunk { data, .. }) = call(&v.h, op) {
                panic!("read {:?} outside the volume", data.0);
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    swapper.join().unwrap();
    assert_eq!(
        std::fs::read_to_string(other.join("in/secret")).unwrap(),
        "secret"
    );
    assert_eq!(std::fs::read_dir(other.join("in")).unwrap().count(), 1);
}
