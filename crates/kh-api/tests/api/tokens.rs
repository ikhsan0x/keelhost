//! API tokens (ADR-0034). `every_endpoint_does_what_the_document_says`
//! calls each endpoint of the OpenAPI document with each right, so a new
//! endpoint cannot be open to tokens without showing up here and in
//! `docs/runbooks/api.md`.

use super::*;

const RIGHTS: [&str; 6] = ["read", "logs", "deploy", "operate", "configure", "data"];
/// Errors that mean the token was turned away before the handler ran.
const REFUSED: [&str; 5] = [
    "missing_right",
    "other_app",
    "needs_all_apps",
    "not_for_tokens",
    "bad_token",
];

/// Calls the API as a script does: no cookie and no `Origin`.
async fn script(h: &Harness, token: &str, method: &str, uri: &str, body: Option<Value>) -> Reply {
    raw(h, token, method, uri, body, &[]).await
}

pub(super) async fn raw(
    h: &Harness,
    token: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
    more: &[(&str, &str)],
) -> Reply {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "127.0.0.1:8470")
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    for (name, value) in more {
        req = req.header(*name, *value);
    }
    let req = match body {
        Some(b) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let resp = h.app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    Reply {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

fn request(name: &str, rights: &[&str], apps: Option<&[&str]>) -> Value {
    json!({"name": name, "rights": rights, "apps": apps, "expires_in_days": 30})
}

pub(super) async fn make(
    h: &mut Harness,
    name: &str,
    rights: &[&str],
    apps: Option<&[&str]>,
) -> String {
    let r = h
        .call("POST", "/api/tokens", Some(request(name, rights, apps)))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    r.body["token"].as_str().unwrap().to_owned()
}

pub(super) async fn step_up(h: &mut Harness) {
    let code = h.code();
    let r = h
        .call("POST", "/api/auth/step-up", Some(json!({"code": code})))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}

pub(super) async fn add_app(h: &mut Harness, slug: &str) {
    let mut body = app_body();
    body["slug"] = json!(slug);
    body["domains"] = json!([format!("{slug}.example.com")]);
    let r = h.call("POST", "/api/apps", Some(body)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
}

/// Signed in, with the apps `blog` and `shop`.
pub(super) async fn two_apps() -> Harness {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    add_app(&mut h, "blog").await;
    add_app(&mut h, "shop").await;
    h
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach {
    App,
    Server,
    Listed,
}

/// How the OpenAPI document says an endpoint can be called.
#[derive(Debug)]
pub(super) struct Endpoint {
    pub(super) method: String,
    pub(super) path: String,
    public: bool,
    /// `None`: closed to tokens. `Some(None)`: open to every token.
    pub(super) token: Option<Option<String>>,
    pub(super) reach: Option<Reach>,
}

pub(super) fn endpoints() -> Vec<Endpoint> {
    let doc = serde_json::to_value(kh_api::openapi()).unwrap();
    let mut all = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            let ways = op["security"].as_array().unwrap();
            let token = ways.iter().find_map(|w| w.get("token")).map(|rights| {
                let rights = rights.as_array().unwrap();
                assert!(rights.len() <= 1);
                rights.first().map(|r| r.as_str().unwrap().to_owned())
            });
            let text = op["description"].as_str().unwrap_or_default();
            let last = text.lines().last().unwrap_or_default();
            all.push(Endpoint {
                method: method.to_uppercase(),
                path: path.clone(),
                public: ways == &[json!({})],
                reach: token.as_ref().map(|_| match last {
                    l if l.ends_with(" on this app.") => Reach::App,
                    l if l.ends_with(" on every app.") => Reach::Server,
                    l if l.ends_with(" gets only what belongs to them.") => Reach::Listed,
                    l => panic!("{method} {path}: {l}"),
                }),
                token,
            });
        }
    }
    assert!(all.len() > 110, "{}", all.len());
    all
}

impl Endpoint {
    fn uri(&self, app: &str) -> String {
        self.path
            .replace("{slug}", app)
            .replace("{app}", app)
            .replace("{of}", "app")
            .replace("{name}", "NAME")
            .replace("{id}", "1")
            .replace("{run}", "1")
    }

    async fn call(&self, h: &Harness, token: &str, app: &str) -> Reply {
        // Stay below the rate limit, which has a test of its own.
        h.advance(1);
        script(h, token, &self.method, &self.uri(app), None).await
    }
}

fn refusal(r: &Reply) -> Option<&str> {
    r.body["error"].as_str().filter(|e| REFUSED.contains(e))
}

#[tokio::test]
async fn every_endpoint_does_what_the_document_says() {
    let mut h = two_apps().await;
    let mut tokens = Vec::new();
    for right in RIGHTS {
        tokens.push((right, make(&mut h, right, &[right], None).await));
    }
    for e in endpoints() {
        for (right, token) in &tokens {
            let r = e.call(&h, token, "blog").await;
            let expected = match &e.token {
                _ if e.public => None,
                None => Some("not_for_tokens"),
                Some(Some(needed)) if needed != right => Some("missing_right"),
                Some(_) => None,
            };
            assert_eq!(refusal(&r), expected, "{e:?} with {right}: {:?}", r.body);
            if expected.is_some() {
                assert_eq!(r.status, StatusCode::FORBIDDEN, "{e:?}");
            }
        }
    }
}

#[tokio::test]
async fn only_public_endpoints_answer_without_signing_in() {
    let mut h = two_apps().await;
    h.cookie = None;
    for e in endpoints() {
        let r = h.call(&e.method, &e.uri("blog"), None).await;
        assert_eq!(r.body["error"] != "unauthenticated", e.public, "{e:?}");
    }
}

#[tokio::test]
async fn a_token_for_one_app_reaches_no_other() {
    let mut h = two_apps().await;
    let at = h.now();
    for app in ["blog", "shop", "host"] {
        h.store
            .open_alert(&format!("x:{app}"), "app_down", app, app, at)
            .unwrap();
    }
    h.call("POST", "/api/apps/blog/deploy", None).await;
    h.call("POST", "/api/apps/shop/deploy", None).await;
    let shop_job = h.store.recent_jobs(Some("shop"), 1).unwrap()[0].id;
    let blog_job = h.store.recent_jobs(Some("blog"), 1).unwrap()[0].id;
    h.store
        .enqueue_job(r#"{"kind":"clean_images"}"#, None, at)
        .unwrap();
    let volumes = ["blog", "shop"].map(|app| kh_metrics::VolumeUsage {
        app: app.into(),
        size_bytes: 1 << 30,
        used_bytes: Some(1 << 20),
        mounted: true,
        database: false,
    });
    h.metrics.insert_volumes(at, &volumes).unwrap();
    let token = make(&mut h, "one app", &RIGHTS, Some(&["blog"])).await;

    let mut listed = 0;
    for e in endpoints() {
        let Some(reach) = e.reach else { continue };
        // The same answer for an app that exists and one that does not.
        for app in ["shop", "ghost"] {
            let r = e.call(&h, &token, app).await;
            let expected = match reach {
                Reach::App => Some("other_app"),
                Reach::Server => Some("needs_all_apps"),
                Reach::Listed => None,
            };
            assert_eq!(refusal(&r), expected, "{e:?}: {:?}", r.body);
            if e.path != "/api/openapi.json" {
                let text = r.body.to_string();
                assert!(!text.contains("shop"), "{e:?}: {text}");
            }
            listed += usize::from(reach == Reach::Listed);
        }
        let r = e.call(&h, &token, "blog").await;
        assert_eq!(refusal(&r).is_some(), reach == Reach::Server, "{e:?}");
    }
    assert_eq!(listed, 16, "8 lists, each asked twice");

    let r = script(&h, &token, "GET", "/api/apps", None).await;
    assert_eq!(r.body.as_array().unwrap().len(), 1, "{:?}", r.body);
    let r = script(&h, &token, "GET", "/api/overview", None).await;
    assert_eq!(r.body["host"], Value::Null);
    assert_eq!(r.body["open_alerts"].as_array().unwrap().len(), 1);
    let r = script(&h, &token, "GET", "/api/volumes", None).await;
    assert_eq!(r.body["volumes"].as_array().unwrap().len(), 1);
    let r = script(&h, &token, "GET", "/api/alerts?limit=1", None).await;
    assert_eq!(r.body[0]["subject"], "blog", "the limit counts afterwards");
    let r = script(&h, &token, "GET", "/api/jobs", None).await;
    let jobs = r.body.as_array().unwrap();
    assert!(!jobs.is_empty() && jobs.iter().all(|j| j["app"] == "blog"));
    for (job, status) in [
        (blog_job, StatusCode::OK),
        (shop_job, StatusCode::NOT_FOUND),
        (shop_job + 1, StatusCode::NOT_FOUND),
    ] {
        let r = script(&h, &token, "GET", &format!("/api/jobs/{job}"), None).await;
        assert_eq!(r.status, status, "{:?}", r.body);
    }
}

#[tokio::test]
async fn a_token_ends_with_its_app() {
    let mut h = two_apps().await;
    let token = make(&mut h, "ci", &["deploy"], Some(&["blog"])).await;
    h.store.delete_app("blog").unwrap();
    let r = script(&h, &token, "GET", "/api/token", None).await;
    assert_eq!(r.body["apps"], json!([]), "{:?}", r.body);
    // A later app with the same name is another app.
    add_app(&mut h, "blog").await;
    let r = script(&h, &token, "POST", "/api/apps/blog/deploy", None).await;
    assert_eq!(r.body["error"], "other_app");
}

#[tokio::test]
async fn a_script_deploys_and_the_audit_log_names_it() {
    let mut h = two_apps().await;
    let token = make(&mut h, "GitHub Actions", &["deploy"], Some(&["blog"])).await;
    // Its rights were confirmed when it was made; nobody is there to step
    // up now, and the browser session is long over.
    h.advance(20 * 24 * 3600);
    let r = script(&h, &token, "POST", "/api/apps/blog/deploy", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    let job = r.body["id"].as_i64().unwrap();
    let r = script(&h, &token, "GET", &format!("/api/jobs/{job}"), None).await;
    assert_eq!(r.body["state"], "queued");

    let own = script(&h, &token, "GET", "/api/token", None).await.body;
    assert_eq!(own["name"], "GitHub Actions");
    assert_eq!(own["rights"], json!(["deploy"]));
    assert_eq!(own["apps"], json!(["blog"]));
    assert_eq!(own["last_used_at"], h.now());
    let id = own["id"].as_str().unwrap();
    let event = &h.store.recent_audit(1).unwrap()[0];
    assert_eq!(event.action, "job.enqueue");
    assert_eq!(event.actor, format!("token:GitHub Actions ({id})"));

    h.advance(10 * 24 * 3600);
    let r = script(&h, &token, "GET", "/api/token", None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "after 30 days");
    assert_eq!(r.body["error"], "bad_token");
}

#[tokio::test]
async fn making_a_token_needs_a_fresh_factor_and_shows_it_once() {
    let mut h = two_apps().await;
    h.advance(10 * 60);
    let body = request("ci", &["read", "deploy", "read"], None);
    let r = h.call("POST", "/api/tokens", Some(body.clone())).await;
    assert_eq!(r.body["error"], "step_up_required");
    step_up(&mut h).await;
    let r = h.call("POST", "/api/tokens", Some(body.clone())).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let token = r.body["token"].as_str().unwrap().to_owned();
    let id = r.body["info"]["id"].as_str().unwrap().to_owned();
    assert!(token.starts_with("keelhost_"));
    assert_eq!(r.body["info"]["rights"], json!(["read", "deploy"]));
    assert_eq!(r.body["info"]["apps"], Value::Null);
    let r = h.call("POST", "/api/tokens", Some(body)).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "one name, one token");

    for uri in ["/api/tokens", "/api/audit"] {
        let text = h.call("GET", uri, None).await.body.to_string();
        assert!(text.contains(&id) && !text.contains(&token[9..]), "{uri}");
    }
    let event = &h.store.recent_audit(1).unwrap()[0];
    assert_eq!(event.action, "auth.token_create");
    assert_eq!(event.detail, "read, deploy on every app, for 30 day(s)");

    // Taking it away again needs no second factor.
    h.advance(10 * 60);
    let uri = format!("/api/tokens/{id}");
    assert_eq!(h.status("DELETE", &uri, None).await, StatusCode::NO_CONTENT);
    assert_eq!(h.status("DELETE", &uri, None).await, StatusCode::NOT_FOUND);
    let r = script(&h, &token, "GET", "/api/apps", None).await;
    assert_eq!(r.body["error"], "bad_token");
}

#[tokio::test]
async fn all_tokens_can_be_revoked_at_once() {
    let mut h = two_apps().await;
    let a = make(&mut h, "a", &["read"], None).await;
    let b = make(&mut h, "b", &["read"], Some(&["shop"])).await;
    let r = h.call("DELETE", "/api/tokens", None).await;
    assert_eq!(r.body["revoked"], 2);
    for token in [a, b] {
        let r = script(&h, &token, "GET", "/api/token", None).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn token_requests_are_checked() {
    let mut h = two_apps().await;
    let with = |field: &str, value: Value| {
        let mut body = request("ci", &["read"], Some(&["blog"]));
        body[field] = value;
        body
    };
    for body in [
        with("name", json!("")),
        with("name", json!("a\nb")),
        with("rights", json!([])),
        with("rights", json!(["admin"])),
        with("apps", json!([])),
        with("apps", json!(["ghost"])),
        with("apps", json!(["../blog"])),
        with("expires_in_days", json!(0)),
        with("expires_in_days", json!(366)),
        with("user_id", json!(1)),
    ] {
        let status = h.status("POST", "/api/tokens", Some(body.clone())).await;
        assert!(status.is_client_error(), "{body}: {status}");
    }
    assert_eq!(h.call("GET", "/api/tokens", None).await.body, json!([]));
}

#[tokio::test]
async fn a_cookie_next_to_a_token_adds_nothing() {
    let mut h = two_apps().await;
    let token = make(&mut h, "ci", &["read"], None).await;
    let cookie = format!("{COOKIE_NAME}={}", h.cookie.as_ref().unwrap());
    let with = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    let host = |uri: &str| format!("https://{HOST}{uri}");
    for (method, uri, error) in [
        ("POST", "/api/apps/blog/deploy", "missing_right"),
        ("DELETE", "/api/apps/blog", "not_for_tokens"),
        ("GET", "/api/account", "not_for_tokens"),
        ("GET", "/api/tokens", "not_for_tokens"),
    ] {
        let req = Request::builder()
            .method(method)
            .uri(host(uri))
            .header(header::HOST, HOST)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(with[0].0, with[0].1)
            .header(with[1].0, with[1].1)
            .body(Body::empty())
            .unwrap();
        let resp = h.app.clone().oneshot(req).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], error, "{method} {uri}");
    }
}

#[tokio::test]
async fn no_web_page_can_use_a_token() {
    let mut h = two_apps().await;
    let token = make(&mut h, "ci", &["deploy"], None).await;
    let uri = "/api/apps/blog/deploy";
    for page in [
        ("origin", "https://evil.example"),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-site", "same-site"),
    ] {
        let r = raw(&h, &token, "POST", uri, None, &[page]).await;
        assert_eq!(r.body["error"], "forbidden", "{page:?}");
        assert!(r.headers.get("access-control-allow-origin").is_none());
    }
    // Without a token of ours, the check for our own pages stays.
    let r = raw(&h, "something-else", "POST", uri, None, &[]).await;
    assert_eq!(r.body["error"], "forbidden");
    let r = script(&h, "keelhost_made-up", "POST", uri, None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_script_in_a_loop_is_slowed_down() {
    let mut h = two_apps().await;
    let token = make(&mut h, "loop", &["operate", "read"], None).await;
    let other = make(&mut h, "calm", &["read"], None).await;
    let mut reply = None;
    for _ in 0..61 {
        reply = Some(script(&h, &token, "POST", "/api/apps/blog/restart", None).await);
    }
    let r = reply.unwrap();
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.body["error"], "rate_limited");
    let wait: i64 = r.headers[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    for t in [&token, &other] {
        let r = script(&h, t, "GET", "/api/apps", None).await;
        assert_eq!(r.status, StatusCode::OK, "reading goes on");
    }
    h.advance(wait);
    let r = script(&h, &token, "POST", "/api/apps/blog/restart", None).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "nothing is deployed");
}

/// The tables in the guide, by right.
fn tables() -> String {
    let all = endpoints();
    let mut out = String::new();
    for right in [None].into_iter().chain(RIGHTS.map(Some)) {
        let title = match right {
            None => "Every token".to_owned(),
            Some(r) => format!("`{r}`"),
        };
        out.push_str(&format!("\n### {title}\n\n| Endpoint | Token for |\n"));
        out.push_str("| --- | --- |\n");
        for e in &all {
            if e.token.as_ref().map(|t| t.as_deref()) != Some(right) {
                continue;
            }
            let reach = match e.reach.unwrap() {
                Reach::App => "that app",
                Reach::Server => "every app",
                Reach::Listed => "any",
            };
            out.push_str(&format!("| `{} {}` | {reach} |\n", e.method, e.path));
        }
    }
    out
}

/// `docs/runbooks/api.md` lists what tokens can use.
#[test]
fn the_guide_lists_every_open_endpoint() {
    check_guide("api.md", &tables());
}

/// Compares the generated part of a guide with what it should say. Run with
/// `UPDATE_OPENAPI=1` to rewrite it.
pub(super) fn check_guide(name: &str, new: &str) {
    const START: &str = "<!-- made by `UPDATE_OPENAPI=1 cargo test -p kh-api --test api` -->\n";
    const END: &str = "\n<!-- end -->";
    let guides = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/runbooks");
    let path = guides.join(name);
    let guide = std::fs::read_to_string(&path).unwrap();
    let (before, rest) = guide.split_once(START).unwrap();
    let (old, after) = rest.split_once(END).unwrap();
    if std::env::var_os("UPDATE_OPENAPI").is_some() {
        std::fs::write(&path, format!("{before}{START}{new}{END}{after}")).unwrap();
        return;
    }
    assert!(
        old == new,
        "docs/runbooks/{name} is stale: run `UPDATE_OPENAPI=1 cargo test -p kh-api --test api`"
    );
}
