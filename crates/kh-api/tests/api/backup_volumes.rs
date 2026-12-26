//! The files of apps in backups: what a run holds, what the bucket has,
//! and asking for a restore.

use kh_deploy::HelperError;
use kh_deploy::volumes::{Exported, ImportError, Imported, VolumeTransfer, Volumes};
use kh_protocol::AppName;
use kh_store::backups::{BackupTrigger, VolumeBackup};

use super::*;

/// A server without volumes.
pub(super) struct NoVolumes;

impl VolumeTransfer for NoVolumes {
    fn volumes(&self) -> BoxFuture<'_, Result<Volumes, HelperError>> {
        Box::pin(async { Ok(Volumes::default()) })
    }

    fn export<'a>(
        &'a self,
        _: &'a AppName,
        _: Sender<Piece>,
    ) -> BoxFuture<'a, Result<Exported, HelperError>> {
        unreachable!("there is nothing to export")
    }

    fn import<'a>(
        &'a self,
        _: &'a AppName,
        _: bool,
        _: Receiver<Piece>,
    ) -> BoxFuture<'a, Result<Imported, ImportError>> {
        unreachable!("the API only queues a restore")
    }
}

fn id(n: u8) -> String {
    format!("{n:064x}")
}

/// What restic lists: two of blog, one of an app that is gone, and a path
/// that no volume has.
pub(super) fn snapshots() -> String {
    let one = |n: u8, path: &str| json!({"id": id(n), "time": format!("2027-01-1{n}T08:00:00Z"), "paths": [path]});
    json!([
        one(1, "/blog.tar"),
        one(2, "/gone.tar"),
        one(3, "/../etc.tar"),
        one(4, "/blog.tar"),
    ])
    .to_string()
}

const RESTORE: &str = "/api/apps/blog/volume/restore";

/// A panel with a bucket and one app.
async fn with_app(volume: bool) -> Harness {
    let mut h = Harness::with_backups(Arc::new(FakeRestic::default()));
    h.setup().await;
    let mut body = app_body();
    if volume {
        body["volume"] = json!({"path": "/data", "size_mib": 512});
    }
    let r = h.call("POST", "/api/apps", Some(body)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    h
}

fn restore(n: u8) -> Option<Value> {
    Some(json!({"snapshot": id(n), "delete_first": false}))
}

#[tokio::test]
async fn runs_and_the_bucket_show_the_files_of_apps() {
    let mut h = with_app(true).await;
    let r = h.call("GET", "/api/backups/volumes", None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "no bucket yet");
    h.call("PUT", "/api/backups/target", Some(target_body()))
        .await;
    let r = h.call("GET", "/api/backups/volumes", None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let list: Vec<_> = r.body.as_array().unwrap().iter().collect();
    let seen: Vec<_> = list
        .iter()
        .map(|s| {
            (
                s["id"].as_str().unwrap(),
                s["app"].as_str().unwrap(),
                &s["restorable"],
            )
        })
        .collect();
    let (yes, no) = (json!(true), json!(false));
    assert_eq!(
        seen,
        [
            (id(4).as_str(), "blog", &yes),
            (id(2).as_str(), "gone", &no),
            (id(1).as_str(), "blog", &yes)
        ]
    );

    let run = h.store.start_backup_run(BackupTrigger::Manual, 5).unwrap();
    let failed = VolumeBackup {
        app: "blog".into(),
        note: Some("not mounted".into()),
        ..VolumeBackup::default()
    };
    h.store.add_volume_backup(run, &failed).unwrap();
    let r = h.call("GET", "/api/backups", None).await;
    assert_eq!(
        r.body["runs"][0]["volumes"],
        json!([{"app": "blog", "snapshot_id": null, "files": 0, "bytes": 0,
            "bytes_added": 0, "consistent": false, "note": "not mounted"}])
    );
    assert_eq!(r.body["restoring"], false);
}

#[tokio::test]
async fn a_restore_is_queued_and_remembers_whether_the_app_ran() {
    let mut h = with_app(true).await;
    let r = h.call("POST", RESTORE, restore(1)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "no bucket yet");
    h.call("PUT", "/api/backups/target", Some(target_body()))
        .await;
    let r = h.call("POST", RESTORE, restore(1)).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    assert_eq!(r.body["kind"], "restore_volume");
    let kind = |h: &Harness, job: &Value| -> Value {
        let row = h.store.job(job["id"].as_i64().unwrap()).unwrap().unwrap();
        serde_json::from_str(&row.kind_json).unwrap()
    };
    assert_eq!(
        kind(&h, &r.body),
        json!({"kind": "restore_volume", "app": "blog", "snapshot": id(1),
            "delete_first": false, "start_after": false})
    );

    let live = h.store.create_deployment("blog", 5).unwrap();
    h.store.promote_deployment("blog", live, 6).unwrap();
    let r = h.call("POST", RESTORE, restore(1)).await;
    assert_eq!(kind(&h, &r.body)["start_after"], true);
    h.store.set_app_stopped("blog", true, 7).unwrap();
    let r = h.call("POST", RESTORE, restore(1)).await;
    assert_eq!(kind(&h, &r.body)["start_after"], false);
}

#[tokio::test]
async fn a_restore_that_cannot_work_is_refused_at_once() {
    let mut h = with_app(true).await;
    h.call("PUT", "/api/backups/target", Some(target_body()))
        .await;
    for bad in [
        "latest",
        "--target=/",
        &id(1)[..12],
        &id(171).to_uppercase(),
    ] {
        let body = json!({"snapshot": bad, "delete_first": false});
        let r = h.call("POST", RESTORE, Some(body)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let body = json!({"snapshot": id(1), "delete_first": false, "path": "/etc"});
    let r = h.call("POST", RESTORE, Some(body)).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = h
        .call("POST", "/api/apps/none/volume/restore", restore(1))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // One thing at a time in the bucket.
    let other = h.backups.as_ref().unwrap().begin_restore().unwrap();
    let r = h.call("POST", RESTORE, restore(1)).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = h.call("GET", "/api/backups", None).await;
    assert_eq!(
        (&r.body["running"], &r.body["restoring"]),
        (&json!(false), &json!(true))
    );
    drop(other);

    // It replaces data, so a recent second factor is needed.
    h.advance(10 * 60);
    let r = h.call("POST", RESTORE, restore(1)).await;
    assert_eq!(r.body["error"], "step_up_required");

    let mut h = with_app(false).await;
    h.call("PUT", "/api/backups/target", Some(target_body()))
        .await;
    let r = h.call("POST", RESTORE, restore(1)).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.body.to_string().contains("no volume"));
}
