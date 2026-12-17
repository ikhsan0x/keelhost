#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use wiremock::matchers::{bearer_token, body_partial_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn ok(result: serde_json::Value) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_json(json!({"success": true, "errors": [], "result": result}))
}

async fn client(server: &MockServer) -> Client {
    Client::new(&server.uri(), "tok-123").unwrap()
}

#[tokio::test]
async fn verify_token_checks_status() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user/tokens/verify"))
        .and(bearer_token("tok-123"))
        .respond_with(ok(json!({"id": "x", "status": "active"})))
        .mount(&server)
        .await;
    client(&server).await.verify_token().await.unwrap();

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ok(json!({"id": "x", "status": "disabled"})))
        .mount(&server)
        .await;
    assert!(matches!(
        client(&server).await.verify_token().await,
        Err(CloudflareError::TokenInactive)
    ));
}

#[tokio::test]
async fn api_errors_are_reported_without_the_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "success": false, "errors": [{"code": 9109, "message": "Invalid access token"}], "result": null
        })))
        .mount(&server)
        .await;
    let c = client(&server).await;
    let err = c.verify_token().await.unwrap_err();
    assert!(matches!(err, CloudflareError::Api { status: 403, .. }));
    assert!(!err.is_transient());
    assert!(!err.to_string().contains("tok-123"));
    assert!(!format!("{c:?}").contains("tok-123"));
}

#[tokio::test]
async fn zone_lookup_walks_suffixes() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/zones"))
        .and(query_param("name", "example.co.id"))
        .respond_with(ok(json!([{"id": "z1", "name": "example.co.id"}])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/zones"))
        .respond_with(ok(json!([])))
        .mount(&server)
        .await;
    let c = client(&server).await;
    let zone = c.zone_for("app.blog.example.co.id").await.unwrap();
    assert_eq!(zone.id, "z1");
    assert!(matches!(
        c.zone_for("other.dev").await,
        Err(CloudflareError::NoZone(_))
    ));
}

#[tokio::test]
async fn upsert_creates_updates_or_leaves_records() {
    let server = MockServer::start().await;
    let zone = Zone {
        id: "z1".into(),
        name: "example.com".into(),
    };
    Mock::given(method("GET"))
        .and(path("/zones/z1/dns_records"))
        .and(query_param("name", "new.example.com"))
        .respond_with(ok(json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/zones/z1/dns_records"))
        .and(query_param("name", "old.example.com"))
        .respond_with(ok(json!([{"id": "r1", "type": "A", "name": "old.example.com", "content": "198.51.100.1", "proxied": true}])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/zones/z1/dns_records"))
        .and(query_param("name", "same.example.com"))
        .respond_with(ok(json!([{"id": "r2", "type": "A", "name": "same.example.com", "content": "203.0.113.7", "proxied": false}])))
        .mount(&server)
        .await;
    let record = json!({"id": "r", "type": "A", "name": "n", "content": "203.0.113.7"});
    Mock::given(method("POST"))
        .and(path("/zones/z1/dns_records"))
        .and(body_partial_json(json!({"type": "A", "name": "new.example.com", "content": "203.0.113.7", "proxied": false})))
        .respond_with(ok(record.clone()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/zones/z1/dns_records/r1"))
        .and(body_partial_json(json!({"proxied": false})))
        .respond_with(ok(record))
        .expect(1)
        .mount(&server)
        .await;

    let c = client(&server).await;
    let ip: Ipv4Addr = "203.0.113.7".parse().unwrap();
    assert_eq!(
        c.upsert_a(&zone, "new.example.com", ip).await.unwrap(),
        RecordChange::Created
    );
    assert_eq!(
        c.upsert_a(&zone, "old.example.com", ip).await.unwrap(),
        RecordChange::Updated
    );
    assert_eq!(
        c.upsert_a(&zone, "same.example.com", ip).await.unwrap(),
        RecordChange::Unchanged
    );
}
