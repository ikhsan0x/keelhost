//! Webhooks: a Git host reports a push, and the app's branch is looked at
//! right away (ADR-0035).
//!
//! A report is only a reason to look. Which commit is deployed is asked of
//! the Git host itself, with the checks of ADR-0018, so a report that was
//! recorded and sent again, or that says something untrue, deploys nothing.

use std::time::Duration;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use data_encoding::HEXLOWER;
use kh_core::{RiskLevel, Source};
use kh_deploy::settings as keys;
use kh_protocol::SetPublicApi;
use kh_secrets::HookSecret;
use kh_store::push_webhooks::{self, PushWebhookRow};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::apps::load;
use crate::error::ErrorBody;
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

/// Git hosts send their body at once; only someone who holds a slot on
/// purpose needs longer.
const BODY_TIME: Duration = Duration::from_secs(10);
/// How exact `last_ok_at` and `last_refused_at` are, so a flood of requests
/// is not a flood of writes.
const TOUCH_EVERY: i64 = 60;

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PushWebhookView {
    /// Null while there is no public address.
    pub(crate) url: Option<String>,
    pub(crate) created_at: i64,
    /// When the Git host last sent something with the right secret, to the
    /// minute.
    pub(crate) last_ok_at: Option<i64>,
    /// When something with a wrong secret, or none, last came.
    pub(crate) last_refused_at: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct PushWebhookCreated {
    pub(crate) url: String,
    /// For the secret field at the Git host. Shown once.
    pub(crate) secret: String,
}

impl std::fmt::Debug for PushWebhookCreated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PushWebhookCreated({})", self.url)
    }
}

fn address(host: &str, id: &str) -> String {
    format!("https://{host}/hooks/{id}")
}

pub(crate) fn webhook_view(state: &AppState, app: &str) -> ApiResult<Option<PushWebhookView>> {
    let Some(hook) = state.store.push_webhook(app)? else {
        return Ok(None);
    };
    let host = state.store.setting(keys::PUBLIC_API_HOST)?;
    Ok(Some(PushWebhookView {
        url: host.map(|h| address(&h, &hook.public_id)),
        created_at: hook.created_at,
        last_ok_at: hook.last_ok_at,
        last_refused_at: hook.last_refused_at,
    }))
}

/// Makes a webhook for the app, in place of an earlier one. It does
/// something only while automatic deploys are on.
#[utoipa::path(post, path = "/api/apps/{slug}/push-webhook", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 201, body = PushWebhookCreated, description = "The secret is shown only in this answer"),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The app does not come from Git, or there is no public address")))]
pub(crate) async fn create_push_webhook(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
) -> ApiResult<(StatusCode, Json<PushWebhookCreated>)> {
    let now = state.now();
    auth.require(RiskLevel::Medium, now)?;
    let row = load(&state, &raw)?;
    if branch_of(&row.source_json).is_none() {
        return Err(ApiError::Conflict(
            "only an app from a Git repository can have a webhook for pushes".into(),
        ));
    }
    let host = state
        .store
        .setting(keys::PUBLIC_API_HOST)?
        .ok_or_else(|| ApiError::Conflict("set the public address in Settings first".into()))?;
    let mut id = [0u8; 16];
    kh_secrets::random_bytes(&mut id)?;
    let id = HEXLOWER.encode(&id);
    let secret = HookSecret::generate()?;
    let sealed = state.key.seal(
        &push_webhooks::scope(&row.slug),
        push_webhooks::SECRET,
        secret.expose().as_bytes(),
    )?;
    state.store.put_push_webhook(&row.slug, &id, &sealed, now)?;
    state.audit(&auth.username, "app.push_webhook.set", &row.slug, "")?;
    Ok((
        StatusCode::CREATED,
        Json(PushWebhookCreated {
            url: address(&host, &id),
            secret: secret.expose().to_owned(),
        }),
    ))
}

/// Ends the app's webhook. New commits are still found every 5 minutes.
#[utoipa::path(delete, path = "/api/apps/{slug}/push-webhook", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 204, description = "It stops working at once"),
        (status = 404, body = ErrorBody, description = "No such app, or it has no webhook")))]
pub(crate) async fn delete_push_webhook(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
) -> ApiResult<StatusCode> {
    let row = load(&state, &raw)?;
    if !state.store.delete_push_webhook(&row.slug)? {
        return Err(ApiError::NotFound);
    }
    state.audit(&auth.username, "app.push_webhook.delete", &row.slug, "")?;
    Ok(StatusCode::NO_CONTENT)
}

/// The branch an app follows, if it comes from Git.
fn branch_of(source_json: &str) -> Option<String> {
    let source: Source = serde_json::from_str(source_json).ok()?;
    source.repository().map(|(_, branch)| branch.to_owned())
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

/// Whether the sender knows the secret, in any of the ways Git hosts show
/// it. One is enough: each needs the secret.
fn proven(secret: &HookSecret, headers: &HeaderMap, body: &[u8]) -> bool {
    let get = |name| header(headers, name);
    // GitHub, Gitea and Forgejo; Bitbucket without the `-256`. GitHub's own
    // header without it is SHA-1 and begins with `sha1=`.
    let prefixed = ["x-hub-signature-256", "x-hub-signature"]
        .into_iter()
        .filter_map(|name| get(name)?.strip_prefix("sha256="));
    let bare = ["x-forgejo-signature", "x-gitea-signature"]
        .into_iter()
        .filter_map(get);
    if prefixed.chain(bare).any(|s| secret.signed_body(body, s)) {
        return true;
    }
    // GitLab: a signing token, or the older secret token.
    let message = (
        get("webhook-id"),
        get("webhook-timestamp"),
        get("webhook-signature"),
    );
    if let (Some(id), Some(time), Some(signatures)) = message
        && secret.signed_message(id, time, body, signatures)
    {
        return true;
    }
    get("x-gitlab-token").is_some_and(|t| secret.is(t))
}

/// The few fields of a report that are read.
#[derive(Debug, Default, Deserialize)]
struct Report {
    /// `refs/heads/main`: GitHub, GitLab, Gitea and Forgejo.
    #[serde(default, rename = "ref")]
    pushed: Option<String>,
    /// Bitbucket.
    #[serde(default)]
    push: Option<Changes>,
}

#[derive(Debug, Deserialize)]
struct Changes {
    #[serde(default)]
    changes: Vec<Change>,
}

#[derive(Debug, Deserialize)]
struct Change {
    /// Null for a branch that was deleted.
    new: Option<Target>,
}

#[derive(Debug, Deserialize)]
struct Target {
    name: String,
}

/// Whether a report from a proven sender can be about `branch`; if not, why.
/// This only spares questions to the Git host: when in doubt, look.
fn concerns(headers: &HeaderMap, body: &[u8], branch: &str) -> Result<(), &'static str> {
    const EVENTS: [(&str, &str); 5] = [
        // Gitea and Forgejo send GitHub's header as well.
        ("x-github-event", "push"),
        ("x-forgejo-event", "push"),
        ("x-gitea-event", "push"),
        ("x-gitlab-event", "Push Hook"),
        ("x-event-key", "repo:push"),
    ];
    let event = EVENTS
        .iter()
        .find_map(|(name, push)| Some(header(headers, name)? == *push));
    if event == Some(false) {
        return Err("only pushes are of interest");
    }
    let report: Report = serde_json::from_slice(body).unwrap_or_default();
    let other = match (&report.pushed, &report.push) {
        (Some(name), _) => name.strip_prefix("refs/heads/") != Some(branch),
        (None, Some(push)) => {
            let mut new = push.changes.iter().filter_map(|c| c.new.as_ref());
            !new.any(|t| t.name == branch)
        }
        (None, None) => false,
    };
    if other {
        return Err("the app follows another branch");
    }
    Ok(())
}

async fn read(body: Body) -> ApiResult<Bytes> {
    let body = axum::body::to_bytes(body, SetPublicApi::MAX_BODY);
    match tokio::time::timeout(BODY_TIME, body).await {
        Ok(Ok(body)) => Ok(body),
        _ => Err(ApiError::bad(
            "the body is larger than 2 MiB or did not arrive in time",
        )),
    }
}

fn open_secret(state: &AppState, app: &str) -> ApiResult<HookSecret> {
    let scope = push_webhooks::scope(app);
    let sealed = state
        .store
        .secret(&scope, push_webhooks::SECRET)?
        .ok_or(ApiError::NotFound)?;
    let text = state.key.open(&scope, push_webhooks::SECRET, &sealed)?;
    let text = std::str::from_utf8(&text)
        .map_err(|_| ApiError::Internal("a webhook secret is not text".into()))?;
    Ok(HookSecret::from_text(text))
}

/// Notes the request for the owner, at most once a minute.
fn note(state: &AppState, hook: &PushWebhookRow, ok: bool, now: i64) -> ApiResult<()> {
    let last = if ok {
        hook.last_ok_at
    } else {
        hook.last_refused_at
    };
    if last.is_none_or(|t| now - t >= TOUCH_EVERY) {
        state.store.touch_push_webhook(&hook.public_id, ok, now)?;
    }
    Ok(())
}

/// The answer to a sender that proved itself. Always a success: GitLab
/// stops calling a webhook that refuses often.
#[derive(Debug, Serialize)]
pub(crate) struct Received {
    /// `accepted` or `ignored`.
    result: &'static str,
    message: &'static str,
}

/// `POST /hooks/{id}`, only on the public address. Not in the OpenAPI
/// document, because Git hosts decide what they send here.
pub(crate) async fn receive(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<(StatusCode, Json<Received>)> {
    // Without a known address nothing more is read or computed.
    let hook = state
        .store
        .push_webhook_by_id(&id)?
        .ok_or(ApiError::NotFound)?;
    let body = read(body).await?;
    let ok = proven(&open_secret(&state, &hook.app)?, &headers, &body);
    note(&state, &hook, ok, state.now())?;
    if !ok {
        return Err(ApiError::Forbidden(
            "the request does not prove that it knows the webhook's secret",
        ));
    }
    let app = state.store.app(&hook.app)?.ok_or(ApiError::NotFound)?;
    let useful = match branch_of(&app.source_json) {
        None => Err("the app does not come from Git"),
        Some(_) if !state.store.auto_deploy(&hook.app)?.enabled => {
            Err("automatic deploys are off for this app")
        }
        Some(branch) => concerns(&headers, &body, &branch),
    };
    Ok(match useful {
        Ok(()) => {
            state.pushes.report(&hook.app);
            let message = "looking for new commits";
            (
                StatusCode::ACCEPTED,
                Json(Received {
                    result: "accepted",
                    message,
                }),
            )
        }
        Err(message) => (
            StatusCode::OK,
            Json(Received {
                result: "ignored",
                message,
            }),
        ),
    })
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(list: &[(&'static str, &str)]) -> HeaderMap {
        list.iter()
            .map(|(name, value)| {
                let name = axum::http::HeaderName::from_static(name);
                (name, HeaderValue::from_str(value).unwrap())
            })
            .collect()
    }

    #[test]
    fn each_git_host_can_prove_itself() {
        let secret = HookSecret::from_text("It's a Secret to Everybody");
        let body = b"Hello, World!";
        let hex = "757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        let with = format!("sha256={hex}");
        for (name, value) in [
            ("x-hub-signature-256", with.as_str()),
            ("x-hub-signature", &with),
            ("x-gitea-signature", hex),
            ("x-forgejo-signature", hex),
            ("x-gitlab-token", secret.expose()),
        ] {
            assert!(proven(&secret, &headers(&[(name, value)]), body), "{name}");
            let other = HookSecret::from_text("another");
            assert!(!proven(&other, &headers(&[(name, value)]), body), "{name}");
        }
        for wrong in [
            vec![],
            vec![("x-hub-signature-256", hex)],
            vec![("x-hub-signature-256", "sha256=")],
            vec![(
                "x-hub-signature",
                "sha1=0d3f3ca1c3f0ab4ccb5e4c4ca0e5d5d8cc8f6a4b",
            )],
            vec![("x-gitea-signature", "")],
            vec![("x-gitlab-token", "")],
            vec![("authorization", secret.expose())],
        ] {
            assert!(!proven(&secret, &headers(&wrong), body), "{wrong:?}");
        }
        // GitHub sends both of its headers; the SHA-1 one is not looked at.
        let both = [
            ("x-hub-signature", "sha1=00"),
            ("x-hub-signature-256", &with),
        ];
        assert!(proven(&secret, &headers(&both), body));
        // GitLab with a signing token.
        let secret = HookSecret::from_text("whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw");
        let signed = headers(&[
            ("webhook-id", "msg_p5jXN8AQM9LWM0D4loKWxJek"),
            ("webhook-timestamp", "1614265330"),
            (
                "webhook-signature",
                "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=",
            ),
        ]);
        assert!(proven(&secret, &signed, br#"{"test": 2432232314}"#));
        assert!(!proven(&secret, &signed, b"{}"));
    }

    #[test]
    fn only_pushes_to_the_app_s_branch_are_looked_at() {
        let main = br#"{"ref":"refs/heads/main","commits":[{"id":"abc"}]}"#.as_slice();
        for event in [
            ("x-github-event", "push"),
            ("x-gitlab-event", "Push Hook"),
            ("x-forgejo-event", "push"),
        ] {
            assert_eq!(concerns(&headers(&[event]), main, "main"), Ok(()));
            assert!(concerns(&headers(&[event]), main, "dev").is_err());
        }
        let push = headers(&[("x-github-event", "push")]);
        for (body, branch, wanted) in [
            (r#"{"ref":"refs/heads/feat/main"}"#, "main", false),
            (r#"{"ref":"refs/heads/feat/main"}"#, "feat/main", true),
            (r#"{"ref":"refs/tags/main"}"#, "main", false),
            // What cannot be read is a reason to look.
            ("payload=%7B%22ref%22%3A%22x%22%7D", "main", true),
            ("", "main", true),
            (r#"{"ref":["main"]}"#, "main", true),
        ] {
            let got = concerns(&push, body.as_bytes(), branch);
            assert_eq!(got.is_ok(), wanted, "{body}");
        }
        let bitbucket = headers(&[("x-event-key", "repo:push")]);
        let body =
            br#"{"push":{"changes":[{"new":null},{"new":{"type":"branch","name":"main"}}]}}"#;
        assert_eq!(concerns(&bitbucket, body, "main"), Ok(()));
        assert!(concerns(&bitbucket, body, "dev").is_err());
        for other in [
            ("x-github-event", "ping"),
            ("x-github-event", "issues"),
            ("x-gitlab-event", "Tag Push Hook"),
            ("x-event-key", "pullrequest:created"),
        ] {
            assert!(concerns(&headers(&[other]), main, "main").is_err());
        }
        // A sender without an event header, such as a script that signs.
        assert_eq!(concerns(&headers(&[]), b"{}", "main"), Ok(()));
    }
}
