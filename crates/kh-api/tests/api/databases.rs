//! App databases: jobs, the view and the dump.

use super::files::{DUMP, raw};
use super::*;

const URI: &str = "/api/apps/blog/database";

fn body(size_mib: u32, memory_mib: u32) -> Option<Value> {
    Some(json!({"size_mib": size_mib, "memory_mib": memory_mib}))
}

async fn view(h: &mut Harness) -> Value {
    let r = h.call("GET", "/api/apps/blog", None).await;
    r.body["database"].clone()
}

#[tokio::test]
async fn a_database_is_created_changed_and_removed_by_jobs() {
    let mut h = two_apps().await;
    assert_eq!(view(&mut h).await, Value::Null);
    for (size, memory) in [(511, 256), (2_000_000, 256), (1024, 127), (1024, 16_385)] {
        let r = h.call("PUT", URI, body(size, memory)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{size} {memory}");
    }
    let r = h.call("PUT", URI, body(1024, 256)).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    assert_eq!(r.body["kind"], "apply_database");
    let v = view(&mut h).await;
    assert_eq!(v["started_at"], Value::Null);
    assert_eq!((&v["size_mib"], &v["dump"]), (&json!(1024), &Value::Null));

    let r = h.call("PUT", URI, body(2048, 256)).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "the size is fixed");
    let r = h.call("PUT", URI, body(1024, 512)).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let r = h.call("DELETE", URI, None).await;
    assert_eq!(r.body["kind"], "remove_database");
    let r = h.call("DELETE", "/api/apps/other/database", None).await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    h.advance(10 * 60);
    for (method, uri, b) in [
        ("PUT", URI.to_owned(), body(1024, 256)),
        ("DELETE", URI.to_owned(), None),
        ("POST", format!("{URI}/dump"), None),
    ] {
        let r = h.call(method, &uri, b).await;
        assert_eq!(r.body["error"], "step_up_required", "{method} {uri}");
    }
}

#[tokio::test]
async fn the_view_tells_usage_and_trouble_and_leftovers_keep_their_size() {
    let mut h = two_apps().await;
    let volume = |database, size_mib: u64, used| kh_metrics::VolumeUsage {
        app: "blog".into(),
        database,
        size_bytes: size_mib << 20,
        mounted: true,
        used_bytes: Some(used),
    };
    h.metrics
        .insert_volumes(h.now(), &[volume(false, 128, 7), volume(true, 2048, 99)])
        .unwrap();
    // The data of an earlier database is still there.
    let r = h.call("GET", "/api/volumes", None).await;
    let volumes = r.body["volumes"].as_array().unwrap().clone();
    assert_eq!(volumes[0]["has_app"], true);
    assert_eq!(volumes[1]["database"], true);
    assert_eq!(volumes[1]["has_app"], false);
    let r = h.call("PUT", URI, body(1024, 256)).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.body["message"].as_str().unwrap().contains("2048 MiB"));
    let r = h.call("PUT", URI, body(2048, 256)).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);

    h.store.set_database_started("blog", 1).unwrap();
    h.store
        .open_alert("database_down:blog", "database_down", "blog", "exited", 1)
        .unwrap();
    let v = view(&mut h).await;
    assert_eq!(
        (&v["used_bytes"], &v["down"]),
        (&json!(99), &json!("exited"))
    );
    let all = h.call("GET", "/api/apps/blog", None).await.body.to_string();
    assert!(!all.contains("password") && !all.contains("postgres://"));
}

#[tokio::test]
async fn a_dump_is_made_by_a_job_and_downloaded() {
    let mut h = two_apps().await;
    let uri = format!("{URI}/dump");
    let r = h.call("GET", &uri, None).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "no database");
    h.call("PUT", URI, body(1024, 256)).await;
    let r = h.call("GET", &uri, None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "no dump yet");
    let r = h.call("POST", &uri, None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    assert_eq!(r.body["kind"], "dump_database");

    let bytes: Vec<u8> = (0..100_000u32).map(|n| (n % 256) as u8).collect();
    h.volume.put(DUMP, &bytes);
    h.store.record_dump("blog", Ok(100_000), 5).unwrap();
    let dump = view(&mut h).await["dump"].clone();
    assert_eq!(dump, json!({"at": 5, "bytes": 100_000}));
    let r = h.call("GET", &uri, None).await;
    let name = r.headers[header::CONTENT_DISPOSITION].to_str().unwrap();
    assert!(name.starts_with("attachment") && name.ends_with("blog.dump"));
    let (status, got) = raw(&h, "GET", &uri, Body::empty()).await;
    assert_eq!((status, got), (StatusCode::OK, Some(bytes)));
    let audit = h.call("GET", "/api/audit", None).await.body.to_string();
    assert!(audit.contains("database.dump.read"));
}
