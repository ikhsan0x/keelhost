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
use kh_deploy::auto_deploy::Pushes;
use kh_deploy::backup::{BackupError, Backups, BoxFuture, Repo, ResticCommand, ResticRunner};
use kh_deploy::volumes::Piece;
use kh_secrets::{MasterKey, Token, TotpSecret};
use kh_store::{MetricsDb, Store};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::sync::mpsc::{Receiver, Sender};
use tower::ServiceExt;
use wiremock::matchers::{bearer_token, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[path = "api/account.rs"]
mod account;
#[path = "api/assistant.rs"]
mod assistant;
#[path = "api/backup_volumes.rs"]
mod backup_volumes;
#[path = "api/databases.rs"]
mod databases;
#[path = "api/disk.rs"]
mod disk;
#[path = "api/files.rs"]
mod files;
#[path = "api/firewall.rs"]
mod firewall;
#[path = "api/git_access.rs"]
mod git_access;
#[path = "api/mcp.rs"]
mod mcp;
#[path = "api/passkeys.rs"]
mod passkeys;
#[path = "api/push.rs"]
mod push;
#[path = "api/schedules.rs"]
mod schedules;
#[path = "api/templates.rs"]
mod templates;
#[path = "api/tokens.rs"]
mod tokens;

const HOST: &str = "panel.example.com";
const ORIGIN: &str = "https://panel.example.com";
const START: i64 = 1_800_000_000;
const PASSWORD: &str = "correct horse battery staple";

struct Harness {
    app: Router,
    /// What is behind the public address.
    public: Router,
    pushes: Arc<Pushes>,
    store: Arc<Store>,
    key: Arc<MasterKey>,
    metrics: Arc<MetricsDb>,
    time: Arc<AtomicI64>,
    jobs: Arc<Notify>,
    cookie: Option<String>,
    /// Where the browser has the panel open.
    host: &'static str,
    totp: Option<TotpSecret>,
    volume: Arc<files::FakeVolume>,
    /// Holds the backup staging directory while backups are on.
    _staging: Option<tempfile::TempDir>,
    backups: Option<Arc<Backups>>,
}

/// Answers `docker.app_logs` for deployment 1 and refuses the others.
struct LogHelper;

impl kh_deploy::Helper for LogHelper {
    async fn call(
        &self,
        op: kh_protocol::Operation,
    ) -> Result<kh_protocol::OkDetail, kh_deploy::HelperError> {
        use kh_protocol::{ErrorCode, LogLine, LogStream, OkDetail, Operation};
        let Operation::DockerAppLogs(req) = op else {
            panic!("the API only reads logs, not {op:?}")
        };
        if req.deployment != 1 {
            return Err(kh_deploy::HelperError::Refused {
                op: "docker.app_logs",
                code: ErrorCode::Conflict,
                message: "the container is gone".into(),
            });
        }
        Ok(OkDetail::AppLogs {
            lines: vec![LogLine {
                stream: LogStream::Stderr,
                at: "2026-12-21T10:00:00Z".into(),
                text: format!("{} asked for {}", req.app.as_str(), req.lines),
            }],
            truncated: true,
        })
    }
}

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Value,
}

impl Harness {
    fn new(cloudflare_api: &str) -> Self {
        Self::build(cloudflare_api, None)
    }

    fn with_backups(runner: Arc<dyn ResticRunner>) -> Self {
        Self::build("http://127.0.0.1:9", Some(runner))
    }

    fn build(cloudflare_api: &str, runner: Option<Arc<dyn ResticRunner>>) -> Self {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let time = Arc::new(AtomicI64::new(START));
        let t = time.clone();
        let jobs = Arc::new(Notify::new());
        let config = ApiConfig {
            web_dir: None,
            cloudflare_api: cloudflare_api.to_owned(),
            public_api: true,
            offline: true,
        };
        let metrics = Arc::new(MetricsDb::open_in_memory().unwrap());
        let key = Arc::new(MasterKey::generate().unwrap());
        let clock: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || t.load(Ordering::SeqCst));
        let mut state = AppState::new(
            store.clone(),
            metrics.clone(),
            key.clone(),
            clock.clone(),
            jobs.clone(),
            config,
        );
        state = state.with_logs(Arc::new(LogHelper));
        state = state.with_images(Arc::new(disk::FixedImages));
        state = state.with_tasks(schedules::tasks(&store, &key, &clock));
        state = state.with_repos(Arc::new(git_access::FakeHost::default()));
        state = state.with_firewall(firewall::FakeFirewall::new());
        let volume = files::FakeVolume::new();
        state = state.with_files(volume.clone(), volume.uploads()).unwrap();
        let (mut staging, mut service) = (None, None);
        if let Some(runner) = runner {
            let dir = tempfile::tempdir().unwrap();
            let backups = Backups::new(
                store.clone(),
                key.clone(),
                runner,
                dir.path().join("backup-staging"),
                clock,
            );
            backups.include_volumes(Arc::new(backup_volumes::NoVolumes));
            state = state.with_backups(backups.clone());
            service = Some(backups);
            staging = Some(dir);
        }
        let pushes = Arc::new(Pushes::default());
        state = state.with_pushes(pushes.clone());
        Self {
            public: kh_api::public_router(state.clone()),
            pushes,
            app: kh_api::router(state),
            store,
            key,
            metrics,
            time,
            jobs,
            cookie: None,
            host: HOST,
            totp: None,
            volume,
            _staging: staging,
            backups: service,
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
            .header(header::HOST, self.host);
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
        let origin = match self.host {
            HOST => ORIGIN.to_owned(),
            other => format!("http://{other}"),
        };
        let r = self.send(method, uri, body, Some(&origin)).await;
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

    /// Reads the secret of a new authenticator, as scanning the QR code does.
    fn enroll(&mut self, enrollment: &Value) {
        let secret = enrollment["secret"].as_str().unwrap();
        let bytes = data_encoding::BASE32_NOPAD
            .decode(secret.as_bytes())
            .unwrap();
        self.totp = Some(TotpSecret::from_bytes(&bytes));
    }

    /// Signs in from a new browser with a password and one more field.
    async fn sign_in(&mut self, password: &str, factor: &str, value: Value) -> Reply {
        self.cookie = None;
        let mut body = json!({"username": "kevin", "password": password});
        body[factor] = value;
        self.call("POST", "/api/auth/login", Some(body)).await
    }

    async fn status(&mut self, method: &str, uri: &str, body: Option<Value>) -> StatusCode {
        self.call(method, uri, body).await.status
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
        self.enroll(&r.body);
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
    json!({
        "slug": "blog",
        "source": {"kind": "oci_image", "image": "ghcr.io/acme/blog:1.0"},
        "internal_port": 8080,
        "domains": ["blog.example.com"]
    })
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
        "/api/apps/{slug}/deployments/{id}/build-log",
        "/api/settings/cloudflare",
        "/api/jobs/{id}",
        "/api/backups",
        "/api/backups/target",
        "/api/backups/run",
        "/api/backups/volumes",
        "/api/apps/{slug}/volume",
        "/api/apps/{slug}/volume/restore",
        "/api/apps/{slug}/domains",
        "/api/apps/{slug}/web-protection",
        "/api/apps/{slug}/logs",
        "/api/apps/{slug}/files",
        "/api/apps/{slug}/files/content",
        "/api/apps/{slug}/files/text",
        "/api/apps/{slug}/files/folder",
        "/api/apps/{slug}/files/rename",
        "/api/apps/{slug}/stop",
        "/api/apps/{slug}/start",
        "/api/apps/{slug}/restart",
        "/api/apps/{slug}/deployments/{id}/rollback",
        "/api/apps/{slug}/auto-deploy",
        "/api/apps/{slug}/git-access",
        "/api/apps/{slug}/database",
        "/api/apps/{slug}/database/dump",
        "/api/apps/{slug}/cache",
        "/api/templates/wordpress",
        "/api/apps/{slug}/schedules",
        "/api/apps/{slug}/schedules/{id}",
        "/api/apps/{slug}/schedules/{id}/run",
        "/api/apps/{slug}/schedules/{id}/runs",
        "/api/apps/{slug}/schedules/{id}/runs/{run}",
        "/api/volumes",
        "/api/assistant",
        "/api/assistant/enabled",
        "/api/assistant/provider",
        "/api/assistant/provider/test",
        "/api/assistant/runs",
        "/api/assistant/runs/{id}",
        "/api/assistant/plans/{id}/approve",
        "/api/assistant/plans/{id}/dismiss",
        "/api/volumes/{app}/{of}",
        "/api/apps/{slug}/volume/grow",
        "/api/apps/{slug}/database/grow",
        "/api/images",
        "/api/images/settings",
        "/api/images/clean",
        "/api/firewall",
        "/api/firewall/confirm",
        "/api/firewall/revert",
        "/api/firewall/ssh",
        "/api/firewall/ssh/unblock",
        "/api/tokens",
        "/api/tokens/{id}",
        "/api/token",
        "/api/openapi.json",
    ] {
        assert!(paths.contains_key(p), "missing {p}");
    }
    // The web client names its calls by operationId, so they must differ.
    let mut ids = std::collections::BTreeSet::new();
    for item in paths.values() {
        for op in item.as_object().unwrap().values() {
            if let Some(id) = op.get("operationId").and_then(Value::as_str) {
                assert!(ids.insert(id.to_owned()), "operationId {id} is used twice");
            }
        }
    }
}

/// Two types with one name would silently share a single schema.
#[test]
fn schema_names_are_unique() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut names = std::collections::BTreeSet::new();
    let mut left = vec![src];
    while let Some(path) = left.pop() {
        if path.is_dir() {
            left.extend(std::fs::read_dir(path).unwrap().map(|f| f.unwrap().path()));
            continue;
        }
        let text = std::fs::read_to_string(path).unwrap();
        for item in text.split("ToSchema)]").skip(1) {
            let mut words = item.split_whitespace();
            words.find(|w| *w == "struct" || *w == "enum").unwrap();
            let name = words.next().unwrap().trim_end_matches(';');
            assert!(names.insert(name.to_owned()), "schema {name} exists twice");
        }
    }
    assert!(names.len() > 50, "{}", names.len());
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

#[tokio::test]
async fn dashboard_reads_metrics_alerts_and_audit() {
    use kh_metrics::{ContainerSample, HostSample, ProbeResult};

    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let r = h.call("POST", "/api/apps", Some(app_body())).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);

    let now = h.now();
    for i in 0..10 {
        h.metrics
            .insert_host(&HostSample {
                at: now - 600 + i * 60,
                cpu_pct: 20.0,
                load1: 0.5,
                mem_used: 512 << 20,
                mem_total: 1 << 30,
                swap_used: 0,
                disk_used: 10 << 30,
                disk_total: 40 << 30,
                net_rx_bytes: 1000 * u64::try_from(i).unwrap(),
                net_tx_bytes: 0,
            })
            .unwrap();
    }
    let sample = ContainerSample {
        app: "blog".into(),
        deployment: 1,
        state: "running".into(),
        restart_count: 0,
        oom_killed: false,
        cpu_pct: 3.5,
        mem_bytes: 64 << 20,
        mem_limit_bytes: 256 << 20,
        net_rx_bytes: 0,
        net_tx_bytes: 0,
        blk_read_bytes: 0,
        blk_write_bytes: 0,
        pids: 4,
    };
    h.metrics.insert_containers(now - 10, &[sample]).unwrap();
    h.metrics
        .insert_probes(
            now - 10,
            &[ProbeResult {
                app: "blog".into(),
                ok: false,
                status: Some(502),
                latency_ms: 12,
                error: None,
            }],
        )
        .unwrap();
    h.store
        .open_alert(
            "app_down:blog",
            "app_down",
            "blog",
            "blog is not answering",
            now,
        )
        .unwrap();

    let r = h.call("GET", "/api/overview", None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["host"]["mem_total"], 1u64 << 30);
    assert_eq!(r.body["apps"][0]["slug"], "blog");
    assert_eq!(r.body["apps"][0]["state"], "running");
    assert_eq!(r.body["apps"][0]["up"], false);
    assert_eq!(r.body["apps"][0]["status"], 502);
    assert_eq!(r.body["open_alerts"][0]["kind"], "app_down");

    let r = h.call("GET", "/api/metrics/host?range=1h", None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert!(!r.body.as_array().unwrap().is_empty());
    let r = h.call("GET", "/api/metrics/host?range=2y", None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    for range in ["1h", "6h", "24h", "7d"] {
        let path = format!("/api/metrics/apps/blog?range={range}");
        let r = h.call("GET", &path, None).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        assert_eq!(r.body[0]["uptime_pct"], 0.0);
        assert_eq!(r.body[0]["latency_ms"], 12.0);
    }
    let r = h.call("GET", "/api/metrics/apps/nope", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let r = h.call("GET", "/api/alerts?open=true", None).await;
    assert_eq!(r.body.as_array().unwrap().len(), 1);

    // The audit log pages newest first and filters by action prefix.
    let r = h.call("GET", "/api/audit?limit=2", None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let events = r.body["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["action"], "alert.open");
    let before = r.body["next_before"].as_i64().unwrap();
    let r = h
        .call(
            "GET",
            &format!("/api/audit?limit=200&before={before}"),
            None,
        )
        .await;
    assert!(
        r.body["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["seq"].as_i64().unwrap() < before)
    );
    assert!(r.body["next_before"].is_null());
    let r = h.call("GET", "/api/audit?action=app.", None).await;
    assert!(
        r.body["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["action"].as_str().unwrap().starts_with("app."))
    );
    let r = h.call("GET", "/api/audit?action=a%27%3B", None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h.call("GET", "/api/audit/verify", None).await;
    assert_eq!(r.body["intact"], true, "{:?}", r.body);
}

#[tokio::test]
async fn alert_webhook_is_validated_sealed_and_never_shown() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    for bad in [
        "http://93.184.215.14/hook",
        "https://10.0.0.5/hook",
        "https://[::1]/hook",
        "https://user:pw@93.184.215.14/hook",
        "not a url",
    ] {
        let r = h
            .call(
                "PUT",
                "/api/settings/alerts/webhook",
                Some(json!({"url": bad})),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {:?}", r.body);
    }
    let r = h
        .call("POST", "/api/settings/alerts/webhook/test", None)
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);

    let url = "https://93.184.215.14/hooks/T0K3N-secret-part";
    let r = h
        .call(
            "PUT",
            "/api/settings/alerts/webhook",
            Some(json!({"url": url})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.body);
    let sealed = h
        .store
        .secret("system", "alerts.webhook_url")
        .unwrap()
        .unwrap();
    assert!(!sealed.windows(6).any(|w| w == b"T0K3N-"));
    let r = h.call("GET", "/api/settings", None).await;
    assert_eq!(r.body["alerts_webhook_configured"], true, "{:?}", r.body);
    assert!(!r.body.to_string().contains("T0K3N"));
    let r = h.call("GET", "/api/audit?action=settings.", None).await;
    assert!(r.body.to_string().contains("settings.alerts_webhook.set"));
    assert!(!r.body.to_string().contains("T0K3N"));

    // Removing it needs a recent second factor, like setting it.
    h.advance(10 * 60);
    let r = h.call("DELETE", "/api/settings/alerts/webhook", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let code = h.code();
    h.call("POST", "/api/auth/step-up", Some(json!({"code": code})))
        .await;
    let r = h.call("DELETE", "/api/settings/alerts/webhook", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = h.call("GET", "/api/settings", None).await;
    assert_eq!(r.body["alerts_webhook_configured"], false);
}

#[tokio::test]
async fn git_and_static_sources_are_checked() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;

    let git = json!({
        "slug": "api",
        "source": {"kind": "git_dockerfile", "url": "https://github.com/acme/api.git", "branch": "main"},
        "internal_port": 3000,
        "domains": ["api.example.com"]
    });
    let r = h.call("POST", "/api/apps", Some(git)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["source"]["kind"], "git_dockerfile");
    assert_eq!(r.body["source"]["dockerfile"], "Dockerfile");
    assert_eq!(r.body["internal_port"], 3000);

    // Static sites always listen on 8080, whatever the request says.
    let site = json!({
        "slug": "docs",
        "source": {"kind": "static_site", "url": "https://codeberg.org/acme/docs", "branch": "pages"},
        "internal_port": 80,
        "domains": ["docs.example.com"]
    });
    let r = h.call("POST", "/api/apps", Some(site)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["internal_port"], 8080);

    // Built by what the repository holds; the port is found out later.
    let auto = json!({
        "slug": "shop",
        "source": {"kind": "git_auto", "url": "https://github.com/acme/mono", "branch": "main",
            "folder": "/apps/shop/", "start_command": ["node", "server.js"]},
        "domains": ["shop.example.com"]
    });
    let r = h.call("POST", "/api/apps", Some(auto)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["source"]["folder"], "apps/shop");
    assert_eq!(r.body["source"]["build_command"], json!([]));
    assert_eq!(r.body["source"]["port"], Value::Null);
    assert_eq!(r.body["internal_port"], 3000);
    h.store.set_internal_port("shop", 8080).unwrap();
    let limits = r.body["limits"].clone();
    let mut source = r.body["source"].clone();
    for (port, want) in [(Value::Null, 8080), (json!(4000), 4000)] {
        source["port"] = port;
        let body = json!({"source": source, "limits": limits});
        let r = h.call("PUT", "/api/apps/shop", Some(body)).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        assert_eq!(r.body["internal_port"], want);
    }

    let auto = |more: Value| {
        let mut source = json!({"kind": "git_auto", "url": "https://github.com/acme/api",
            "branch": "main"});
        for (key, value) in more.as_object().unwrap() {
            source[key] = value.clone();
        }
        source
    };
    let bad_sources = [
        auto(json!({"folder": "../x"})),
        auto(json!({"folder": "a b"})),
        auto(json!({"build_command": ["npm run build"]})),
        auto(json!({"start_command": ["node", "a\nb"]})),
        auto(json!({"port": 0})),
        auto(json!({"url": "https://127.0.0.1/a"})),
        json!({"kind": "git_dockerfile", "url": "http://github.com/acme/api", "branch": "main"}),
        json!({"kind": "git_dockerfile", "url": "https://user:pw@github.com/acme/api", "branch": "main"}),
        json!({"kind": "static_site", "url": "https://u:x/pw@github.com/acme/api", "branch": "main"}),
        json!({"kind": "git_dockerfile", "url": "ssh://git@github.com/acme/api", "branch": "main"}),
        json!({"kind": "git_dockerfile", "url": "https://127.0.0.1/acme/api", "branch": "main"}),
        json!({"kind": "git_dockerfile", "url": "https://github.com/acme/api", "branch": "--upload-pack=x"}),
        json!({"kind": "git_dockerfile", "url": "https://github.com/acme/api", "branch": "main", "dockerfile": "../Dockerfile"}),
        json!({"kind": "git_dockerfile", "url": "https://github.com/acme/api", "branch": "main", "dockerfile": "/etc/passwd"}),
        json!({"kind": "static_site", "url": "file:///etc", "branch": "main"}),
        json!({"kind": "oci_image", "image": "keelhost.invalid/other:b1"}),
    ];
    for (i, source) in bad_sources.into_iter().enumerate() {
        let body = json!({
            "slug": format!("bad{i}"),
            "source": source,
            "internal_port": 3000,
            "domains": [format!("bad{i}.example.com")]
        });
        let r = h.call("POST", "/api/apps", Some(body)).await;
        assert!(
            r.status == StatusCode::BAD_REQUEST || r.status == StatusCode::UNPROCESSABLE_ENTITY,
            "case {i}: {:?} {:?}",
            r.status,
            r.body
        );
        assert!(
            h.store.app(&format!("bad{i}")).unwrap().is_none(),
            "case {i}"
        );
    }
}

#[tokio::test]
async fn build_logs_are_scoped_to_their_app() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let r = h.call("POST", "/api/apps", Some(app_body())).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let mut other = app_body();
    other["slug"] = json!("other");
    other["domains"] = json!(["other.example.com"]);
    let r = h.call("POST", "/api/apps", Some(other)).await;
    assert_eq!(r.status, StatusCode::CREATED);

    let id = h.store.create_deployment("blog", h.now()).unwrap();
    h.store.start_build(id, Some(&"a".repeat(40))).unwrap();
    h.store.set_build_log(id, "Step 1/2 : FROM alpine").unwrap();
    let plain = h.store.create_deployment("blog", h.now()).unwrap();

    let r = h
        .call(
            "GET",
            &format!("/api/apps/blog/deployments/{id}/build-log"),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["log"], "Step 1/2 : FROM alpine");
    let r = h.call("GET", "/api/apps/blog", None).await;
    assert_eq!(r.body["deployments"][1]["source_commit"], "a".repeat(40));
    assert_eq!(r.body["deployments"][1]["state"], "building");

    for uri in [
        format!("/api/apps/other/deployments/{id}/build-log"),
        format!("/api/apps/blog/deployments/{plain}/build-log"),
        "/api/apps/blog/deployments/999/build-log".to_owned(),
    ] {
        let r = h.call("GET", &uri, None).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
    }
}

const SNAP: &str = "6ed96590c45c95c2df16716e3b04b3af9e7b5d89d1490715eae39db3422920b5";
const REPO_PASSWORD: &str = "a long repository passphrase";
const S3_SECRET: &str = "S3cr3t-Access-Key-Value";

/// A restic stand-in that never touches the network. It refuses
/// `wrong_password` and remembers whether the repository exists.
#[derive(Default)]
struct FakeRestic {
    initialised: std::sync::Mutex<bool>,
    calls: std::sync::Mutex<Vec<String>>,
}

impl ResticRunner for FakeRestic {
    fn run<'a>(
        &'a self,
        repo: &'a Repo,
        cmd: &'a ResticCommand,
    ) -> BoxFuture<'a, Result<String, BackupError>> {
        Box::pin(async move {
            let debug = format!("{repo:?}");
            assert!(!debug.contains(S3_SECRET) && !debug.contains(REPO_PASSWORD));
            let name = match cmd {
                ResticCommand::Init => "init",
                ResticCommand::CheckAccess => "check",
                ResticCommand::Backup { .. } => "backup",
                ResticCommand::Snapshots => "snapshots",
                ResticCommand::Forget(_) => "forget",
                ResticCommand::Restore { .. } => "restore",
                ResticCommand::VolumeSnapshots => "volume snapshots",
                ResticCommand::Unlock => "unlock",
                ResticCommand::SaveVolume { .. } | ResticCommand::LoadVolume { .. } => {
                    unreachable!("these need a stream")
                }
            };
            self.calls.lock().unwrap().push(name.to_owned());
            match cmd {
                ResticCommand::Init => {
                    let mut init = self.initialised.lock().unwrap();
                    if *init {
                        return Err(BackupError::RepositoryExists);
                    }
                    *init = true;
                    Ok(String::new())
                }
                ResticCommand::Backup { .. } => Ok(format!(
                    "{{\"message_type\":\"summary\",\"files_new\":3,\"data_added\":710,\"total_files_processed\":3,\"snapshot_id\":\"{SNAP}\"}}\n"
                )),
                ResticCommand::Snapshots => Ok(format!(
                    "[{{\"id\":\"{SNAP}\",\"time\":\"2027-01-15T08:00:00Z\",\"paths\":[\"/x/panel\"]}}]"
                )),
                ResticCommand::VolumeSnapshots => Ok(backup_volumes::snapshots()),
                _ => Ok(String::new()),
            }
        })
    }

    fn feed<'a>(
        &'a self,
        _: &'a Repo,
        _: &'a ResticCommand,
        _: Receiver<Piece>,
    ) -> BoxFuture<'a, Result<String, BackupError>> {
        unreachable!("the API copies no volume itself")
    }

    fn pour<'a>(
        &'a self,
        _: &'a Repo,
        _: &'a ResticCommand,
        _: Sender<Piece>,
    ) -> BoxFuture<'a, Result<(), BackupError>> {
        unreachable!("the API copies no volume itself")
    }
}

fn target_body() -> Value {
    json!({
        "endpoint": "https://abc123.r2.cloudflarestorage.com",
        "bucket": "kh-backups",
        "prefix": "vps-1",
        "region": "auto",
        "access_key_id": "AKIAEXAMPLE",
        "secret_access_key": S3_SECRET,
        "password": REPO_PASSWORD,
    })
}

#[tokio::test]
async fn backups_need_a_target_and_never_show_secrets() {
    let runner = Arc::new(FakeRestic::default());
    let mut h = Harness::with_backups(runner.clone());
    h.setup().await;

    let r = h.call("GET", "/api/backups", None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["target"], Value::Null);
    assert_eq!(r.body["schedule"]["enabled"], false);
    let r = h.call("POST", "/api/backups/run", None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);

    // Bad input is refused before restic runs.
    let mut weak = target_body();
    weak["password"] = json!("short");
    let r = h.call("PUT", "/api/backups/target", Some(weak)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    let mut private = target_body();
    private["endpoint"] = json!("https://10.0.0.5");
    let r = h.call("PUT", "/api/backups/target", Some(private)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    assert!(runner.calls.lock().unwrap().is_empty());

    // Setting the target needs a recent second factor.
    h.advance(10 * 60);
    let r = h
        .call("PUT", "/api/backups/target", Some(target_body()))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let code = h.code();
    h.call("POST", "/api/auth/step-up", Some(json!({"code": code})))
        .await;
    let r = h
        .call("PUT", "/api/backups/target", Some(target_body()))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["repository"], "created");
    // Pointing at the same repository again opens it.
    let r = h
        .call("PUT", "/api/backups/target", Some(target_body()))
        .await;
    assert_eq!(r.body["repository"], "existing", "{:?}", r.body);

    let r = h.call("GET", "/api/backups", None).await;
    assert_eq!(r.body["target"]["bucket"], "kh-backups");
    assert_eq!(r.body["target"]["access_key_id"], "AKIAEXAMPLE");
    for path in ["/api/backups", "/api/audit?action=backup."] {
        let text = h.call("GET", path, None).await.body.to_string();
        assert!(!text.contains(S3_SECRET), "{path}");
        assert!(!text.contains(REPO_PASSWORD), "{path}");
    }
    for name in ["secret_access_key", "password"] {
        let sealed = h.store.secret("backup", name).unwrap().unwrap();
        assert!(!sealed.windows(8).any(|w| w == &S3_SECRET.as_bytes()[..8]));
        assert!(
            !sealed
                .windows(8)
                .any(|w| w == &REPO_PASSWORD.as_bytes()[..8])
        );
    }

    // Schedule and retention.
    let r = h
        .call(
            "PUT",
            "/api/backups/schedule",
            Some(json!({"enabled": true, "keep_daily": 7, "keep_weekly": 4, "keep_monthly": 0})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.body);
    let r = h
        .call(
            "PUT",
            "/api/backups/schedule",
            Some(json!({"enabled": true, "keep_daily": 0, "keep_weekly": 0, "keep_monthly": 0})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);

    // A manual run is recorded, then shows up in the overview.
    let r = h.call("POST", "/api/backups/run", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    let id = r.body["run_id"].as_i64().unwrap();
    let mut state = Value::Null;
    for _ in 0..200 {
        let r = h.call("GET", "/api/backups", None).await;
        state = r.body["runs"][0]["state"].clone();
        if state != "running" && r.body["running"] == false {
            assert_eq!(r.body["runs"][0]["id"], id);
            assert_eq!(r.body["runs"][0]["snapshot_id"], SNAP);
            assert!(r.body["last_success_at"].is_i64());
            assert_eq!(r.body["schedule"]["keep_daily"], 7);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(state, "succeeded");
    let calls = runner.calls.lock().unwrap().clone();
    assert!(
        calls.ends_with(&["backup".to_owned(), "forget".to_owned()]),
        "{calls:?}"
    );

    let r = h.call("GET", "/api/backups/snapshots", None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body[0]["id"], SNAP);

    let audit = h
        .call("GET", "/api/audit?action=backup.", None)
        .await
        .body
        .to_string();
    for action in [
        "backup.target.set",
        "backup.schedule",
        "backup.run",
        "backup.succeeded",
    ] {
        assert!(audit.contains(action), "{action} missing: {audit}");
    }

    // Forgetting the target needs a recent second factor too.
    h.advance(10 * 60);
    let r = h.call("DELETE", "/api/backups/target", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let code = h.code();
    h.call("POST", "/api/auth/step-up", Some(json!({"code": code})))
        .await;
    let r = h.call("DELETE", "/api/backups/target", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.body);
    let r = h.call("GET", "/api/backups", None).await;
    assert_eq!(r.body["target"], Value::Null);
    assert!(h.store.secret("backup", "password").unwrap().is_none());
}

#[tokio::test]
async fn backup_routes_without_the_service_fail_cleanly() {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let r = h.call("GET", "/api/backups", None).await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{:?}", r.body);
}

#[tokio::test]
async fn volumes_are_checked_kept_at_their_size_and_listed() {
    use kh_metrics::VolumeUsage;

    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let mut body = app_body();
    for (path, size) in [
        ("data", 512),
        ("/etc", 512),
        ("/proc/x", 512),
        ("/tmp/cache", 512),
        ("/data/../etc", 512),
        ("/data", 10),
        ("/data", 2_000_000),
    ] {
        body["volume"] = json!({"path": path, "size_mib": size});
        let r = h.call("POST", "/api/apps", Some(body.clone())).await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "{path} {size}: {:?}",
            r.body
        );
    }
    body["volume"] = json!({"path": "/data", "size_mib": 512});
    let r = h.call("POST", "/api/apps", Some(body)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["volume"]["path"], "/data");
    assert_eq!(r.body["volume"]["size_mib"], 512);
    assert!(r.body["volume"]["mounted"].is_null());

    // The path can move; the size is the quota and stays.
    let r = h
        .call(
            "PUT",
            "/api/apps/blog/volume",
            Some(json!({"path": "/srv/data", "size_mib": 512})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["volume"]["path"], "/srv/data");
    let r = h
        .call(
            "PUT",
            "/api/apps/blog/volume",
            Some(json!({"path": "/srv/data", "size_mib": 1024})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);

    // Usage comes from the monitor's last check. "old" is a volume whose
    // app was deleted; a new app called "old" must match its size.
    h.metrics
        .insert_volumes(
            h.now(),
            &[
                VolumeUsage {
                    database: false,
                    app: "blog".into(),
                    size_bytes: 512 << 20,
                    mounted: true,
                    used_bytes: Some(100 << 20),
                },
                VolumeUsage {
                    database: false,
                    app: "old".into(),
                    size_bytes: 64 << 20,
                    mounted: true,
                    used_bytes: Some(1 << 20),
                },
            ],
        )
        .unwrap();
    let r = h.call("GET", "/api/apps/blog", None).await;
    assert_eq!(r.body["volume"]["used_bytes"], 100 << 20);
    assert_eq!(r.body["volume"]["mounted"], true);
    let r = h.call("GET", "/api/volumes", None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["checked_at"], h.now());
    let list = r.body["volumes"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["has_app"], true);
    assert_eq!(list[1]["app"], "old");
    assert_eq!(list[1]["has_app"], false);

    let mut old = app_body();
    old["slug"] = json!("old");
    old["domains"] = json!(["old.example.com"]);
    old["volume"] = json!({"path": "/data", "size_mib": 128});
    let r = h.call("POST", "/api/apps", Some(old.clone())).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);
    old["volume"]["size_mib"] = json!(64);
    let r = h.call("POST", "/api/apps", Some(old)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);

    let audit = h.call("GET", "/api/audit", None).await;
    assert!(
        audit.body.to_string().contains("app.volume.set"),
        "{:?}",
        audit.body
    );
}

/// Two apps, "blog" and "other", with a fresh second factor.
async fn two_apps() -> Harness {
    let mut h = Harness::new("http://127.0.0.1:9");
    h.setup().await;
    let mut other = app_body();
    other["slug"] = json!("other");
    other["domains"] = json!(["other.example.com"]);
    for body in [app_body(), other] {
        let r = h.call("POST", "/api/apps", Some(body)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    }
    h
}

fn settings_body() -> Value {
    json!({
        "source": {"kind": "oci_image", "image": "ghcr.io/acme/blog:2.0"},
        "internal_port": 9000,
        "limits": {"memory_mib": 512, "cpu_millis": 1000, "pids": 128}
    })
}

#[tokio::test]
async fn app_settings_can_be_changed() {
    let mut h = two_apps().await;
    let r = h.call("PUT", "/api/apps/blog", Some(settings_body())).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["source"]["image"], "ghcr.io/acme/blog:2.0");
    assert_eq!(r.body["internal_port"], 9000);
    assert_eq!(r.body["limits"]["memory_mib"], 512);
    assert_eq!(r.body["domains"], json!(["blog.example.com"]));
    let jobs = h.call("GET", "/api/jobs", None).await;
    assert_eq!(jobs.body, json!([]), "nothing runs until a deploy");

    // The same rules as at creation.
    let mut bad = [settings_body(), settings_body(), settings_body()];
    bad[0]["limits"]["memory_mib"] = json!(1);
    bad[1]["internal_port"] = json!(0);
    bad[2]["source"]["image"] = json!("keelhost.invalid/other:b1");
    for body in bad {
        let r = h.call("PUT", "/api/apps/blog", Some(body)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }
    // The slug and the volume are not settings.
    let mut extra = settings_body();
    extra["slug"] = json!("renamed");
    let r = h.call("PUT", "/api/apps/blog", Some(extra)).await;
    assert!(r.status.is_client_error());
    let r = h.call("PUT", "/api/apps/none", Some(settings_body())).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let r = h.call("GET", "/api/apps/blog", None).await;
    assert_eq!(r.body["internal_port"], 9000);
    h.advance(10 * 60);
    let r = h.call("PUT", "/api/apps/blog", Some(settings_body())).await;
    assert_eq!(r.body["error"], "step_up_required");
}

#[tokio::test]
async fn domains_can_be_changed_and_stay_unique() {
    let mut h = two_apps().await;
    let uri = "/api/apps/blog/domains";
    for (domains, status) in [
        (json!([]), StatusCode::BAD_REQUEST),
        (json!(["*.example.com"]), StatusCode::BAD_REQUEST),
        (json!(["not a host"]), StatusCode::BAD_REQUEST),
        (
            json!(["new.example.com", "other.example.com"]),
            StatusCode::CONFLICT,
        ),
    ] {
        let r = h.call("PUT", uri, Some(json!({"domains": domains}))).await;
        assert_eq!(r.status, status, "{:?}", r.body);
    }
    let r = h.call("GET", "/api/apps/blog", None).await;
    assert_eq!(r.body["domains"], json!(["blog.example.com"]));
    assert_eq!(r.body["jobs"], json!([]));

    let body = json!({"domains": ["WWW.example.com", "new.example.com"]});
    let r = h.call("PUT", uri, Some(body.clone())).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    assert_eq!(r.body["kind"], "apply_route");
    let r = h.call("GET", "/api/apps/blog", None).await;
    assert_eq!(
        r.body["domains"],
        json!(["new.example.com", "www.example.com"])
    );
    h.advance(10 * 60);
    let r = h.call("PUT", uri, Some(body)).await;
    assert_eq!(r.body["error"], "step_up_required");
}

#[tokio::test]
async fn web_protection_is_on_and_can_be_changed() {
    let mut h = two_apps().await;
    let uri = "/api/apps/blog/web-protection";
    let r = h.call("GET", "/api/apps/blog", None).await;
    let default = json!({"enabled": true, "allow_from": []});
    assert_eq!(r.body["web_protection"], default);
    for bad in [json!(["example.com"]), json!(vec!["203.0.113.7"; 33])] {
        let body = json!({"enabled": true, "allow_from": bad});
        let r = h.call("PUT", uri, Some(body)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }
    let from = json!([" 203.0.113.9/24", "203.0.113.0/24", "2001:DB8::1"]);
    let body = json!({"enabled": false, "allow_from": from});
    let r = h.call("PUT", uri, Some(body.clone())).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    assert_eq!(r.body["kind"], "apply_route");
    let r = h.call("GET", "/api/apps/blog", None).await;
    assert_eq!(
        r.body["web_protection"],
        json!({"enabled": false, "allow_from": ["203.0.113.0/24", "2001:db8::1"]})
    );
    // The other app keeps its own.
    let r = h.call("GET", "/api/apps/other", None).await;
    assert_eq!(r.body["web_protection"], default, "{:?}", r.body);
    let uri_missing = "/api/apps/nope/web-protection";
    let r = h.call("PUT", uri_missing, Some(body.clone())).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    h.advance(10 * 60);
    let r = h.call("PUT", uri, Some(body)).await;
    assert_eq!(r.body["error"], "step_up_required");
}

#[tokio::test]
async fn only_a_replaced_version_can_be_rolled_back_to() {
    let mut h = two_apps().await;
    let place = kh_store::apps::Placement {
        image: "ghcr.io/acme/blog@sha256:a",
        digest: "sha256:a",
        container_port: 8080,
    };
    let ids: Vec<i64> = (0..2)
        .map(|_| {
            let id = h.store.create_deployment("blog", h.now()).unwrap();
            h.store.assign_port(id, &place, &(20000..=20009)).unwrap();
            h.store.promote_deployment("blog", id, h.now()).unwrap();
            id
        })
        .collect();
    let failed = h.store.create_deployment("blog", h.now()).unwrap();
    h.store.fail_deployment(failed, "no", h.now()).unwrap();

    let r = h.call("GET", "/api/apps/blog", None).await;
    let can: Vec<_> = r.body["deployments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["can_roll_back"].as_bool().unwrap())
        .collect();
    assert_eq!(can, [false, false, true]);

    let uri = |app: &str, id: i64| format!("/api/apps/{app}/deployments/{id}/rollback");
    for (app, id, status) in [
        ("blog", ids[1], StatusCode::CONFLICT),
        ("blog", failed, StatusCode::CONFLICT),
        ("other", ids[0], StatusCode::NOT_FOUND),
        ("blog", 999, StatusCode::NOT_FOUND),
        ("blog", ids[0], StatusCode::ACCEPTED),
    ] {
        let r = h.call("POST", &uri(app, id), None).await;
        assert_eq!(r.status, status, "{app} {id}: {:?}", r.body);
    }
    let r = h.call("GET", "/api/apps/blog", None).await;
    assert_eq!(r.body["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["jobs"][0]["kind"], "rollback");
    h.advance(10 * 60);
    let r = h.call("POST", &uri("blog", ids[0]), None).await;
    assert_eq!(r.body["error"], "step_up_required");
}

#[tokio::test]
async fn runtime_logs_come_from_the_live_deployment() {
    let mut h = two_apps().await;
    let r = h.call("GET", "/api/apps/blog/logs", None).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "nothing is live");
    go_live(&h, "blog");
    let r = h.call("GET", "/api/apps/blog/logs", None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["deployment"], 1);
    assert_eq!(r.body["truncated"], true);
    assert_eq!(r.body["lines"][0]["text"], "blog asked for 200");
    assert_eq!(r.body["lines"][0]["stderr"], true);
    for (query, status) in [
        ("?lines=500", StatusCode::OK),
        ("?lines=0", StatusCode::BAD_REQUEST),
        ("?lines=501", StatusCode::BAD_REQUEST),
        ("?lines=x", StatusCode::BAD_REQUEST),
    ] {
        let r = h
            .call("GET", &format!("/api/apps/blog/logs{query}"), None)
            .await;
        assert_eq!(r.status, status, "{query}");
    }
    go_live(&h, "blog");
    let r = h.call("GET", "/api/apps/blog/logs", None).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.body["message"], "the container is gone");
    h.cookie = None;
    let r = h.call("GET", "/api/apps/blog/logs", None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

fn go_live(h: &Harness, app: &str) {
    let place = kh_store::apps::Placement {
        image: "ghcr.io/acme/blog@sha256:a",
        digest: "sha256:a",
        container_port: 8080,
    };
    let id = h.store.create_deployment(app, h.now()).unwrap();
    h.store.assign_port(id, &place, &(20000..=20009)).unwrap();
    h.store.promote_deployment(app, id, h.now()).unwrap();
}

#[tokio::test]
async fn stop_start_and_restart_are_queued_for_a_live_app() {
    let mut h = two_apps().await;
    go_live(&h, "blog");
    for action in ["stop", "start", "restart"] {
        let r = h
            .call("POST", &format!("/api/apps/blog/{action}"), None)
            .await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
        assert_eq!(r.body["kind"], action);
        let r = h
            .call("POST", &format!("/api/apps/other/{action}"), None)
            .await;
        assert_eq!(r.status, StatusCode::CONFLICT);
        let r = h
            .call("POST", &format!("/api/apps/none/{action}"), None)
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }
    h.store.set_app_stopped("blog", true, h.now()).unwrap();
    let r = h.call("GET", "/api/apps/blog", None).await;
    assert_eq!(r.body["stopped"], true);
    let r = h.call("GET", "/api/overview", None).await;
    assert_eq!(r.body["apps"][0]["stopped"], true);
    assert_eq!(r.body["apps"][1]["stopped"], false);
    h.advance(10 * 60);
    for action in ["stop", "start", "restart"] {
        let r = h
            .call("POST", &format!("/api/apps/blog/{action}"), None)
            .await;
        assert_eq!(r.body["error"], "step_up_required");
    }
}
