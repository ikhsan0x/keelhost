//! The file manager's routes against an in-memory volume. What the real
//! helper does with a path is tested in `tests/security/helper_files.rs`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use kh_deploy::HelperError;
use kh_protocol::{
    ErrorCode, FileEntry, FileKind, FileVersion, HexBytes, OkDetail, Operation, ReadFile,
    VolumePath, WriteMode,
};

use super::*;

/// Where [`FakeVolume`] keeps the newest database dump.
pub(super) const DUMP: &str = "newest-dump";

pub(super) struct FakeVolume {
    dir: tempfile::TempDir,
    /// Contents and version by path.
    files: Mutex<BTreeMap<String, (Vec<u8>, u32)>>,
    ops: Mutex<Vec<&'static str>>,
    /// Rewrites the file after its first piece was read.
    restless: std::sync::atomic::AtomicBool,
}

impl FakeVolume {
    pub(super) fn new() -> Arc<Self> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("uploads")).unwrap();
        // Left over from a crash.
        std::fs::write(dir.path().join("uploads/9.bin"), "old").unwrap();
        Arc::new(Self {
            dir,
            files: Mutex::default(),
            ops: Mutex::default(),
            restless: false.into(),
        })
    }

    pub(super) fn uploads(&self) -> PathBuf {
        self.dir.path().join("uploads")
    }

    fn spooled(&self) -> usize {
        std::fs::read_dir(self.uploads()).unwrap().count()
    }

    pub(super) fn put(&self, path: &str, bytes: &[u8]) {
        let mut files = self.files.lock().unwrap();
        files.insert(path.into(), (bytes.to_vec(), 1));
    }
}

fn version(n: u32) -> FileVersion {
    FileVersion::parse(&n.to_string()).unwrap()
}

impl kh_deploy::Helper for FakeVolume {
    async fn call(&self, op: Operation) -> Result<OkDetail, HelperError> {
        let name = op.name();
        self.ops.lock().unwrap().push(name);
        let refuse = |code, message: &str| HelperError::Refused {
            op: name,
            code,
            message: message.into(),
        };
        let missing = || refuse(ErrorCode::NotFound, "gone");
        let mut files = self.files.lock().unwrap();
        // Dumps are kept next to the files, under a name no test uses.
        let op = match op {
            Operation::DatabaseReadDump(a) => Operation::VolumeReadFile(ReadFile {
                app: a.app,
                path: VolumePath::parse(DUMP).unwrap(),
                offset: a.offset,
            }),
            op => op,
        };
        match op {
            Operation::VolumeListDir(a) => Ok(OkDetail::DirListed {
                entries: files
                    .iter()
                    .filter(|(p, _)| a.path.is_root() || p.starts_with(a.path.as_str()))
                    .map(|(p, (bytes, _))| FileEntry {
                        name: p.clone(),
                        kind: FileKind::File,
                        size: bytes.len() as u64,
                        modified: START,
                    })
                    .collect(),
                next: Some(a.offset + 1),
                incomplete: false,
            }),
            Operation::VolumeReadFile(a) => {
                let (bytes, n) = files.get_mut(a.path.as_str()).ok_or_else(missing)?;
                let start = usize::try_from(a.offset).unwrap().min(bytes.len());
                let end = (start + ReadFile::CHUNK).min(bytes.len());
                let answer = OkDetail::FileChunk {
                    data: HexBytes(bytes[start..end].to_vec()),
                    size: bytes.len() as u64,
                    version: version(*n),
                };
                if self.restless.load(Ordering::Relaxed) {
                    *n += 1;
                }
                Ok(answer)
            }
            Operation::VolumeWriteFile(a) => {
                let spool = self.uploads().join(format!("{}.bin", a.upload));
                let old = files.get(a.path.as_str()).map(|(_, n)| *n);
                match (&a.write, old) {
                    (WriteMode::Create, Some(_)) => {
                        return Err(refuse(ErrorCode::Conflict, "taken"));
                    }
                    (WriteMode::Update { version: want }, Some(n)) if *want != version(n) => {
                        return Err(refuse(ErrorCode::Conflict, "changed"));
                    }
                    (WriteMode::Update { .. }, None) => return Err(missing()),
                    _ => {}
                }
                let n = old.unwrap_or(0) + 1;
                files.insert(a.path.into(), (std::fs::read(spool).unwrap(), n));
                Ok(OkDetail::FileWritten {
                    version: version(n),
                })
            }
            Operation::VolumeMakeDir(_) => Ok(OkDetail::PathChanged),
            Operation::VolumeRename(a) => {
                let f = files.remove(a.from.as_str()).ok_or_else(missing)?;
                files.insert(a.to.into(), f);
                Ok(OkDetail::PathChanged)
            }
            Operation::VolumeRemove(a) => files
                .remove(a.path.as_str())
                .map(|_| OkDetail::PathChanged)
                .ok_or_else(missing),
            op => panic!("the file manager must not call {op:?}"),
        }
    }
}

/// A signed-in harness; `blog` has a volume and `other` has none.
async fn with_volume() -> Harness {
    let mut h = two_apps().await;
    let body = json!({"path": "/data", "size_mib": 128});
    let r = h.call("PUT", "/api/apps/blog/volume", Some(body)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    h
}

/// Sends or fetches raw bytes. A broken-off answer has no bytes.
pub(super) async fn raw(
    h: &Harness,
    method: &str,
    uri: &str,
    body: Body,
) -> (StatusCode, Option<Vec<u8>>) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::COOKIE,
            format!("{COOKIE_NAME}={}", h.cookie.as_ref().unwrap()),
        )
        .body(body)
        .unwrap();
    let resp = h.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.ok();
    (status, bytes.map(|b| b.to_bytes().to_vec()))
}

#[tokio::test]
async fn uploads_and_downloads_carry_the_same_bytes() {
    let mut h = with_volume().await;
    assert_eq!(h.volume.spooled(), 0, "old uploads are removed at start");
    // Larger than a helper frame and than the usual 2 MiB body limit.
    let bytes: Vec<u8> = (0..3_000_000u32).map(|i| (i % 253) as u8).collect();
    let uri = "/api/apps/blog/files/content?path=up/a%20b.bin";
    let (status, _) = raw(&h, "PUT", uri, Body::from(bytes.clone())).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(h.volume.spooled(), 0, "the spool is emptied");
    let (status, got) = raw(&h, "GET", uri, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(got.unwrap() == bytes);
    let r = h.call("GET", uri, None).await;
    assert_eq!(
        r.headers[header::CONTENT_DISPOSITION],
        "attachment; filename*=UTF-8''a%20b.bin"
    );
    assert_eq!(r.headers[header::CONTENT_LENGTH], "3000000");
    assert_eq!(r.headers["x-content-type-options"], "nosniff");

    // Taken names need `replace`.
    let (status, _) = raw(&h, "PUT", uri, Body::from("x")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let replace = format!("{uri}&replace=true");
    let (status, _) = raw(&h, "PUT", &replace, Body::empty()).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, got) = raw(&h, "GET", uri, Body::empty()).await;
    assert_eq!(got.unwrap(), b"");

    // A file that changes on the way breaks off instead of mixing versions.
    h.volume.put("log", &vec![b'x'; 100_000]);
    h.volume.restless.store(true, Ordering::Relaxed);
    let log = "/api/apps/blog/files/content?path=log";
    assert_eq!(
        raw(&h, "GET", log, Body::empty()).await,
        (StatusCode::OK, None)
    );
}

#[tokio::test]
async fn an_upload_over_the_limit_is_stopped() {
    let h = with_volume().await;
    let uri = "/api/apps/blog/files/content?path=big";
    // Without a length the bytes themselves are counted.
    let piece = axum::body::Bytes::from(vec![0u8; 1024 * 1024]);
    let stream =
        futures_util::stream::iter((0..101).map(move |_| Ok::<_, std::io::Error>(piece.clone())));
    let (status, _) = raw(&h, "PUT", uri, Body::from_stream(stream)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // One that breaks off is not stored either.
    let broken = futures_util::stream::iter([
        Ok(axum::body::Bytes::from("half")),
        Err(std::io::Error::other("gone")),
    ]);
    let (status, _) = raw(&h, "PUT", uri, Body::from_stream(broken)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(h.volume.spooled(), 0);
    assert!(h.volume.ops.lock().unwrap().is_empty());
}

#[tokio::test]
async fn text_is_edited_against_a_version() {
    let mut h = with_volume().await;
    let uri = "/api/apps/blog/files/text";
    let new = json!({"path": "c.yml", "text": "a: 1\n", "version": null});
    let r = h.call("PUT", uri, Some(new.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(
        h.call("PUT", uri, Some(new)).await.status,
        StatusCode::CONFLICT
    );
    let r = h.call("GET", &format!("{uri}?path=c.yml"), None).await;
    assert_eq!(r.body, json!({"text": "a: 1\n", "version": "1"}));
    let edit = json!({"path": "c.yml", "text": "a: 2\n", "version": "1"});
    let r = h.call("PUT", uri, Some(edit.clone())).await;
    assert_eq!(r.body["version"], "2");
    let r = h.call("PUT", uri, Some(edit)).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.body["message"], "changed");

    // 1 MiB that is far longer as JSON still fits; one byte more does not.
    for (len, status) in [
        (1024 * 1024, StatusCode::OK),
        (1024 * 1024 + 1, StatusCode::BAD_REQUEST),
    ] {
        let body = json!({"path": format!("{len}"), "text": "\u{1}".repeat(len), "version": null});
        assert_eq!(h.call("PUT", uri, Some(body)).await.status, status);
    }
    h.volume.put("image", b"\xff\xd8");
    h.volume.put("nul", b"a\0b");
    h.volume.put("long", &vec![b'a'; 1024 * 1024 + 1]);
    for path in ["image", "nul", "long"] {
        let r = h.call("GET", &format!("{uri}?path={path}"), None).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{path}");
    }
}

#[tokio::test]
async fn files_are_listed_moved_and_removed_and_all_of_it_is_audited() {
    let mut h = with_volume().await;
    h.volume.put("a", b"1");
    let r = h.call("GET", "/api/apps/blog/files?offset=4", None).await;
    assert_eq!(r.body["entries"][0]["name"], "a");
    assert_eq!(r.body["entries"][0]["kind"], "file");
    assert_eq!(r.body["next"], 5);
    let r = h
        .call(
            "POST",
            "/api/apps/blog/files/rename",
            Some(json!({"from": "a", "to": "b"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = h
        .call(
            "POST",
            "/api/apps/blog/files/folder",
            Some(json!({"path": "d"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    h.call("GET", "/api/apps/blog/files/text?path=b", None)
        .await;
    let r = h.call("DELETE", "/api/apps/blog/files?path=b", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = h.call("DELETE", "/api/apps/blog/files?path=b", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let audit = h.call("GET", "/api/audit", None).await.body.to_string();
    for entry in [
        "app.file.rename",
        "a -> b",
        "app.file.mkdir",
        "app.file.read",
        "app.file.remove",
    ] {
        assert!(audit.contains(entry), "{entry} is not in the audit log");
    }
}

#[tokio::test]
async fn bad_requests_never_reach_the_helper() {
    let mut h = with_volume().await;
    for path in ["../x", "/etc/shadow", "a//b", "a%00b", "a/%2e%2e/b"] {
        for (method, route) in [
            ("GET", "files"),
            ("GET", "files/content"),
            ("GET", "files/text"),
            ("PUT", "files/content"),
            ("DELETE", "files"),
        ] {
            let uri = format!("/api/apps/blog/{route}?path={path}");
            let r = h.call(method, &uri, None).await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{method} {uri}");
        }
    }
    let empty = h.call("DELETE", "/api/apps/blog/files?path=", None).await;
    assert_eq!(empty.status, StatusCode::BAD_REQUEST);
    let r = h.call("GET", "/api/apps/other/files", None).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "no volume");
    let r = h.call("GET", "/api/apps/none/files", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // Changes need a recent second factor, looking does not.
    h.advance(10 * 60);
    let changes = [
        ("PUT", "files/content?path=a", None),
        ("DELETE", "files?path=a", None),
        ("POST", "files/folder", Some(json!({"path": "a"}))),
        (
            "POST",
            "files/rename",
            Some(json!({"from": "a", "to": "b"})),
        ),
        (
            "PUT",
            "files/text",
            Some(json!({"path": "a", "text": "", "version": null})),
        ),
    ];
    for (method, route, body) in changes {
        let r = h
            .call(method, &format!("/api/apps/blog/{route}"), body)
            .await;
        assert_eq!(r.body["error"], "step_up_required", "{method} {route}");
    }
    assert!(h.volume.ops.lock().unwrap().is_empty());
    let r = h.call("GET", "/api/apps/blog/files", None).await;
    assert_eq!(r.status, StatusCode::OK);
    h.cookie = None;
    let r = h.call("GET", "/api/apps/blog/files", None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}
