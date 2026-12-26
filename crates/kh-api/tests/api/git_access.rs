//! The access token of a private repository.

use std::sync::Mutex;

use kh_core::source::GitUrl;
use kh_deploy::source::access::RepoCheck;
use kh_deploy::source::{FetchError, RepoAccess};

use super::*;

const URI: &str = "/api/apps/site/git-access";
const GOOD: &str = "s3cret-good-token";

/// Lets one token in, everywhere but at a host that is down, and knows
/// only the branch `main`.
#[derive(Default)]
pub(super) struct FakeHost(Mutex<Vec<String>>);

impl RepoCheck for FakeHost {
    fn check<'a>(
        &'a self,
        url: &'a GitUrl,
        branch: &'a str,
        access: &'a RepoAccess,
    ) -> BoxFuture<'a, Result<(), FetchError>> {
        self.0.lock().unwrap().push(url.as_str().to_owned());
        let good = [None, Some("deploy-1")]
            .into_iter()
            .any(|name| RepoAccess::parse(url, name, GOOD).unwrap() == *access);
        let answer = if url.host() == "down.example.com" {
            Err(FetchError::Git("connection refused".into()))
        } else if !good {
            Err(FetchError::Access {
                host: url.host().into(),
                with_token: true,
            })
        } else if branch != "main" {
            Err(FetchError::Source(format!(
                "the repository has no branch {branch}"
            )))
        } else {
            Ok(())
        };
        Box::pin(async move { answer })
    }
}

fn site(url: &str) -> Value {
    json!({
        "slug": "site",
        "source": {"kind": "static_site", "url": url, "branch": "main"},
        "domains": ["site.example.com"]
    })
}

fn token(value: &str) -> Option<Value> {
    Some(json!({"token": value}))
}

async fn saved(h: &mut Harness) -> Value {
    let r = h.call("GET", "/api/apps/site", None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    r.body["git_access"].clone()
}

/// Everything the API can show about the token.
async fn assert_hidden(h: &mut Harness) {
    for uri in ["/api/apps/site", "/api/apps", "/api/audit", "/api/jobs"] {
        let r = h.call("GET", uri, None).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        assert!(!r.body.to_string().contains("s3cret"), "{uri}");
    }
}

#[tokio::test]
async fn a_token_is_tried_sealed_and_never_shown() {
    let mut h = two_apps().await;
    let body = site("https://github.com/acme/site");
    let r = h.call("POST", "/api/apps", Some(body)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(saved(&mut h).await, Value::Null);

    let r = h.call("PUT", URI, token("s3cret-wrong-token")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let text = r.body["message"].as_str().unwrap().to_owned();
    assert!(text.contains("github.com did not accept"), "{text}");
    for bad in ["", "short", "has a space in it"] {
        let r = h.call("PUT", URI, token(bad)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(saved(&mut h).await, Value::Null, "nothing was kept");

    let r = h.call("PUT", URI, token(GOOD)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.body);
    let named = json!({"username": "deploy-1", "token": GOOD});
    let r = h.call("PUT", URI, Some(named)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.body);
    let v = saved(&mut h).await;
    assert_eq!(v["host"], "github.com");
    assert_eq!(v["saved_at"], h.now());
    assert_hidden(&mut h).await;
    let sealed = h.store.secrets("git:site").unwrap();
    assert_eq!(sealed.len(), 1);
    assert!(!String::from_utf8_lossy(&sealed[0].1).contains("s3cret"));

    let r = h.call("DELETE", URI, None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(saved(&mut h).await, Value::Null);
    let r = h.call("DELETE", URI, None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn only_git_apps_have_one_and_changes_need_a_second_factor() {
    let mut h = two_apps().await;
    let uri = "/api/apps/blog/git-access";
    let r = h.call("PUT", uri, token(GOOD)).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "blog runs an image");
    let r = h.call("PUT", URI, token(GOOD)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let down = site("https://down.example.com/a/b");
    let r = h.call("POST", "/api/apps", Some(down)).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let r = h.call("PUT", URI, token(GOOD)).await;
    assert_eq!(r.status, StatusCode::BAD_GATEWAY);

    h.advance(10 * 60);
    for (method, body) in [("PUT", token(GOOD)), ("DELETE", None)] {
        let r = h.call(method, URI, body).await;
        assert_eq!(r.body["error"], "step_up_required", "{method}");
    }
}

#[tokio::test]
async fn an_app_can_be_created_with_its_token() {
    let mut h = two_apps().await;
    let mut body = site("https://git.example.com:8443/acme/site");
    body["git_access"] = json!({"token": "s3cret-wrong-token"});
    let r = h.call("POST", "/api/apps", Some(body.clone())).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(h.store.app("site").unwrap().is_none());

    body["git_access"] = json!({"token": GOOD});
    h.advance(10 * 60);
    let r = h.call("POST", "/api/apps", Some(body.clone())).await;
    assert_eq!(r.body["error"], "step_up_required");
    let code = h.code();
    h.call("POST", "/api/auth/step-up", Some(json!({"code": code})))
        .await;
    // A wrong branch is shown by the deploy, not blamed on the token.
    body["source"]["branch"] = json!("nope");
    let r = h.call("POST", "/api/apps", Some(body)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(saved(&mut h).await["host"], "git.example.com:8443");
    assert_hidden(&mut h).await;

    let mut image = app_body();
    image["slug"] = json!("image");
    image["domains"] = json!(["image.example.com"]);
    image["git_access"] = json!({"token": GOOD});
    let r = h.call("POST", "/api/apps", Some(image)).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(h.store.app("image").unwrap().is_none());
}

/// Otherwise anyone who may change an app's source could have its token
/// sent to a host of their own.
#[tokio::test]
async fn a_token_does_not_follow_the_app_to_another_host() {
    let mut h = two_apps().await;
    let mut body = site("https://github.com/acme/site");
    body["git_access"] = json!({"token": GOOD});
    h.call("POST", "/api/apps", Some(body)).await;
    let to = |url: &str| {
        json!({
            "source": {"kind": "static_site", "url": url, "branch": "main"},
            "limits": settings_body()["limits"]
        })
    };
    let same = to("https://github.com/acme/other");
    let r = h.call("PUT", "/api/apps/site", Some(same)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(saved(&mut h).await["host"], "github.com");

    let other = to("https://git.evil.example/acme/site");
    let r = h.call("PUT", "/api/apps/site", Some(other)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(saved(&mut h).await, Value::Null);
    assert!(h.store.secrets("git:site").unwrap().is_empty());
    let back = to("https://github.com/acme/site");
    h.call("PUT", "/api/apps/site", Some(back)).await;
    assert_eq!(saved(&mut h).await, Value::Null, "it is gone for good");
    let events = h.store.audit_page(None, None, 50).unwrap();
    let count = |action: &str| events.iter().filter(|e| e.action == action).count();
    assert_eq!(count("app.git_access.set"), 1);
    assert_eq!(count("app.git_access.delete"), 1);
}
