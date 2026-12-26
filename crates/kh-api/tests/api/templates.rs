//! WordPress from a template, MariaDB and Redis.

use super::*;

const URI: &str = "/api/templates/wordpress";
const PASSWORD: &str = "correct horse battery";

fn site() -> Value {
    json!({
        "slug": "site", "domains": ["www.example.org", "example.org"], "title": "Budi's",
        "admin_user": "budi", "admin_email": "budi@example.org", "admin_password": PASSWORD,
        "volume_mib": 2048, "database_mib": 1024, "database_memory_mib": 256
    })
}

#[tokio::test]
async fn a_wordpress_site_is_created_with_all_it_needs() {
    let mut h = two_apps().await;
    let r = h.call("POST", URI, Some(site())).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(
        r.body["source"],
        json!({"kind": "template", "template": "wordpress"})
    );
    assert_eq!(r.body["internal_port"], 8080);
    assert_eq!(r.body["volume"]["path"], "/var/www/html");
    assert_eq!(r.body["auto_deploy"], Value::Null, "it follows no branch");

    let app = h.call("GET", "/api/apps/site", None).await.body;
    assert_eq!(app["database"]["engine"], "mariadb");
    // The database comes first: the site is set up in it.
    assert_eq!(app["jobs"][0]["kind"], "deploy");
    assert_eq!(app["jobs"][1]["kind"], "apply_database");
    assert_eq!(app["env"].as_array().unwrap().len(), 5);
    assert!(!app.to_string().contains(PASSWORD));
    let audit = h.call("GET", "/api/audit", None).await.body.to_string();
    assert!(!audit.contains(PASSWORD) && audit.contains("WordPress"));
    let scope = kh_deploy::env_scope("site");
    let sealed = h.store.secret(&scope, "KEELHOST_SITE_URL").unwrap();
    let sealed = sealed.unwrap();
    let url = h.key.open(&scope, "KEELHOST_SITE_URL", &sealed).unwrap();
    assert_eq!(
        &url[..],
        b"https://www.example.org",
        "the first domain typed"
    );

    let r = h.call("POST", URI, Some(site())).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    h.advance(10 * 60);
    let r = h.call("POST", URI, Some(site())).await;
    assert_eq!(r.body["error"], "step_up_required");
}

#[tokio::test]
async fn a_site_that_could_not_be_set_up_is_refused_before_it_exists() {
    let mut h = two_apps().await;
    for (field, value) in [
        ("slug", json!("Not a slug")),
        ("domains", json!([])),
        ("domains", json!(["*.example.org"])),
        ("title", json!("  ")),
        ("title", json!("a\nb")),
        ("admin_user", json!("ab")),
        ("admin_user", json!("budi <b>")),
        ("admin_email", json!("budi@localhost")),
        ("admin_password", json!("short")),
        ("admin_password", json!(" padded with spaces ")),
        ("volume_mib", json!(511)),
        ("database_mib", json!(511)),
        ("database_memory_mib", json!(64)),
    ] {
        let mut body = site();
        body[field] = value.clone();
        let r = h.call("POST", URI, Some(body)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{field} {value}");
    }
    let r = h.call("GET", "/api/apps/site", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_template_keeps_its_source_volume_path_and_engine() {
    let mut h = two_apps().await;
    let mut plain = app_body();
    plain["slug"] = json!("plain");
    plain["domains"] = json!(["plain.example.com"]);
    plain["source"] = json!({"kind": "template", "template": "wordpress"});
    let r = h.call("POST", "/api/apps", Some(plain)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "without what it needs");

    h.call("POST", URI, Some(site())).await;
    let r = h.call("PUT", "/api/apps/site", Some(settings_body())).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let mut settings = settings_body();
    settings["source"] = json!({"kind": "template", "template": "wordpress"});
    let r = h
        .call("PUT", "/api/apps/blog", Some(settings.clone()))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // Its limits can change; its port stays, whatever is asked.
    let r = h.call("PUT", "/api/apps/site", Some(settings)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["internal_port"], 8080);

    let volume = |path: &str| Some(json!({"path": path, "size_mib": 2048}));
    let uri = "/api/apps/site/volume";
    let r = h.call("PUT", uri, volume("/data")).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = h.call("PUT", uri, volume("/var/www/html")).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = h.call("DELETE", uri, None).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "the site is in it");

    h.store.delete_database("site").unwrap();
    let database = |engine| Some(json!({"engine": engine, "size_mib": 1024, "memory_mib": 256}));
    let uri = "/api/apps/site/database";
    let r = h.call("PUT", uri, database("postgres")).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = h.call("PUT", uri, database("mariadb")).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn an_app_has_one_engine_at_a_time_and_mariadb_dumps_are_sql() {
    let mut h = two_apps().await;
    let uri = "/api/apps/blog/database";
    let body = |engine| Some(json!({"engine": engine, "size_mib": 1024, "memory_mib": 256}));
    let r = h.call("PUT", uri, body("oracle")).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = h.call("PUT", uri, body("mariadb")).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let r = h.call("PUT", uri, body("postgres")).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.body["message"].as_str().unwrap().contains("mariadb"));

    h.volume.put(super::files::DUMP, b"-- SQL");
    h.store.record_dump("blog", Ok(6), 5).unwrap();
    let r = h.call("GET", &format!("{uri}/dump"), None).await;
    let name = r.headers[header::CONTENT_DISPOSITION].to_str().unwrap();
    assert!(name.ends_with("blog.sql"), "{name}");
}

#[tokio::test]
async fn a_redis_is_created_changed_and_removed_by_jobs() {
    let mut h = two_apps().await;
    let uri = "/api/apps/blog/cache";
    let body = |memory_mib: u32| Some(json!({"memory_mib": memory_mib}));
    let r = h.call("DELETE", uri, None).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "there is none");
    for memory in [31, 16_385] {
        let r = h.call("PUT", uri, body(memory)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{memory}");
    }
    let r = h.call("PUT", uri, body(64)).await;
    assert_eq!(
        (r.status, &r.body["kind"]),
        (StatusCode::ACCEPTED, &json!("apply_cache"))
    );
    h.store.set_cache_started("blog", 7).unwrap();
    h.store
        .open_alert("cache_down:blog", "cache_down", "blog", "exited", 1)
        .unwrap();
    let app = h.call("GET", "/api/apps/blog", None).await.body;
    assert_eq!(
        app["cache"],
        json!({"memory_mib": 64, "started_at": 7, "down": "exited"})
    );
    let r = h.call("DELETE", uri, None).await;
    assert_eq!(r.body["kind"], "remove_cache");
    h.advance(10 * 60);
    for (method, b) in [("PUT", body(64)), ("DELETE", None)] {
        let r = h.call(method, uri, b).await;
        assert_eq!(r.body["error"], "step_up_required", "{method}");
    }
}
