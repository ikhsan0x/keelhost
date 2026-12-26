//! The LLM provider's settings (ADR-0004). The key is sealed under a name
//! that holds the provider's host, so it opens for that host only: another
//! address never gets the old key.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use kh_ai::provider::{parse_base_url, resolve_public};
use kh_ai::{ChatModel, OpenAiCompatible, ProviderConfig, ProviderError, Toolbox};
use kh_core::RiskLevel;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use zeroize::Zeroizing;

use super::toolbox::ServerTools;
use super::{AssistantView, view};
use crate::error::ErrorBody;
use crate::session::Authed;
use crate::{ApiError, ApiResult, AppState};

const SETTING: &str = "ai.provider";
const SCOPE: &str = "ai";
const DAILY_TOKENS: std::ops::RangeInclusive<u64> = 10_000..=100_000_000;
/// More than a test needs, for models that reason first.
const TEST_TOKENS: u32 = 1000;

/// As stored in `settings`; the key is in `secrets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ProviderSettings {
    pub(super) base_url: String,
    pub(super) model: String,
    pub(super) share_logs: bool,
    pub(super) daily_tokens: u64,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ProviderView {
    pub(crate) base_url: String,
    pub(crate) model: String,
    /// App and build log lines may be sent to the provider.
    pub(crate) share_logs: bool,
    pub(crate) daily_tokens: u64,
}

impl From<ProviderSettings> for ProviderView {
    fn from(s: ProviderSettings) -> Self {
        Self {
            base_url: s.base_url,
            model: s.model,
            share_logs: s.share_logs,
            daily_tokens: s.daily_tokens,
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProviderBody {
    /// Address of an OpenAI-compatible API, with its version, e.g.
    /// `https://api.example.com/v1`. Must be public and use HTTPS.
    pub(crate) base_url: String,
    pub(crate) model: String,
    /// Never returned. Leave it out to keep the one stored for this host.
    #[serde(default)]
    pub(crate) api_key: Option<String>,
    /// Lets the AI read app and build logs. Secrets Keelhost knows are
    /// removed first, but logs can hold other private data.
    pub(crate) share_logs: bool,
    /// Tokens per day (UTC), 10000 to 100000000.
    pub(crate) daily_tokens: u64,
}

impl std::fmt::Debug for ProviderBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProviderBody(..)")
    }
}

pub(super) fn load(state: &AppState) -> ApiResult<Option<ProviderSettings>> {
    state
        .store
        .setting(SETTING)?
        .map(|json| serde_json::from_str(&json))
        .transpose()
        .map_err(|e| ApiError::Internal(format!("stored AI provider: {e}")))
}

/// The provider, if the AI is on and set up.
pub(super) fn ready(state: &AppState) -> ApiResult<ProviderSettings> {
    if !state.store.ai_enabled()? {
        return Err(ApiError::Conflict(
            "the AI is turned off; turn it on in Settings".into(),
        ));
    }
    load(state)?
        .ok_or_else(|| ApiError::Conflict("no AI provider is set up; add one in Settings".into()))
}

/// `api_key:<host>:<port>`
fn key_name(base_url: &str) -> ApiResult<String> {
    // The scheme is checked elsewhere; a mock server in tests has another.
    let rest = base_url.split_once("://").map_or(base_url, |(_, r)| r);
    let host = rest
        .split('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err(ApiError::bad(ProviderError::BadUrl.to_string()));
    }
    let host = if host
        .rsplit(':')
        .next()
        .is_some_and(|p| p.parse::<u16>().is_ok())
    {
        host
    } else {
        format!("{host}:443")
    };
    Ok(format!("api_key:{host}"))
}

pub(super) async fn connect(
    state: &AppState,
    settings: &ProviderSettings,
) -> ApiResult<OpenAiCompatible> {
    let name = key_name(&settings.base_url)?;
    let sealed = state
        .store
        .secret(SCOPE, &name)?
        .ok_or_else(|| ApiError::Conflict("the provider's API key is missing".into()))?;
    let plain = state.key.open(SCOPE, &name, &sealed)?;
    let api_key = std::str::from_utf8(&plain)
        .map(|s| Zeroizing::new(s.to_owned()))
        .map_err(|_| ApiError::Internal("the provider's API key is not text".into()))?;
    let config = ProviderConfig {
        base_url: settings.base_url.clone(),
        model: settings.model.clone(),
        api_key,
    };
    if state.config.offline {
        return OpenAiCompatible::connect_unchecked(config).map_err(upstream);
    }
    OpenAiCompatible::connect(config).await.map_err(upstream)
}

fn upstream(e: ProviderError) -> ApiError {
    ApiError::Upstream(e.to_string())
}

/// Checks the fields and the address.
async fn checked(state: &AppState, req: &ProviderBody) -> ApiResult<ProviderSettings> {
    let mut base_url = req.base_url.trim().trim_end_matches('/').to_owned();
    if !state.config.offline {
        let bad = |e: ProviderError| ApiError::bad(e.to_string());
        let url = parse_base_url(&base_url).map_err(bad)?;
        resolve_public(&url).await.map_err(bad)?;
        base_url = url.as_str().trim_end_matches('/').to_owned();
    }
    let model = req.model.trim();
    if model.is_empty() || model.len() > 128 || !model.chars().all(|c| c.is_ascii_graphic()) {
        return Err(ApiError::bad(
            "give the model's name as the provider spells it",
        ));
    }
    if !DAILY_TOKENS.contains(&req.daily_tokens) {
        return Err(ApiError::bad(format!(
            "the daily limit must be {} to {} tokens",
            DAILY_TOKENS.start(),
            DAILY_TOKENS.end()
        )));
    }
    Ok(ProviderSettings {
        base_url,
        model: model.to_owned(),
        share_logs: req.share_logs,
        daily_tokens: req.daily_tokens,
    })
}

#[utoipa::path(put, path = "/api/assistant/provider", tag = "assistant", request_body = ProviderBody,
    responses((status = 200, body = AssistantView, description = "Saved; the key is stored encrypted"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required")))]
pub(crate) async fn put_provider(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<ProviderBody>,
) -> ApiResult<Json<AssistantView>> {
    auth.require(RiskLevel::High, state.now())?;
    let settings = checked(&state, &req).await?;
    let name = key_name(&settings.base_url)?;
    let key = req
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty());
    match key {
        Some(k) if k.len() <= 1024 && k.chars().all(|c| c.is_ascii_graphic()) => {
            let sealed = state.key.seal(SCOPE, &name, k.as_bytes())?;
            state.store.put_secret(SCOPE, &name, &sealed, state.now())?;
        }
        Some(_) => return Err(ApiError::bad("that does not look like an API key")),
        None if state.store.secret(SCOPE, &name)?.is_some() => {}
        None => {
            return Err(ApiError::bad(
                "enter the API key: none is stored for this provider",
            ));
        }
    }
    forget_keys(&state, Some(&name))?;
    let json = serde_json::to_string(&settings).map_err(|e| ApiError::Internal(e.to_string()))?;
    state.store.set_setting(SETTING, &json)?;
    let logs = if settings.share_logs {
        "logs shared"
    } else {
        "logs not shared"
    };
    state.audit(
        &auth.username,
        "assistant.provider.set",
        &settings.base_url,
        &format!(
            "{}, {logs}, {} tokens a day",
            settings.model, settings.daily_tokens
        ),
    )?;
    Ok(Json(view(&state)?))
}

/// Deletes the stored keys of every other provider.
fn forget_keys(state: &AppState, keep: Option<&str>) -> ApiResult<()> {
    for (name, _) in state.store.secrets(SCOPE)? {
        if keep != Some(name.as_str()) {
            state.store.delete_secret(SCOPE, &name)?;
        }
    }
    Ok(())
}

#[utoipa::path(delete, path = "/api/assistant/provider", tag = "assistant",
    responses((status = 204, description = "Settings and key deleted"), (status = 403, body = ErrorBody)))]
pub(crate) async fn delete_provider(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::High, state.now())?;
    state.store.delete_setting(SETTING)?;
    forget_keys(&state, None)?;
    state.audit(&auth.username, "assistant.provider.delete", "", "")?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnabledBody {
    pub(crate) enabled: bool,
}

#[utoipa::path(put, path = "/api/assistant/enabled", tag = "assistant", request_body = EnabledBody,
    responses((status = 200, body = AssistantView),
        (status = 403, body = ErrorBody, description = "Turning it on needs a step-up")))]
pub(crate) async fn put_enabled(
    State(state): State<AppState>,
    auth: Authed,
    Json(req): Json<EnabledBody>,
) -> ApiResult<Json<AssistantView>> {
    // Off must never be hard to reach.
    if req.enabled {
        auth.require(RiskLevel::High, state.now())?;
    }
    state.store.set_ai_enabled(req.enabled)?;
    let action = if req.enabled {
        "assistant.on"
    } else {
        "assistant.off"
    };
    state.audit(&auth.username, action, "", "")?;
    Ok(Json(view(&state)?))
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ProviderTest {
    /// The model used the tool it was given. Without that it can only
    /// answer from what Keelhost's own checks found.
    pub(crate) uses_tools: bool,
}

#[utoipa::path(post, path = "/api/assistant/provider/test", tag = "assistant",
    responses((status = 200, body = ProviderTest, description = "The provider answered"),
        (status = 409, body = ErrorBody, description = "The AI is off or not set up, or the daily limit is reached"),
        (status = 502, body = ErrorBody, description = "The provider's error")))]
pub(crate) async fn test_provider(
    State(state): State<AppState>,
    auth: Authed,
) -> ApiResult<Json<ProviderTest>> {
    auth.require(RiskLevel::Low, state.now())?;
    let settings = ready(&state)?;
    let tools = ServerTools::new(state.clone(), settings.daily_tokens);
    let cost = u64::from(TEST_TOKENS) + 200;
    if tools.tokens_left().map_err(ApiError::Conflict)? < cost {
        return Err(ApiError::Conflict(
            "the daily token limit is reached".into(),
        ));
    }
    let model = connect(&state, &settings).await?;
    let ready_tool = json!({"type": "function", "function": {
        "name": "ready", "description": "Call this to say that you are ready.",
        "parameters": {"type": "object", "properties": {}}
    }});
    let messages = [json!({"role": "user", "content": "Call the tool named ready."})];
    let done = model
        .complete(&messages, &[ready_tool], TEST_TOKENS)
        .await
        .map_err(upstream)?;
    tools.spend(done.tokens.unwrap_or(cost));
    state.audit(
        &auth.username,
        "assistant.provider.test",
        &settings.base_url,
        &settings.model,
    )?;
    let uses_tools = done.message["tool_calls"]
        .as_array()
        .is_some_and(|c| !c.is_empty());
    Ok(Json(ProviderTest { uses_tools }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_belongs_to_one_host() {
        let name = |u| key_name(u).unwrap();
        assert_eq!(
            name("https://API.example.com/v1"),
            "api_key:api.example.com:443"
        );
        assert_eq!(
            name("https://api.example.com:443"),
            name("https://api.example.com/v2")
        );
        assert_ne!(
            name("https://api.example.com:8443"),
            name("https://api.example.com")
        );
        assert!(key_name("https://").is_err());
    }
}
