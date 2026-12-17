//! End-to-end tests of the HTTP API through the real router, with an
//! in-memory store, a fake clock and a mock Cloudflare API.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use kh_api::{ApiConfig, AppState, COOKIE_NAME};
use kh_secrets::{MasterKey, Token, TotpSecret};
use kh_store::Store;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt;
use wiremock::matchers::{bearer_token, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const HOST: &str = "panel.example.com";
const ORIGIN: &str = "https://panel.example.com";
const START: i64 = 1_800_000_000;
const PASSWORD: &str = "correct horse battery staple";

struct Harness {
    app: Router,
    store: Arc<Store>,
    time: Arc<AtomicI64>,
    jobs: Arc<Notify>,
    cookie: Option<String>,
    totp: Option<TotpSecret>,
}

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Value,
}

impl Harness {
    fn new(cloudflare_api: &str) -> Self {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let time = Arc::new(AtomicI64::new(START));
        let t = time.clone();
        let jobs = Arc::new(Notify::new());
        let config = ApiConfig {
            web_dir: None,
            cloudflare_api: cloudflare_api.to_owned(),
        };
        let state = AppState::new(
            store.clone(),
            Arc::new(MasterKey::generate().unwrap()),
            Arc::new(move || t.load(Ordering::SeqCst)),
            jobs.clone(),
            config,
        );
        Self {
            app: kh_api::router(state),
            store,
            time,
            jobs,
            cookie: None,
            totp: None,
        }
    }

    fn advance(&self, secs: i64) {
        self.time.fetch_add(secs, Ordering::SeqCst);
    }

    fn now(&self) -> i64 {
        self.time.load(Ordering::SeqCst)
    }

    async fn send(
        &mut self,
        method: &str,
        uri: &str,
        body: Option<Value>,
        origin: Option<&str>,
    ) -> Reply {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, HOST);
        if let Some(o) = origin {
            req = req.header(header::ORIGIN, o);
        }
        if let Some(c) = &self.cookie {
            req = req.header(header::COOKIE, format!("{COOKIE_NAME}={c}"));
        }
        let req = match body {
            Some(b) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Reply {
            status,
            headers,
            body,
        }
    }

    async fn call(&mut self, method: &str, uri: &str, body: Option<Value>) -> Reply {
        let r = self.send(method, uri, body, Some(ORIGIN)).await;
        if let Some(c) = set_cookie(&r) {
            self.cookie = (!c.is_empty()).then_some(c);
        }
        r
    }

    /// The code for the next unused step. Moves the clock 30 s so codes are
    /// never reused.
    fn code(&self) -> String {
        self.advance(30);
        let step = u64::try_from(self.now()).unwrap() / 30;
        format!("{:06}", self.totp.as_ref().unwrap().code_at_step(step))
    }

    /// Runs first-account setup and leaves the harness signed in.
    async fn setup(&mut self) -> Vec<String> {
        let token = Token::generate().unwrap();
        self.store
            .create_bootstrap_token(&token.hash(), self.now() + 1800)
            .unwrap();
        let r = self
            .call(
                "POST",
                "/api/setup/begin",
                Some(json!({"token": token.expose(), "username": "kevin"})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        let secret = r.body["secret"].as_str().unwrap();
        let bytes = data_encoding::BASE32_NOPAD
            .decode(secret.as_bytes())
            .unwrap();
        self.totp = Some(TotpSecret::from_bytes(&bytes));
        let code = self.code();
        let r = self
            .call(
                "POST",
                "/api/setup/complete",
                Some(json!({"token": token.expose(), "username": "kevin", "password": PASSWORD, "code": code})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        assert!(self.cookie.is_some());
        r.body["recovery_codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap().to_owned())
            .collect()
    }
}

fn set_cookie(r: &Reply) -> Option<String> {
    let v = r.headers.get(header::SET_COOKIE)?.to_str().ok()?;
    let pair = v.split(';').next()?;
    pair.strip_prefix(&format!("{COOKIE_NAME}="))
        .map(str::to_owned)
}

fn app_body() -> Value {
    json!({"slug": "blog", "image": "ghcr.io/acme/blog:1.0", "internal_port": 8080, "domains": ["blog.example.com"]})
}

#[tokio::test]
async fn setup_login_step_up_and_deploy() {
    let mut h = Harness::new("http://127.0.0.1:9");
    let r = h.call("GET", "/api/setup", None).await;
    assert_eq!(r.body["needed"], true);
    h.setup().await;
    assert_eq!(
        h.call("GET", "/api/setup", None).await.body["needed"],
        false
    );

    // Creating an app is low risk; deploying needs a recent second factor.
    let r = h.call("POST", "/api/apps", Some(app_body())).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    h.advance(10 * 60);
    let r = h.call("POST", "/api/apps/blog/deploy", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.body["error"], "step_up_required");

    let code = h.code();
    let r = h
        .call("POST", "/api/auth/step-up", Some(json!({"code": code})))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = h.call("POST", "/api/apps/blog/deploy", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    assert_eq!(r.body["state"], "queued");
    let id = r.body["id"].as_i64().unwrap();
    let r = h.call("GET", &format!("/api/jobs/{id}"), None).await;
    assert_eq!(r.body["app"], "blog");

    // Env values are write-only: names come back, values never do.
    let r = h
        .call(
            "PUT",
            "/api/apps/blog/env/DATABASE_URL",
            Some(json!({"value": "postgres://s3cret"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.body);
    let r = h.call("GET", "/api/apps/blog", None).await;
    assert!(r.body.to_string().contains("DATABASE_URL"));
    assert!(!r.body.to_string().contains("s3cret"));

    // Logout ends the session server-side.
    let old = h.cookie.clone();
    let r = h.call("POST", "/api/auth/logout", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    h.cookie = old;
    assert_eq!(
        h.call("GET", "/api/auth/me", None).await.status,
        StatusCode::UNAUTHORIZED
    );

    // Sign in again with password + TOTP.
    h.cookie = None;
    let code = h.code();
    let r = h
        .call(
            "POST",
            "/api/auth/login",
            Some(json!({"username": "kevin", "password": PASSWORD, "code": code})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(
        h.call("GET", "/api/auth/me", None).await.body["username"],
        "kevin"
    );
}

#[tokio::test]
async fn session_cookie_flags() {
    let mut h = Harness::new("http://127.0.0.1:9");
    let token = Token::generate().unwrap();
    h.store
        .create_bootstrap_token(&token.hash(), START + 1800)
        .unwrap();
    let r = h
        .call(
            "POST",
            "/api/setup/begin",
            Some(json!({"token": token.expose(), "username": "kevin"})),
        )
        .await;
    let bytes = data_encoding::BASE32_NOPAD
        .decode(r.body["secret"].as_str().unwrap().as_bytes())
        .unwrap();
    h.totp = Some(TotpSecret::from_bytes(&bytes));
    let code = h.code();
    let r = h
        .call(
            "POST",
            "/api/setup/complete",
            Some(json!({"token": token.expose(), "username": "kevin", "password": PASSWORD, "code": code})),
        )
        .await;
    let c = r.headers.get(header::SET_COOKIE).unwrap().to_str().unwrap();
    assert!(c.starts_with("__Host-kh_session="));
    for flag in [
        "Secure",
        "HttpOnly",
        "SameSite=Strict",
        "Path=/",
        "Max-Age=43200",
    ] {
        assert!(c.contains(flag), "missing {flag} in {c}");
    }
    assert!(!c.contains("Domain="));
    assert_eq!(r.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert!(r.headers.get(header::CONTENT_SECURITY_POLICY).is_some());
}

#[tokio::test]
async fn wrong_codes_lock_the_account() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    h.cookie = None;
    for _ in 0..5 {
        let r = h
            .call(
                "POST",
                "/api/auth/login",
                Some(json!({"username": "kevin", "password": "wrong password!", "code": "000000"})),
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    // Locked now, even with the right password and code.
    let code = h.code();
    let r = h
        .call(
            "POST",
            "/api/auth/login",
            Some(json!({"username": "kevin", "password": PASSWORD, "code": code})),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    h.advance(3600);
    let code = h.code();
    let r = h
        .call(
            "POST",
            "/api/auth/login",
            Some(json!({"username": "kevin", "password": PASSWORD, "code": code})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}

#[tokio::test]
async fn recovery_codes_work_once() {
    let mut h = Harness::new("http://127.0.0.1:9");
    let codes = h.setup().await;
    assert_eq!(codes.len(), 10);
    h.cookie = None;
    let login = json!({"username": "kevin", "password": PASSWORD, "code": codes[0]});
    assert_eq!(
        h.call("POST", "/api/auth/login", Some(login.clone()))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        h.call("GET", "/api/auth/me", None).await.body["recovery_codes_left"],
        9
    );
    h.cookie = None;
    assert_eq!(
        h.call("POST", "/api/auth/login", Some(login)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn idle_sessions_expire() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    assert_eq!(
        h.call("GET", "/api/auth/me", None).await.status,
        StatusCode::OK
    );
    h.advance(31 * 60);
    assert_eq!(
        h.call("GET", "/api/auth/me", None).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn cross_site_writes_are_refused() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let r = h
        .send(
            "POST",
            "/api/apps",
            Some(app_body()),
            Some("https://evil.example"),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = h.send("POST", "/api/apps", Some(app_body()), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(h.store.app("blog").unwrap().is_none());
}

#[tokio::test]
async fn setup_needs_a_valid_token_and_runs_once() {
    let mut h = Harness::new("http://127.0.0.1:9");
    let r = h
        .call(
            "POST",
            "/api/setup/begin",
            Some(json!({"token": "nope", "username": "kevin"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    h.setup().await;
    let token = Token::generate().unwrap();
    h.store
        .create_bootstrap_token(&token.hash(), h.now() + 1800)
        .unwrap();
    let r = h
        .call(
            "POST",
            "/api/setup/begin",
            Some(json!({"token": token.expose(), "username": "eve"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn unauthenticated_and_unknown_routes() {
    let mut h = Harness::new("http://127.0.0.1:9");
    assert_eq!(
        h.call("GET", "/api/apps", None).await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = h.call("GET", "/api/nope", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.body["error"], "not_found");
    assert_eq!(
        h.call("GET", "/api/healthz", None).await.body["status"],
        "ok"
    );
}

#[tokio::test]
async fn cloudflare_token_is_verified_then_sealed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user/tokens/verify"))
        .and(bearer_token("good-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"success": true, "errors": [], "messages": [], "result": {"id": "x", "status": "active"}}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/user/tokens/verify"))
        .respond_with(ResponseTemplate::new(401).set_body_json(
            json!({"success": false, "errors": [{"code": 1000, "message": "Invalid API Token"}], "messages": [], "result": null}),
        ))
        .mount(&server)
        .await;
    let mut h = Harness::new(&server.uri());
    h.setup().await;

    let r = h
        .call(
            "PUT",
            "/api/settings/cloudflare",
            Some(json!({"token": "bad-token"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    assert!(!r.body.to_string().contains("bad-token"));
    let r = h
        .call(
            "PUT",
            "/api/settings/cloudflare",
            Some(json!({"token": "good-token"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.body);

    let sealed = h
        .store
        .secret("integration", "cloudflare_token")
        .unwrap()
        .unwrap();
    assert!(!sealed.windows(10).any(|w| w == b"good-token"));
    let r = h.call("GET", "/api/settings", None).await;
    assert_eq!(r.body["cloudflare_configured"], true, "{:?}", r.body);
    assert!(!r.body.to_string().contains("good-token"));
}

#[tokio::test]
async fn openapi_lists_every_route() {
    let doc = serde_json::to_value(kh_api::openapi()).unwrap();
    let paths = doc["paths"].as_object().unwrap();
    for p in [
        "/api/auth/login",
        "/api/apps/{slug}/deploy",
        "/api/settings/cloudflare",
        "/api/jobs/{id}",
    ] {
        assert!(paths.contains_key(p), "missing {p}");
    }
}

/// The web client is generated from `apps/web/src/lib/api/openapi.json`.
/// Run with `UPDATE_OPENAPI=1` to rewrite it, then `bun run gen:api`.
#[test]
fn committed_openapi_document_is_current() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/web/src/lib/api/openapi.json");
    let current = kh_api::openapi().to_pretty_json().unwrap() + "\n";
    if std::env::var_os("UPDATE_OPENAPI").is_some() {
        std::fs::write(&path, &current).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == current,
        "apps/web/src/lib/api/openapi.json is stale: run `UPDATE_OPENAPI=1 cargo test -p kh-api --test api` and `bun run gen:api`"
    );
}

#[tokio::test]
async fn enqueue_wakes_the_worker() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    h.call("POST", "/api/apps", Some(app_body())).await;
    let notified = h.jobs.clone();
    let wait = tokio::spawn(async move { notified.notified().await });
    tokio::task::yield_now().await;
    let r = h.call("POST", "/api/apps/blog/deploy", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    tokio::time::timeout(std::time::Duration::from_secs(1), wait)
        .await
        .unwrap()
        .unwrap();
}
