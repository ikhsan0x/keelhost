//! Which endpoints an API token may use (ADR-0034), and the [`Caller`]
//! that answers for both a browser session and a token.
//!
//! [`OPEN`] is the whole list. An endpoint that is not in it refuses every
//! token, whatever its handler takes, so a new endpoint starts out closed.
//! `tests/api/tokens.rs` tries each endpoint with each right, and
//! the OpenAPI document and `docs/runbooks/api.md` are made from this list.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use axum::extract::{FromRequestParts, MatchedPath, RawPathParams};
use axum::http::header::{AUTHORIZATION, HeaderMap};
use axum::http::{Method, request::Parts};
use kh_core::RiskLevel;
use kh_policy::token::{Target, TokenDenied, TokenGrant, TokenRight, token_may};
use kh_secrets::token::{API_TOKEN_PREFIX, hash_token};
use kh_store::api_tokens::ApiTokenRow;

use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

/// What a token has to be for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// The app in the path, as `{slug}`.
    App,
    /// Every app: the endpoint is about the server, or about something the
    /// apps share, such as the owner's DNS zone.
    Server,
    /// Anything: the handler leaves out apps the token is not for.
    Listed,
}

/// Endpoints of one right and reach, as `METHOD path`.
pub(crate) struct Opening {
    /// `None`: every token may use them.
    pub(crate) right: Option<TokenRight>,
    pub(crate) reach: Reach,
    pub(crate) endpoints: &'static [&'static str],
}

const fn open(right: TokenRight, reach: Reach, endpoints: &'static [&'static str]) -> Opening {
    Opening {
        right: Some(right),
        reach,
        endpoints,
    }
}

/// Every endpoint that is open to tokens.
///
/// Left out on purpose: the account and the tokens themselves, whatever is
/// of high risk in the panel (deleting, restoring, the firewall, stored
/// credentials), settings of the server, the audit log, and the assistant.
pub(crate) const OPEN: &[Opening] = &[
    Opening {
        right: None,
        reach: Reach::Listed,
        endpoints: &[
            "GET /api/token",
            "GET /api/openapi.json",
            // Whoever may start a job may ask how it went.
            "GET /api/jobs/{id}",
        ],
    },
    open(
        TokenRight::Read,
        Reach::Listed,
        &[
            "GET /api/apps",
            "GET /api/overview",
            "GET /api/alerts",
            "GET /api/jobs",
            "GET /api/volumes",
        ],
    ),
    open(
        TokenRight::Read,
        Reach::App,
        &[
            "GET /api/apps/{slug}",
            "GET /api/apps/{slug}/schedules",
            "GET /api/apps/{slug}/schedules/{id}/runs",
            "GET /api/metrics/apps/{slug}",
        ],
    ),
    open(
        TokenRight::Read,
        Reach::Server,
        &[
            "GET /api/metrics/host",
            "GET /api/images",
            "GET /api/backups",
            "GET /api/backups/snapshots",
            "GET /api/backups/volumes",
            "GET /api/settings",
        ],
    ),
    open(
        TokenRight::Logs,
        Reach::App,
        &[
            "GET /api/apps/{slug}/logs",
            "GET /api/apps/{slug}/deployments/{id}/build-log",
            "GET /api/apps/{slug}/schedules/{id}/runs/{run}",
        ],
    ),
    open(
        TokenRight::Deploy,
        Reach::App,
        &[
            "POST /api/apps/{slug}/deploy",
            "POST /api/apps/{slug}/deployments/{id}/rollback",
        ],
    ),
    open(
        TokenRight::Operate,
        Reach::App,
        &[
            "POST /api/apps/{slug}/stop",
            "POST /api/apps/{slug}/start",
            "POST /api/apps/{slug}/restart",
            "POST /api/apps/{slug}/schedules/{id}/run",
        ],
    ),
    open(
        TokenRight::Operate,
        Reach::Server,
        &["POST /api/backups/run"],
    ),
    open(
        TokenRight::Configure,
        Reach::App,
        &[
            "PUT /api/apps/{slug}",
            "PUT /api/apps/{slug}/web-protection",
            "PUT /api/apps/{slug}/env/{name}",
            "DELETE /api/apps/{slug}/env/{name}",
            "PUT /api/apps/{slug}/git-access",
            "DELETE /api/apps/{slug}/git-access",
            "PUT /api/apps/{slug}/auto-deploy",
            "PUT /api/apps/{slug}/volume",
            "DELETE /api/apps/{slug}/volume",
            "POST /api/apps/{slug}/volume/grow",
            "PUT /api/apps/{slug}/database",
            "POST /api/apps/{slug}/database/grow",
            "PUT /api/apps/{slug}/cache",
            "POST /api/apps/{slug}/schedules",
            "PUT /api/apps/{slug}/schedules/{id}",
            "DELETE /api/apps/{slug}/schedules/{id}",
        ],
    ),
    // A domain can be any name in the owner's DNS zone, so it is not a
    // matter of one app.
    open(
        TokenRight::Configure,
        Reach::Server,
        &[
            "POST /api/apps",
            "POST /api/templates/wordpress",
            "PUT /api/apps/{slug}/domains",
        ],
    ),
    open(
        TokenRight::Data,
        Reach::App,
        &[
            "GET /api/apps/{slug}/files",
            "GET /api/apps/{slug}/files/content",
            "PUT /api/apps/{slug}/files/content",
            "GET /api/apps/{slug}/files/text",
            "PUT /api/apps/{slug}/files/text",
            "POST /api/apps/{slug}/files/folder",
            "POST /api/apps/{slug}/files/rename",
            "DELETE /api/apps/{slug}/files",
            "POST /api/apps/{slug}/database/dump",
            "GET /api/apps/{slug}/database/dump",
        ],
    ),
];

/// Finds an endpoint in [`OPEN`]. `path` is the route's pattern.
pub(crate) fn opening(method: &str, path: &str) -> Option<&'static Opening> {
    let method = if method == "HEAD" { "GET" } else { method };
    OPEN.iter().find(|o| {
        o.endpoints
            .iter()
            .any(|e| e.split_once(' ') == Some((method, path)))
    })
}

/// The API token of a request. Any other `Authorization` header, such as
/// one an access proxy in front of the panel adds, is not ours to judge.
pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && token.starts_with(API_TOKEN_PREFIX)).then_some(token)
}

/// `last_used_at` is only rewritten when it is older than this.
const TOUCH_EVERY: i64 = 60;

/// Requests of one token in one minute.
const READS_PER_MINUTE: u32 = 240;
const CHANGES_PER_MINUTE: u32 = 60;

#[derive(Debug, Default, Clone, Copy)]
struct Window {
    minute: i64,
    reads: u32,
    changes: u32,
}

/// Counts requests per token, so a script in a loop cannot keep a small
/// server busy or fill the job queue. In memory: a restart forgives.
#[derive(Debug, Default)]
pub(crate) struct RateLimit(Mutex<HashMap<String, Window>>);

impl RateLimit {
    /// Counts one request, or says how many seconds to wait.
    fn take(&self, token: &str, change: bool, now: i64) -> Result<(), i64> {
        let minute = now.div_euclid(60);
        let mut windows = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // Only tokens that exist get here, so this stays small.
        windows.retain(|_, w| w.minute == minute);
        let w = windows.entry(token.to_owned()).or_default();
        w.minute = minute;
        let (used, most) = if change {
            (&mut w.changes, CHANGES_PER_MINUTE)
        } else {
            (&mut w.reads, READS_PER_MINUTE)
        };
        if *used >= most {
            return Err(60 - now.rem_euclid(60));
        }
        *used += 1;
        Ok(())
    }
}

/// Marks a request that the MCP endpoint makes for a client (ADR-0036). It
/// travels as an extension, which nothing that arrives from outside has.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OverMcp;

/// A token that was found, is not expired and keeps to its rate limit.
#[derive(Debug, Clone)]
pub(crate) struct TokenAuth {
    pub(crate) row: ApiTokenRow,
    pub(crate) grant: TokenGrant,
}

impl TokenAuth {
    /// Name and id in the audit log. A user name has no `:`, so it cannot
    /// be mistaken for one; the id tells two tokens apart that had the same
    /// name one after the other.
    fn actor(&self) -> String {
        format!("token:{} ({})", self.row.name, self.row.public_id)
    }

    /// The same for what an AI did with the token.
    pub(crate) fn mcp_actor(&self) -> String {
        format!("{} over MCP", self.actor())
    }
}

/// Recognises a token by itself, whatever header it came in. The caller
/// still has to check [`TokenAuth::grant`]. `change` picks the rate limit.
pub(crate) fn authenticate(
    state: &AppState,
    presented: &str,
    change: bool,
) -> ApiResult<TokenAuth> {
    let now = state.now();
    let row = state
        .store
        .api_token(&hash_token(presented))?
        .filter(|t| t.expires_at > now)
        .ok_or(ApiError::BadToken)?;
    state
        .rate
        .take(&row.public_id, change, now)
        .map_err(ApiError::TooManyRequests)?;
    if row.last_used_at.is_none_or(|t| now - t >= TOUCH_EVERY) {
        state.store.touch_api_token(&row.public_id, now)?;
    }
    let grant = TokenGrant {
        // A right this version does not know gives nothing.
        rights: row
            .rights
            .iter()
            .filter_map(|r| TokenRight::parse(r))
            .collect(),
        apps: row.apps.as_ref().map(|a| a.iter().cloned().collect()),
    };
    Ok(TokenAuth { row, grant })
}

#[derive(Debug, Clone)]
pub(crate) enum Who {
    /// Someone signed in to the panel.
    Session(Authed),
    /// A script. Its right and app are checked already.
    Token(TokenAuth),
}

/// Whoever makes a request to an endpoint that tokens may use too. Handlers
/// that take [`Authed`] instead only ever answer a browser session.
#[derive(Debug, Clone)]
pub(crate) struct Caller {
    who: Who,
    actor: String,
}

impl Caller {
    /// For the audit log.
    pub(crate) fn actor(&self) -> &str {
        &self.actor
    }

    pub(crate) fn who(&self) -> &Who {
        &self.who
    }

    /// Applies kh-policy's rule for a risk level: a session needs a fresh
    /// second factor from Medium on, a token is refused from High on.
    pub(crate) fn require(&self, risk: RiskLevel, now: i64) -> ApiResult<()> {
        match &self.who {
            Who::Session(auth) => auth.require(risk, now),
            Who::Token(_) => Ok(token_may(risk)?),
        }
    }

    /// The only apps this caller may see; `None` for all of them. Handlers
    /// of [`Reach::Listed`] must leave out the others.
    pub(crate) fn only_apps(&self) -> Option<&BTreeSet<String>> {
        match &self.who {
            Who::Session(_) => None,
            Who::Token(t) => t.grant.apps.as_ref(),
        }
    }

    /// Whether something that belongs to `app`, or to no app, may be shown.
    pub(crate) fn sees(&self, app: Option<&str>) -> bool {
        self.only_apps()
            .is_none_or(|apps| app.is_some_and(|a| apps.contains(a)))
    }
}

/// Checks a token against the endpoint it was sent to.
async fn admit(parts: &mut Parts, state: &AppState, presented: &str) -> ApiResult<TokenAuth> {
    let change = !matches!(parts.method, Method::GET | Method::HEAD);
    let token = authenticate(state, presented, change)?;
    let opening = parts
        .extensions
        .get::<MatchedPath>()
        .and_then(|p| opening(parts.method.as_str(), p.as_str()))
        .ok_or(TokenDenied::NotForTokens)?;
    let params = match opening.reach {
        Reach::App => RawPathParams::from_request_parts(parts, state).await.ok(),
        Reach::Server | Reach::Listed => None,
    };
    let target = match opening.reach {
        Reach::Server => Target::Server,
        Reach::Listed => Target::Listed,
        Reach::App => params
            .as_ref()
            .and_then(|p| p.iter().find(|(name, _)| *name == "slug"))
            .map(|(_, app)| Target::App(app))
            .ok_or(TokenDenied::NotForTokens)?,
    };
    token.grant.check(opening.right, target)?;
    Ok(token)
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> ApiResult<Self> {
        // A request with a token is judged by the token alone: a cookie next
        // to it never adds rights.
        if let Some(presented) = bearer(&parts.headers).map(str::to_owned) {
            let token = admit(parts, state, &presented).await?;
            let over_mcp = parts.extensions.get::<OverMcp>().is_some();
            return Ok(Self {
                actor: match over_mcp {
                    true => token.mcp_actor(),
                    false => token.actor(),
                },
                who: Who::Token(token),
            });
        }
        let auth = Authed::from_request_parts(parts, state).await?;
        Ok(Self {
            actor: auth.username.clone(),
            who: Who::Session(auth),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn no_endpoint_is_listed_twice() {
        let mut seen = BTreeSet::new();
        for o in OPEN {
            for e in o.endpoints {
                assert!(seen.insert(*e), "{e}");
                let (method, path) = e.split_once(' ').unwrap();
                assert!(opening(method, path).is_some());
                assert_eq!(
                    o.reach == Reach::App,
                    path.contains("{slug}") && o.reach != Reach::Server,
                    "{e}"
                );
            }
        }
        assert!(opening("DELETE", "/api/apps/{slug}").is_none());
        assert!(opening("HEAD", "/api/apps").is_some());
    }

    #[test]
    fn only_our_own_tokens_are_read() {
        let of = |value: &'static str| {
            let mut h = HeaderMap::new();
            h.insert(AUTHORIZATION, HeaderValue::from_static(value));
            bearer(&h).map(str::to_owned)
        };
        assert_eq!(of("Bearer keelhost_abc"), Some("keelhost_abc".into()));
        assert_eq!(of("bearer  keelhost_abc "), Some("keelhost_abc".into()));
        assert_eq!(of("Basic keelhost_abc"), None);
        assert_eq!(of("Bearer eyJhbGciOi"), None, "an access proxy's own");
        assert_eq!(of("keelhost_abc"), None);
        assert_eq!(bearer(&HeaderMap::new()), None);
    }

    #[test]
    fn each_token_has_its_own_minute() {
        let limit = RateLimit::default();
        for _ in 0..CHANGES_PER_MINUTE {
            assert_eq!(limit.take("a", true, 125), Ok(()));
        }
        assert_eq!(limit.take("a", true, 125), Err(55));
        assert_eq!(limit.take("a", false, 125), Ok(()), "reads count apart");
        assert_eq!(limit.take("b", true, 125), Ok(()));
        assert_eq!(limit.take("a", true, 180), Ok(()), "a new minute");
        assert_eq!(limit.0.lock().unwrap().len(), 1, "old ones are dropped");
    }
}
