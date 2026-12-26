//! Security regression tests for whole volumes on the helper socket
//! (ADR-0023): a backup never leaves an app paused, a restore never
//! touches anything but the volume's `data/`, and old files only make
//! room for a complete archive.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use keelhost_helper::tar::{Builder, Entry, Kind};
use keelhost_tests::{Harness, VolumeEnv, read_response};
use kh_protocol::{
    AppName, AppRef, END_OF_DATA, ErrorCode, FRAME_HEADER_LEN, ImageRef, ImportVolume, LeftOut,
    Limits, ListDir, MAX_CHUNK_LEN, MountPath, OkDetail, Operation, Outcome, Request, RunApp,
    VolumePath, chunk_header, decode_chunk_len, encode_frame,
};
use serde_json::json;

const PINNED: &str =
    "nginx@sha256:1111111111111111111111111111111111111111111111111111111111111111";

fn app(name: &str) -> AppName {
    AppName::parse(name).unwrap()
}

fn export(name: &str) -> Operation {
    Operation::VolumeExport(AppRef { app: app(name) })
}

fn import(name: &str, delete_first: bool) -> Operation {
    Operation::VolumeImport(ImportVolume {
        app: app(name),
        delete_first,
    })
}

fn answer(s: &mut UnixStream) -> Result<OkDetail, (ErrorCode, String)> {
    match read_response(s).expect("an answer").outcome {
        Outcome::Ok(detail) => Ok(detail),
        Outcome::Err { code, message } => Err((code, message)),
    }
}

fn call(h: &Harness, op: Operation) -> Result<OkDetail, ErrorCode> {
    match h.call(&Request::new(5, op)).unwrap().outcome {
        Outcome::Ok(detail) => Ok(detail),
        Outcome::Err { code, .. } => Err(code),
    }
}

/// Starts a transfer. The connection is ready for data after an `Ok`.
fn begin(h: &Harness, op: Operation) -> Result<UnixStream, (ErrorCode, String)> {
    let mut s = h.connect();
    s.write_all(&encode_frame(&Request::new(9, op)).unwrap())
        .unwrap();
    assert_eq!(answer(&mut s)?, OkDetail::StreamReady);
    Ok(s)
}

fn code(result: Result<UnixStream, (ErrorCode, String)>) -> ErrorCode {
    result.expect_err("refused").0
}

fn read_chunk(s: &mut UnixStream) -> Option<Vec<u8>> {
    let mut header = [0u8; FRAME_HEADER_LEN];
    s.read_exact(&mut header).unwrap();
    let mut chunk = vec![0u8; decode_chunk_len(header).unwrap()?];
    s.read_exact(&mut chunk).unwrap();
    Some(chunk)
}

fn write_chunks(s: &mut UnixStream, data: &[u8]) -> std::io::Result<()> {
    for chunk in data.chunks(MAX_CHUNK_LEN) {
        s.write_all(&chunk_header(chunk.len()).unwrap())?;
        s.write_all(chunk)?;
    }
    Ok(())
}

#[derive(Debug)]
struct Exported {
    tar: Vec<u8>,
    files: u64,
    bytes: u64,
    consistent: bool,
    left_out: LeftOut,
}

fn finish_export(s: &mut UnixStream) -> Result<Exported, (ErrorCode, String)> {
    let mut tar = Vec::new();
    while let Some(chunk) = read_chunk(s) {
        tar.extend(chunk);
    }
    match answer(s)? {
        OkDetail::VolumeExported {
            files,
            bytes,
            consistent,
            left_out,
        } => Ok(Exported {
            tar,
            files,
            bytes,
            consistent,
            left_out,
        }),
        other => panic!("expected VolumeExported, got {other:?}"),
    }
}

fn export_all(h: &Harness, name: &str) -> Exported {
    finish_export(&mut begin(h, export(name)).unwrap()).unwrap()
}

/// Sends a whole archive and returns the final answer.
fn import_all(
    h: &Harness,
    name: &str,
    delete_first: bool,
    tar: &[u8],
) -> Result<OkDetail, (ErrorCode, String)> {
    let mut s = begin(h, import(name, delete_first))?;
    // The helper may give up early; its answer says why.
    let _ = write_chunks(&mut s, tar).and_then(|()| s.write_all(&END_OF_DATA));
    answer(&mut s)
}

fn running(h: &Harness, app: &str, deployment: u64) {
    let labels = json!({
        "keelhost.managed": "true",
        "keelhost.app": app,
        "keelhost.deployment": deployment.to_string(),
    });
    let name = format!("kh-app-{app}-d{deployment}");
    h.docker.add_labelled_container(&name, labels);
}

fn stop(h: &Harness, name: &str) {
    let mut st = h.docker.state.lock().unwrap();
    st.containers.get_mut(name).unwrap().1 = false;
}

/// What the fake Docker was told to do to containers, in order.
fn actions(h: &Harness) -> Vec<String> {
    let changes = h
        .docker
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST");
    changes
        .map(|r| r.path.trim_start_matches("/v1.44/containers/").to_owned())
        .collect()
}

fn text(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// Names in the volume above `data/`, where a restore works.
fn above(data: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(data.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn file(name: &[u8], data: &[u8]) -> (Entry, Vec<u8>) {
    let kind = Kind::File {
        size: data.len() as u64,
        extents: None,
    };
    entry(name, kind, data)
}

fn entry(name: &[u8], kind: Kind, data: &[u8]) -> (Entry, Vec<u8>) {
    let entry = Entry {
        name: name.to_vec(),
        kind,
        mode: 0o644,
        uid: 0,
        gid: 0,
        modified: 0,
    };
    (entry, data.to_vec())
}

fn archive(entries: &[(Entry, Vec<u8>)]) -> Vec<u8> {
    let mut b = Builder::new(Vec::new());
    for (entry, data) in entries {
        b.entry(entry).unwrap();
        b.out().write_all(data).unwrap();
        b.pad(data.len() as u64).unwrap();
    }
    b.finish().unwrap()
}

#[test]
fn a_volume_goes_out_and_comes_back() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    let photo: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::create_dir(data.join("uploads")).unwrap();
    std::fs::write(data.join("uploads/photo.jpg"), &photo).unwrap();
    std::fs::write(data.join("notes.txt"), "old").unwrap();
    let private = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(data.join("notes.txt"), private).unwrap();
    symlink("uploads/photo.jpg", data.join("cover")).unwrap();

    let out = export_all(&v.h, "blog");
    // Files, not directories or links.
    assert_eq!((out.files, out.bytes), (2, 300_003));
    assert!(out.consistent, "nothing runs, so nothing can change");
    assert_eq!(out.left_out, LeftOut::default());

    std::fs::write(data.join("notes.txt"), "changed").unwrap();
    std::fs::remove_file(data.join("cover")).unwrap();
    std::fs::write(data.join("later"), "written after the backup").unwrap();
    assert_eq!(
        import_all(&v.h, "blog", false, &out.tar),
        Ok(OkDetail::VolumeImported {
            files: 2,
            bytes: 300_003
        })
    );
    assert!(std::fs::read(data.join("uploads/photo.jpg")).unwrap() == photo);
    assert_eq!(text(data.join("notes.txt")), "old");
    let mode = std::fs::metadata(data.join("notes.txt")).unwrap();
    assert_eq!(mode.permissions().mode() & 0o7777, 0o600);
    let link = std::fs::read_link(data.join("cover")).unwrap();
    assert_eq!(link, Path::new("uploads/photo.jpg"));
    assert!(!data.join("later").exists());
    assert_eq!(above(&data), ["data"]);
}

#[test]
fn a_running_app_is_paused_only_while_its_small_volume_is_copied() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    // More than a socket buffers, so the helper waits for this test.
    std::fs::write(data.join("big"), vec![1u8; 4 << 20]).unwrap();
    running(&v.h, "blog", 1);
    running(&v.h, "shop", 1);

    let mut s = begin(&v.h, export("blog")).unwrap();
    let first = read_chunk(&mut s).unwrap();
    // The app already goes on, although the panel has read next to nothing.
    assert_eq!(
        actions(&v.h),
        ["kh-app-blog-d1/pause", "kh-app-blog-d1/unpause"]
    );
    assert!(v.h.docker.state.lock().unwrap().paused.is_empty());
    let rest = finish_export(&mut s).unwrap();
    assert!(rest.consistent);
    assert!(first.len() + rest.tar.len() > 4 << 20);
    // The copy is gone, too.
    assert_eq!(std::fs::read_dir(v.dir.join("dumps")).unwrap().count(), 0);
}

#[test]
fn a_volume_is_copied_live_when_pausing_is_not_possible() {
    let too_large = VolumeEnv::start_with(|c| {
        c.pause_max_bytes = 10;
        c.used_bytes = |_| Ok(11);
    });
    let no_room = VolumeEnv::start_with(|c| c.used_bytes = |_| Ok(1 << 60));
    // `pause_max_bytes` must not be what stops this one.
    let no_room_but_allowed = VolumeEnv::start_with(|c| {
        c.pause_max_bytes = u64::MAX;
        c.used_bytes = |_| Ok(1 << 60);
    });
    let refused = VolumeEnv::start();
    refused.h.docker.state.lock().unwrap().pause_fails = Some("kh-app-blog-d1".into());
    let too_slow = VolumeEnv::start_with(|c| c.pause_limit = Duration::ZERO);
    for (v, paused) in [
        (too_large, false),
        (no_room, false),
        (no_room_but_allowed, false),
        (refused, true),
        (too_slow, true),
    ] {
        let data = v.mounted("blog", 1);
        std::fs::write(data.join("big"), vec![1u8; 1 << 20]).unwrap();
        running(&v.h, "blog", 1);
        let out = export_all(&v.h, "blog");
        assert!(!out.consistent);
        assert_eq!(out.files, 1);
        assert_eq!(!actions(&v.h).is_empty(), paused);
        assert!(v.h.docker.state.lock().unwrap().paused.is_empty());
    }
}

#[test]
fn every_paused_container_goes_on_whatever_happens() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    std::fs::write(data.join("f"), "x").unwrap();
    running(&v.h, "blog", 1);
    running(&v.h, "blog", 2);
    // The second one refuses, so the first one goes on at once.
    v.h.docker.state.lock().unwrap().pause_fails = Some("kh-app-blog-d2".into());
    assert!(!export_all(&v.h, "blog").consistent);
    assert!(v.h.docker.state.lock().unwrap().paused.is_empty());

    // Docker fails to resume it a few times.
    {
        let mut st = v.h.docker.state.lock().unwrap();
        st.pause_fails = None;
        st.unpause_fails = 3;
    }
    assert!(export_all(&v.h, "blog").consistent);
    assert!(v.h.docker.state.lock().unwrap().paused.is_empty());

    // The panel goes away in the middle.
    std::fs::write(data.join("big"), vec![1u8; 4 << 20]).unwrap();
    drop(begin(&v.h, export("blog")).unwrap());
    wait_until(|| v.h.docker.state.lock().unwrap().paused.is_empty() && free(&v.h));
}

/// Whether no transfer runs.
fn free(h: &Harness) -> bool {
    begin(h, export("blog")).is_ok()
}

fn wait_until(done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "waited too long");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn an_app_left_paused_by_a_crash_goes_on_at_startup() {
    let h = Harness::start(None, vec![]);
    running(&h, "blog", 1);
    h.docker.add_foreign_container("portainer");
    {
        let mut st = h.docker.state.lock().unwrap();
        st.paused.insert("kh-app-blog-d1".into());
        st.paused.insert("portainer".into());
    }
    let config = keelhost_helper::Config {
        docker_socket: h.docker.socket.clone(),
        ..keelhost_helper::Config::default()
    };
    keelhost_helper::Server::new(config).resume_paused();
    let st = h.docker.state.lock().unwrap();
    // Someone else's paused container is none of Keelhost's business.
    assert_eq!(st.paused.iter().collect::<Vec<_>>(), ["portainer"]);
}

#[test]
fn a_restore_needs_a_stopped_app() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    std::fs::write(data.join("f"), "old").unwrap();
    let tar = archive(&[file(b"f", b"new")]);
    let task =
        json!({"keelhost.managed": "true", "keelhost.app": "blog", "keelhost.schedule": "4"});
    v.h.docker.add_labelled_container("kh-task-blog-s4", task);
    running(&v.h, "blog", 1);
    running(&v.h, "shop", 1);
    for stopped in ["kh-app-blog-d1", "kh-task-blog-s4"] {
        for delete_first in [false, true] {
            let refused = code(begin(&v.h, import("blog", delete_first)));
            assert_eq!(refused, ErrorCode::Conflict);
        }
        assert_eq!(text(data.join("f")), "old");
        stop(&v.h, stopped);
    }
    // Another app may run.
    import_all(&v.h, "blog", false, &tar).unwrap();
    assert_eq!(text(data.join("f")), "new");
}

#[test]
fn nothing_uses_a_volume_while_it_is_replaced() {
    let v = VolumeEnv::start_with(|c| c.transfer_wait = Duration::ZERO);
    let data = v.mounted("blog", 1);
    v.mounted("shop", 2);
    std::fs::write(data.join("f"), "old").unwrap();
    let list = |name: &str| {
        Operation::VolumeListDir(ListDir {
            app: app(name),
            path: VolumePath::parse("").unwrap(),
            offset: 0,
        })
    };
    let run = |name: &str, host_port| {
        Operation::DockerRunApp(RunApp {
            app: app(name),
            deployment: 1,
            image: ImageRef::parse(PINNED).unwrap(),
            container_port: 80,
            host_port,
            limits: Limits {
                memory_mib: 256,
                cpu_millis: 500,
                pids: 128,
            },
            volume: Some(MountPath::parse("/data").unwrap()),
            env: vec![],
        })
    };

    let mut s = begin(&v.h, import("blog", false)).unwrap();
    write_chunks(&mut s, &archive(&[file(b"f", b"new")])).unwrap();
    assert_eq!(call(&v.h, list("blog")), Err(ErrorCode::Conflict));
    assert_eq!(call(&v.h, run("blog", 20001)), Err(ErrorCode::Conflict));
    // One transfer at a time.
    assert_eq!(
        code(begin(&v.h, import("shop", false))),
        ErrorCode::Conflict
    );
    assert_eq!(code(begin(&v.h, export("shop"))), ErrorCode::Conflict);
    // Other apps go on.
    call(&v.h, list("shop")).unwrap();
    call(&v.h, run("shop", 20002)).unwrap();
    // Until the end of the data the old files are the ones that count.
    assert_eq!(text(data.join("f")), "old");
    s.write_all(&END_OF_DATA).unwrap();
    answer(&mut s).unwrap();
    assert_eq!(text(data.join("f")), "new");
    call(&v.h, list("blog")).unwrap();
    call(&v.h, run("blog", 20001)).unwrap();
}

#[test]
fn an_archive_that_is_not_complete_changes_nothing() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    std::fs::write(data.join("f"), "old").unwrap();
    let tar = archive(&[file(b"f", b"new"), file(b"g", &[7; 3000])]);

    // The connection ends without the mark, even though the archive itself
    // looks complete.
    let mut s = begin(&v.h, import("blog", false)).unwrap();
    write_chunks(&mut s, &tar).unwrap();
    s.shutdown(std::net::Shutdown::Write).unwrap();
    let (code, message) = answer(&mut s).unwrap_err();
    assert_eq!(code, ErrorCode::Conflict);
    assert_eq!(message, "the archive is incomplete");
    // The mark comes, but the archive was cut: in a header, in a file, or
    // just before its end.
    for cut in [0, 100, 512, 1024, 2000, tar.len() - 1024, tar.len() - 1] {
        let refused = import_all(&v.h, "blog", false, &tar[..cut]);
        assert_eq!(refused.unwrap_err().0, ErrorCode::Conflict, "{cut} bytes");
    }
    // A chunk longer than allowed.
    let mut s = begin(&v.h, import("blog", false)).unwrap();
    let len = u32::try_from(MAX_CHUNK_LEN + 1).unwrap();
    s.write_all(&len.to_be_bytes()).unwrap();
    answer(&mut s).unwrap_err();

    // Nothing at all: not even then are the old files deleted first.
    let nothing = import_all(&v.h, "blog", true, &[]);
    assert_eq!(nothing.unwrap_err().0, ErrorCode::Conflict);

    assert_eq!(text(data.join("f")), "old");
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), 1);
    assert_eq!(above(&data), ["data"]);
}

#[test]
fn a_transfer_waits_for_the_end_of_the_one_before() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    std::fs::write(data.join("big"), vec![1u8; 4 << 20]).unwrap();
    // The panel went away in the middle, and comes back at once.
    for _ in 0..20 {
        drop(begin(&v.h, export("blog")).unwrap());
        drop(begin(&v.h, import("blog", false)).unwrap());
    }
    assert_eq!(export_all(&v.h, "blog").files, 1);
}

#[test]
fn leftovers_of_an_interrupted_restore_are_removed() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    let stage = data.parent().unwrap().join(".restore/data/deep/er");
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::write(stage.join("half"), "x").unwrap();
    assert_eq!(export_all(&v.h, "blog").files, 0);
    assert_eq!(above(&data), ["data"]);
}

#[test]
fn a_forged_archive_stays_inside_the_volume() {
    let v = VolumeEnv::start();
    let data = v.mounted("blog", 1);
    std::fs::write(data.join("f"), "old").unwrap();
    let other = v.mounted("shop", 2);
    std::fs::write(other.join("secret"), "secret").unwrap();
    let outside = other.clone().into_os_string().into_encoded_bytes();
    let link = |target: &[u8]| {
        let kind = Kind::Symlink {
            target: target.to_vec(),
        };
        entry(b"l", kind, b"")
    };
    let again = |first: &[u8]| {
        let kind = Kind::HardLink {
            first: first.to_vec(),
        };
        entry(b"h", kind, b"")
    };
    for case in [
        vec![file(b"../../shop/data/new", b"x")],
        vec![file(&[&outside[..], b"/new"].concat(), b"x")],
        vec![link(&outside), file(b"l/new", b"x")],
        vec![link(b"../../../shop/data"), file(b"l/secret", b"x")],
        vec![link(b"../../../shop/data"), again(b"l/secret")],
        vec![again(b"../../../shop/data/secret")],
    ] {
        let refused = import_all(&v.h, "blog", false, &archive(&case));
        assert_eq!(refused.unwrap_err().0, ErrorCode::Conflict, "{case:?}");
    }
    assert_eq!(text(other.join("secret")), "secret");
    assert_eq!(std::fs::read_dir(&other).unwrap().count(), 1);
    assert_eq!(text(data.join("f")), "old");

    // A link alone is only a link, also when it replaces the files.
    import_all(&v.h, "blog", true, &archive(&[link(&outside)])).unwrap();
    assert!(data.join("l").is_symlink());
    import_all(&v.h, "blog", true, &archive(&[])).unwrap();
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
    assert_eq!(text(other.join("secret")), "secret");
}

#[test]
fn only_a_mounted_app_volume_can_be_moved() {
    let v = VolumeEnv::start();
    v.mounted("blog", 1);
    std::fs::create_dir_all(v.dir.join("mnt/wiki/data")).unwrap();
    std::fs::write(v.dir.join("mnt/wiki/data/f"), "x").unwrap();
    for name in ["wiki", "none"] {
        assert_eq!(code(begin(&v.h, export(name))), ErrorCode::Upstream);
        assert_eq!(code(begin(&v.h, import(name, true))), ErrorCode::Upstream);
    }
    assert_eq!(text(v.dir.join("mnt/wiki/data/f")), "x");
    for op in [export("keelhost"), import("keelhost", false)] {
        assert_eq!(code(begin(&v.h, op)), ErrorCode::InvariantViolation);
    }
    // Without a volume directory the operations are off.
    let h = Harness::start(None, vec![]);
    assert_eq!(code(begin(&h, export("blog"))), ErrorCode::Conflict);
}

#[test]
fn there_is_no_field_for_a_path_or_a_database() {
    let v = VolumeEnv::start();
    v.mounted("blog", 1);
    for args in [
        r#"{"name":"volume.export","args":{"app":"../blog"}}"#,
        r#"{"name":"volume.export","args":{"app":"blog.db"}}"#,
        r#"{"name":"volume.export","args":{"app":"blog","kind":"database"}}"#,
        r#"{"name":"volume.export","args":{"app":"blog","path":"/etc"}}"#,
        r#"{"name":"volume.import","args":{"app":"blog"}}"#,
        r#"{"name":"volume.import","args":{"app":"blog","delete_first":false,"path":"/etc"}}"#,
        r#"{"name":"volume.import","args":{"app":"blog","delete_first":"yes"}}"#,
    ] {
        let body = format!(r#"{{"version":17,"id":1,"op":{args}}}"#);
        let mut frame = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
        frame.extend(body.as_bytes());
        match v.h.call_raw(&frame).unwrap().outcome {
            Outcome::Err { code, .. } => assert_eq!(code, ErrorCode::Malformed, "{args}"),
            other => panic!("{args}: {other:?}"),
        }
    }
}
