//! The public address and the webhooks behind it (ADR-0035).

use kh_secrets::HookSecret;

use super::tokens::{add_app, make, step_up};
use super::*;

const PUBLIC: &str = "hooks.example.com";
const MAIN: &str = r#"{"ref":"refs/heads/main","after":"0123456789abcdef"}"#;

/// Signed in, with the image app `blog` and `site`, which comes from Git.
async fn setup() -> Harness {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    add_app(&mut h, "blog").await;
    let body = json!({
        "slug": "site",
        "source": {"kind": "static_site", "url": "https://git.example.com/a/site", "branch": "main"},
        "domains": ["site.example.com"]
    });
    let r = h.call("POST", "/api/apps", Some(body)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    h
}

async fn open(h: &mut Harness) {
    let body = json!({"host": PUBLIC});
    let r = h.call("PUT", "/api/settings/public-api", Some(body)).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    assert_eq!(r.body["kind"], "apply_public_api");
}

async fn auto_deploy(h: &mut Harness, enabled: bool) {
    let body = json!({"enabled": enabled});
    let r = h
        .call("PUT", "/api/apps/site/auto-deploy", Some(body))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}

/// Everything on: returns the webhook's path and its secret.
async fn webhook(h: &mut Harness) -> (String, HookSecret) {
    let r = h.call("POST", "/api/apps/site/push-webhook", None).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let url = r.body["url"].as_str().unwrap();
    let path = url.strip_prefix("https://hooks.example.com").unwrap();
    let secret = HookSecret::from_text(r.body["secret"].as_str().unwrap());
    (path.to_owned(), secret)
}

/// A request from the internet, as Caddy passes it on.
async fn outside(
    h: &Harness,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> Reply {
    let mut req = Request::builder().method(method).uri(uri);
    if !headers.iter().any(|(name, _)| *name == "host") {
        req = req.header(header::HOST, PUBLIC);
    }
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let req = req.body(body.into()).unwrap();
    let resp = h.public.clone().oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    Reply {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

/// `X-Hub-Signature-256` as GitHub computes it.
fn sign(secret: &HookSecret, body: &str) -> String {
    use aws_lc_rs::hmac;
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.expose().as_bytes());
    let tag = hmac::sign(&key, body.as_bytes());
    format!("sha256={}", data_encoding::HEXLOWER.encode(tag.as_ref()))
}

async fn github(h: &Harness, path: &str, secret: &HookSecret, event: &str, body: &str) -> Reply {
    let signature = sign(secret, body);
    let headers = [
        ("x-github-event", event),
        ("x-hub-signature-256", signature.as_str()),
    ];
    outside(h, "POST", path, &headers, body.to_owned()).await
}

#[tokio::test]
async fn a_push_is_reported_and_nothing_else_is() {
    let mut h = setup().await;
    open(&mut h).await;
    auto_deploy(&mut h, true).await;
    let (path, secret) = webhook(&mut h).await;
    let jobs = h.store.recent_jobs(None, 50).unwrap().len();

    let r = github(&h, &path, &secret, "ping", r#"{"zen":"hi"}"#).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["result"], "ignored");
    let r = github(&h, &path, &secret, "push", r#"{"ref":"refs/heads/dev"}"#).await;
    assert_eq!(
        (r.status, &r.body["result"]),
        (StatusCode::OK, &json!("ignored"))
    );
    assert!(h.pushes.waiting().is_empty());

    let r = github(&h, &path, &secret, "push", MAIN).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    assert_eq!(r.body["result"], "accepted");
    assert_eq!(h.pushes.waiting(), ["site"]);
    // The same request again, and many more: still one thing to look at,
    // and no job, because the Git host has not been asked yet.
    for _ in 0..50 {
        github(&h, &path, &secret, "push", MAIN).await;
    }
    assert_eq!(h.pushes.waiting(), ["site"]);
    assert_eq!(h.store.recent_jobs(None, 50).unwrap().len(), jobs);

    let r = h.call("GET", "/api/apps/site", None).await;
    let hook = &r.body["auto_deploy"]["webhook"];
    assert_eq!(hook["url"], format!("https://{PUBLIC}{path}"));
    assert_eq!(hook["last_ok_at"], h.now());
    assert_eq!(hook["last_refused_at"], Value::Null);
    assert!(!r.body.to_string().contains(secret.expose()), "shown once");
}

#[tokio::test]
async fn gitlab_and_the_others_get_in_with_the_same_secret() {
    let mut h = setup().await;
    open(&mut h).await;
    auto_deploy(&mut h, true).await;
    let (path, secret) = webhook(&mut h).await;
    let signature = sign(&secret, MAIN);
    let hex = signature.strip_prefix("sha256=").unwrap();
    let bitbucket = r#"{"push":{"changes":[{"new":{"type":"branch","name":"main"}}]}}"#;
    let bitbucket_signature = sign(&secret, bitbucket);
    for (headers, body) in [
        (
            [
                ("x-gitlab-event", "Push Hook"),
                ("x-gitlab-token", secret.expose()),
            ],
            MAIN,
        ),
        (
            [("x-forgejo-event", "push"), ("x-forgejo-signature", hex)],
            MAIN,
        ),
        (
            [("x-gitea-event", "push"), ("x-gitea-signature", hex)],
            MAIN,
        ),
        (
            [
                ("x-event-key", "repo:push"),
                ("x-hub-signature", &bitbucket_signature),
            ],
            bitbucket,
        ),
    ] {
        let r = outside(&h, "POST", &path, &headers, body).await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{headers:?} {:?}", r.body);
    }
}

#[tokio::test]
async fn a_stranger_gets_nothing_done() {
    let mut h = setup().await;
    open(&mut h).await;
    auto_deploy(&mut h, true).await;
    let (path, secret) = webhook(&mut h).await;
    let good = sign(&secret, MAIN);
    let other = sign(&HookSecret::generate().unwrap(), MAIN);
    let push = ("x-github-event", "push");

    // Without the address there is nothing to try a signature on.
    for uri in [
        "/hooks/00000000000000000000000000000000",
        "/hooks/site",
        "/hooks/",
    ] {
        let r = outside(
            &h,
            "POST",
            uri,
            &[push, ("x-hub-signature-256", &good)],
            MAIN,
        )
        .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
    }
    let r = h.call("GET", "/api/apps/site", None).await;
    assert_eq!(
        r.body["auto_deploy"]["webhook"]["last_refused_at"],
        Value::Null
    );

    // With it, only the secret counts, and only for this body.
    for (headers, body) in [
        (vec![push], MAIN),
        (vec![push, ("x-hub-signature-256", &other)], MAIN),
        (
            vec![push, ("x-hub-signature-256", &good)],
            r#"{"ref":"refs/heads/main"}"#,
        ),
        (vec![push, ("x-gitlab-token", "guess")], MAIN),
    ] {
        let r = outside(&h, "POST", &path, &headers, body).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{headers:?}");
    }
    assert!(h.pushes.waiting().is_empty());
    let r = h.call("GET", "/api/apps/site", None).await;
    let hook = &r.body["auto_deploy"]["webhook"];
    assert_eq!(hook["last_refused_at"], h.now());
    assert_eq!(hook["last_ok_at"], Value::Null);

    // A body that never ends is not collected.
    let huge = vec![b' '; 2 * 1024 * 1024 + 1];
    let r = outside(
        &h,
        "POST",
        &path,
        &[push, ("x-hub-signature-256", &good)],
        huge,
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_panel_is_not_behind_the_public_address() {
    let mut h = setup().await;
    open(&mut h).await;
    let cookie = format!("{COOKIE_NAME}={}", h.cookie.clone().unwrap());
    let own = [
        ("cookie", cookie.as_str()),
        ("origin", "https://hooks.example.com"),
    ];
    let everything = make(
        &mut h,
        "all",
        &["read", "logs", "deploy", "operate", "configure", "data"],
        None,
    )
    .await;
    let bearer = format!("Bearer {everything}");

    // Neither the owner's own session nor a token with every right reaches
    // more than the two endpoints for deploys.
    let doc = serde_json::to_value(kh_api::openapi()).unwrap();
    let mut open = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            let method = method.to_uppercase();
            let uri = path
                .replace("{slug}", "blog")
                .replace("{id}", "1")
                .replace("{run}", "1");
            let r = outside(&h, &method, &uri, &own, "{}").await;
            assert!(
                matches!(r.status, StatusCode::NOT_FOUND | StatusCode::UNAUTHORIZED),
                "{method} {path}: {}",
                r.status
            );
            let r = outside(&h, &method, &uri, &[("authorization", &bearer)], "{}").await;
            if r.status != StatusCode::NOT_FOUND || r.body["error"] != "not_found" {
                open.push(format!("{method} {path}"));
            }
        }
    }
    open.sort();
    assert_eq!(open, ["GET /api/jobs/{id}", "POST /api/apps/{slug}/deploy"]);
    for uri in ["/", "/index.html", "/apps", "/api/healthz", "/api/setup"] {
        let r = outside(&h, "GET", uri, &own, "").await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
    }
    // And the panel's own port knows no webhooks.
    let r = h.call("POST", "/hooks/x", None).await;
    assert_ne!(r.status, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn it_is_closed_until_opened_and_after_it_is_closed() {
    let mut h = setup().await;
    let token = make(&mut h, "ci", &["deploy"], Some(&["blog"])).await;
    let bearer = format!("Bearer {token}");
    let auth = [("authorization", bearer.as_str())];
    let deploy = "/api/apps/blog/deploy";
    assert_eq!(
        outside(&h, "POST", deploy, &auth, "").await.status,
        StatusCode::NOT_FOUND
    );
    // No webhook without an address to put it at.
    let r = h.call("POST", "/api/apps/site/push-webhook", None).await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    open(&mut h).await;
    let r = h.call("GET", "/api/settings", None).await;
    assert_eq!(r.body["public_api_host"], PUBLIC);
    assert_eq!(
        outside(&h, "POST", deploy, &auth, "").await.status,
        StatusCode::ACCEPTED
    );
    // By another name it is not there.
    for host in ["127.0.0.1:8471", "blog.example.com", "evil.example"] {
        let headers = [("host", host), auth[0]];
        let r = outside(&h, "POST", deploy, &headers, "").await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{host}");
    }

    let (path, secret) = webhook(&mut h).await;
    let r = h.call("DELETE", "/api/settings/public-api", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    assert_eq!(
        outside(&h, "POST", deploy, &auth, "").await.status,
        StatusCode::NOT_FOUND
    );
    let r = github(&h, &path, &secret, "push", MAIN).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = h.call("GET", "/api/apps/site", None).await;
    assert_eq!(r.body["auto_deploy"]["webhook"]["url"], Value::Null);
    let r = h.call("DELETE", "/api/settings/public-api", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Opened again, the webhook works as before.
    open(&mut h).await;
    let r = github(&h, &path, &secret, "push", MAIN).await;
    assert_eq!(r.status, StatusCode::OK, "automatic deploys are off");
    assert_eq!(r.body["result"], "ignored");
    assert!(h.pushes.waiting().is_empty());
}

#[tokio::test]
async fn opening_it_takes_a_fresh_factor_and_a_name_of_its_own() {
    let mut h = setup().await;
    h.advance(10 * 60);
    let body = |host: &str| Some(json!({"host": host}));
    let r = h
        .call("PUT", "/api/settings/public-api", body(PUBLIC))
        .await;
    assert_eq!(r.body["error"], "step_up_required");
    let r = h.call("POST", "/api/apps/site/push-webhook", None).await;
    assert_eq!(r.body["error"], "step_up_required");
    step_up(&mut h).await;
    for (host, status) in [
        ("blog.example.com", StatusCode::CONFLICT),
        ("*.example.com", StatusCode::BAD_REQUEST),
        ("203.0.113.7", StatusCode::BAD_REQUEST),
        ("hooks.example.com:8470", StatusCode::BAD_REQUEST),
        ("https://hooks.example.com", StatusCode::BAD_REQUEST),
        ("", StatusCode::BAD_REQUEST),
    ] {
        let r = h.call("PUT", "/api/settings/public-api", body(host)).await;
        assert_eq!(r.status, status, "{host}");
    }
    assert_eq!(h.store.setting("public_api.host").unwrap(), None);
    let r = h
        .call(
            "PUT",
            "/api/settings/public-api",
            body(" Hooks.Example.com "),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    assert_eq!(
        h.store.setting("public_api.host").unwrap().as_deref(),
        Some(PUBLIC)
    );

    // From now on no app can take the name.
    let domains = json!({"domains": ["blog.example.com", PUBLIC]});
    let r = h.call("PUT", "/api/apps/blog/domains", Some(domains)).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let mut app = app_body();
    app["slug"] = json!("late");
    app["domains"] = json!([PUBLIC]);
    let r = h.call("POST", "/api/apps", Some(app)).await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    let log = h.store.audit_page(None, None, 50).unwrap();
    assert!(
        log.iter()
            .any(|e| e.action == "settings.public_api.set" && e.detail == PUBLIC)
    );
}

#[tokio::test]
async fn webhooks_belong_to_git_apps_and_are_replaced_and_removed() {
    let mut h = setup().await;
    open(&mut h).await;
    auto_deploy(&mut h, true).await;
    let r = h.call("POST", "/api/apps/blog/push-webhook", None).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "an image has no branch");
    let r = h.call("DELETE", "/api/apps/site/push-webhook", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let (old, old_secret) = webhook(&mut h).await;
    let (new, secret) = webhook(&mut h).await;
    assert_ne!(old, new);
    let r = github(&h, &old, &old_secret, "push", MAIN).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = github(&h, &new, &old_secret, "push", MAIN).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = github(&h, &new, &secret, "push", MAIN).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);

    // Removing it only takes access away, so no fresh factor.
    h.advance(10 * 60);
    let r = h.call("DELETE", "/api/apps/site/push-webhook", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = github(&h, &new, &secret, "push", MAIN).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let log =
        serde_json::to_string(&h.call("GET", "/api/audit?limit=100", None).await.body).unwrap();
    assert!(!log.contains(secret.expose()) && !log.contains(old_secret.expose()));
}

#[tokio::test]
async fn a_ci_job_deploys_its_app_and_waits_for_the_result() {
    let mut h = setup().await;
    open(&mut h).await;
    let token = make(&mut h, "ci", &["deploy"], Some(&["blog"])).await;
    let bearer = format!("Bearer {token}");
    let auth = [("authorization", bearer.as_str())];

    let r = outside(&h, "POST", "/api/apps/blog/deploy", &auth, "").await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    let id = r.body["id"].as_i64().unwrap();
    // Another push before it began is part of the same deploy.
    let r = outside(&h, "POST", "/api/apps/blog/deploy", &auth, "").await;
    assert_eq!(
        (r.status, r.body["id"].as_i64()),
        (StatusCode::ACCEPTED, Some(id))
    );
    while h
        .store
        .claim_job(h.now())
        .unwrap()
        .is_some_and(|j| j.id != id)
    {}
    // Once it runs, it may have read the branch already.
    let r = outside(&h, "POST", "/api/apps/blog/deploy", &auth, "").await;
    assert_ne!(r.body["id"].as_i64(), Some(id));

    let job = format!("/api/jobs/{id}");
    let r = outside(&h, "GET", &job, &auth, "").await;
    assert_eq!(
        (r.status, &r.body["state"]),
        (StatusCode::OK, &json!("running"))
    );
    let events = h.store.audit_page(None, None, 50).unwrap();
    assert!(events.iter().any(|e| e.actor.starts_with("token:ci (")));

    // Not another app, not without the token, and not from a web page.
    let r = outside(&h, "POST", "/api/apps/site/deploy", &auth, "").await;
    assert_eq!(r.body["error"], "other_app");
    for headers in [vec![], vec![("authorization", "Bearer keelhost_wrong")]] {
        let r = outside(&h, "POST", "/api/apps/blog/deploy", &headers, "").await;
        assert_eq!(r.body["error"], "bad_token", "{headers:?}");
        let r = outside(&h, "GET", &job, &headers, "").await;
        assert_eq!(r.body["error"], "bad_token", "{headers:?}");
    }
    let page = [auth[0], ("origin", "https://evil.example")];
    let r = outside(&h, "POST", "/api/apps/blog/deploy", &page, "").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

/// A request whose body never arrives keeps its place. When all places are
/// taken the next one is told to come back, and the panel does not notice.
#[tokio::test]
async fn a_crowd_is_turned_away_and_the_panel_goes_on() {
    let mut h = setup().await;
    open(&mut h).await;
    let (path, _) = webhook(&mut h).await;
    let mut held = tokio::task::JoinSet::new();
    let (keep, _) = tokio::sync::broadcast::channel::<()>(1);
    for _ in 0..16 {
        let (app, uri, mut until) = (h.public.clone(), path.clone(), keep.subscribe());
        held.spawn(async move {
            let body = Body::from_stream(futures_util::stream::once(async move {
                let _ = until.recv().await;
                Ok::<_, std::io::Error>("")
            }));
            let req = Request::post(uri).header(header::HOST, PUBLIC);
            app.oneshot(req.body(body).unwrap()).await.unwrap().status()
        });
    }
    tokio::task::yield_now().await;
    let r = outside(&h, "POST", "/hooks/x", &[], "").await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        h.call("GET", "/api/apps", None).await.status,
        StatusCode::OK
    );
    drop(keep);
    while let Some(status) = held.join_next().await {
        assert_eq!(status.unwrap(), StatusCode::FORBIDDEN);
    }
    let r = outside(&h, "POST", "/hooks/x", &[], "").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
