//! Larger volumes, volumes nothing uses, and old images.

use kh_deploy::ImageCount;
use kh_deploy::images::{ImageError, ImageUsage};

use super::*;

/// Counts the same images every time.
pub(super) struct FixedImages;

impl ImageCount for FixedImages {
    fn count(&self) -> BoxFuture<'_, Result<ImageUsage, ImageError>> {
        Box::pin(async {
            Ok(ImageUsage {
                removed: 2,
                freed_bytes: 200,
                images: 7,
                total_bytes: 900,
            })
        })
    }
}

async fn with_volume() -> Harness {
    let mut h = two_apps().await;
    let body = json!({"path": "/data", "size_mib": 512});
    let r = h.call("PUT", "/api/apps/blog/volume", Some(body)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    h
}

fn on_disk(h: &Harness, volumes: &[(&str, bool)]) {
    let usage: Vec<_> = volumes
        .iter()
        .map(|(app, database)| kh_metrics::VolumeUsage {
            app: (*app).into(),
            database: *database,
            size_bytes: 512 << 20,
            mounted: true,
            used_bytes: Some(1),
        })
        .collect();
    h.metrics.insert_volumes(h.now(), &usage).unwrap();
}

fn size(mib: u32) -> Option<Value> {
    Some(json!({ "size_mib": mib }))
}

#[tokio::test]
async fn volumes_only_get_larger() {
    let mut h = with_volume().await;
    const APP: &str = "/api/apps/blog/volume/grow";
    const DB: &str = "/api/apps/blog/database/grow";
    for bad in [0, 511, 512, 1_048_577] {
        let r = h.call("POST", APP, size(bad)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let r = h.call("POST", APP, size(1024)).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    assert_eq!(r.body["kind"], "grow_volume");
    let r = h.call("GET", "/api/apps/blog", None).await;
    assert_eq!(r.body["volume"]["size_mib"], 512, "not before it is done");

    let r = h
        .call("POST", "/api/apps/other/volume/grow", size(1024))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "no volume");
    let r = h.call("POST", DB, size(4096)).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "no database");
    let db = json!({"size_mib": 1024, "memory_mib": 256});
    h.call("PUT", "/api/apps/blog/database", Some(db)).await;
    assert_eq!(
        h.call("POST", DB, size(1024)).await.status,
        StatusCode::BAD_REQUEST
    );
    let r = h.call("POST", DB, size(4096)).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let queued = h
        .store
        .job(r.body["id"].as_i64().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        queued.kind_json,
        r#"{"kind":"grow_volume","app":"blog","database":true,"size_mib":4096}"#
    );
}

#[tokio::test]
async fn a_volume_is_deleted_only_after_nothing_uses_it() {
    let mut h = with_volume().await;
    on_disk(&h, &[("blog", false), ("blog", true), ("gone", false)]);
    let db = json!({"size_mib": 512, "memory_mib": 256});
    h.call("PUT", "/api/apps/blog/database", Some(db)).await;
    for (uri, why) in [
        ("/api/volumes/blog/app", "remove it from the app"),
        ("/api/volumes/blog/database", "remove the database first"),
    ] {
        let r = h.call("DELETE", uri, None).await;
        assert_eq!(r.status, StatusCode::CONFLICT);
        assert!(
            r.body["message"].as_str().unwrap().contains(why),
            "{:?}",
            r.body
        );
    }
    let r = h.call("DELETE", "/api/apps/blog/volume", None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body["volume"].is_null());
    let r = h.call("DELETE", "/api/apps/blog/volume", None).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "it has none any more");

    let r = h.call("GET", "/api/volumes", None).await;
    let list = r.body["volumes"].as_array().unwrap();
    let attached: Vec<_> = list.iter().map(|v| v["attached"].clone()).collect();
    assert_eq!(attached, [json!(false), json!(true), json!(false)]);
    assert_eq!(list[0]["has_app"], true);

    for name in ["blog", "gone"] {
        let r = h
            .call("DELETE", &format!("/api/volumes/{name}/app"), None)
            .await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
        assert_eq!(r.body["kind"], "destroy_volume");
    }
    for (uri, status) in [
        ("/api/volumes/shop/app", StatusCode::NOT_FOUND),
        ("/api/volumes/gone/database", StatusCode::NOT_FOUND),
        ("/api/volumes/gone/all", StatusCode::BAD_REQUEST),
        ("/api/volumes/..%2Fetc/app", StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(h.call("DELETE", uri, None).await.status, status, "{uri}");
    }
    let r = h.call("GET", "/api/volumes", None).await;
    assert_eq!(r.body["volumes"][2]["busy"], true);
}

#[tokio::test]
async fn the_list_tells_when_a_volume_was_backed_up() {
    let mut h = with_volume().await;
    on_disk(&h, &[("blog", false)]);
    let r = h.call("GET", "/api/volumes", None).await;
    assert!(r.body["volumes"][0]["backed_up_at"].is_null());
    let run = h
        .store
        .start_backup_run(kh_store::backups::BackupTrigger::Manual, 77);
    let volume = kh_store::backups::VolumeBackup {
        app: "blog".into(),
        snapshot_id: Some("a".repeat(64)),
        ..Default::default()
    };
    h.store.add_volume_backup(run.unwrap(), &volume).unwrap();
    let r = h.call("GET", "/api/volumes", None).await;
    assert_eq!(r.body["volumes"][0]["backed_up_at"], 77);
}

#[tokio::test]
async fn images_are_counted_and_cleaned_up_by_a_job() {
    let mut h = two_apps().await;
    let r = h.call("GET", "/api/images", None).await;
    assert_eq!(
        r.body,
        json!({"count": 7, "total_bytes": 900, "removable": 2, "removable_bytes": 200,
            "keep_versions": 5})
    );
    const SETTINGS: &str = "/api/images/settings";
    for bad in [0, 51] {
        let r = h
            .call("PUT", SETTINGS, Some(json!({"keep_versions": bad})))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }
    let r = h
        .call("PUT", SETTINGS, Some(json!({"keep_versions": 2})))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = h.call("GET", "/api/images", None).await;
    assert_eq!(r.body["keep_versions"], 2);
    let r = h.call("POST", "/api/images/clean", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    assert_eq!(
        (&r.body["kind"], &r.body["app"]),
        (&json!("clean_images"), &Value::Null)
    );
}

#[tokio::test]
async fn changes_ask_for_a_second_factor() {
    let mut h = with_volume().await;
    on_disk(&h, &[("gone", false)]);
    h.advance(10 * 60);
    for (method, uri, body) in [
        ("POST", "/api/apps/blog/volume/grow", size(1024)),
        ("POST", "/api/apps/blog/database/grow", size(1024)),
        ("DELETE", "/api/apps/blog/volume", None),
        ("DELETE", "/api/volumes/gone/app", None),
        (
            "PUT",
            "/api/images/settings",
            Some(json!({"keep_versions": 2})),
        ),
        ("POST", "/api/images/clean", None),
    ] {
        let r = h.call(method, uri, body).await;
        assert_eq!(r.body["error"], "step_up_required", "{method} {uri}");
    }
}
