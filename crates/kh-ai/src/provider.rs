//! One adapter for every OpenAI-compatible chat API (ADR-0004).
//!
//! The base URL is the owner's choice, so each request is guarded like the
//! alert webhook: HTTPS only, the name is resolved once, every address must
//! be public, the connection is pinned to the checked address, and
//! redirects are never followed (they would carry the key along).

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ANSWER_BYTES: usize = 1 << 20;

/// Messages never include the key or the whole URL.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("the address must be an https:// URL without user name, query or fragment")]
    BadUrl,
    #[error("the provider's host did not resolve")]
    Unresolved,
    #[error("the provider's host resolves to a private or reserved address")]
    NotPublic,
    #[error("the provider did not answer: {0}")]
    Unreachable(String),
    #[error("the provider refused the API key")]
    Unauthorized,
    #[error("the provider is limiting requests or your credit there is used up")]
    RateLimited,
    #[error("the provider answered HTTP {status}: {message}")]
    Refused { status: u16, message: String },
    #[error("the provider's answer could not be read: {0}")]
    BadAnswer(String),
}

#[derive(Clone)]
pub struct ProviderConfig {
    /// Up to and including the version, e.g. `https://api.example.com/v1`.
    pub base_url: String,
    pub model: String,
    pub api_key: Zeroizing<String>,
}

impl std::fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

/// Checks the shape of a base URL (no network access) and drops the slash
/// at its end.
pub fn parse_base_url(raw: &str) -> Result<reqwest::Url, ProviderError> {
    let raw = raw.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(raw).map_err(|_| ProviderError::BadUrl)?;
    let ok = url.scheme() == "https"
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && raw.len() <= 512;
    ok.then_some(url).ok_or(ProviderError::BadUrl)
}

/// Resolves the host and returns one address, refusing if any of them is
/// not public, so DNS cannot steer the request by the order of answers.
pub async fn resolve_public(url: &reqwest::Url) -> Result<SocketAddr, ProviderError> {
    let host = url.host_str().ok_or(ProviderError::BadUrl)?;
    let port = url.port_or_known_default().ok_or(ProviderError::BadUrl)?;
    let host = host.trim_matches(['[', ']']);
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| ProviderError::Unresolved)?
        .collect();
    if addrs.iter().any(|a| !kh_core::net::is_public(a.ip())) {
        return Err(ProviderError::NotPublic);
    }
    addrs.first().copied().ok_or(ProviderError::Unresolved)
}

/// One answer of the model.
#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    /// The assistant message as it came, to be sent back with the next
    /// request: some providers need fields there that others do not have.
    pub message: Value,
    /// Tokens this request cost, if the provider says so.
    pub tokens: Option<u64>,
    /// The answer was cut off at the token limit.
    pub cut_off: bool,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Something that continues a conversation. The real one is
/// [`OpenAiCompatible`]; tests use a script.
pub trait ChatModel: Send + Sync {
    fn complete<'a>(
        &'a self,
        messages: &'a [Value],
        tools: &'a [Value],
        max_tokens: u32,
    ) -> BoxFuture<'a, Result<Completion, ProviderError>>;
}

#[derive(Debug)]
pub struct OpenAiCompatible {
    http: reqwest::Client,
    config: ProviderConfig,
    /// The model wants `max_completion_tokens` instead of `max_tokens`.
    new_token_limit: AtomicBool,
    /// The model takes tools here only with reasoning turned off.
    no_reasoning: AtomicBool,
}

#[derive(Deserialize)]
struct RawAnswer {
    #[serde(default)]
    choices: Vec<RawChoice>,
    usage: Option<RawUsage>,
}

#[derive(Deserialize)]
struct RawChoice {
    message: Value,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct RawUsage {
    #[serde(default)]
    total_tokens: u64,
}

impl OpenAiCompatible {
    /// Checks the address and pins the connection to it.
    pub async fn connect(config: ProviderConfig) -> Result<Self, ProviderError> {
        let url = parse_base_url(&config.base_url)?;
        let addr = resolve_public(&url).await?;
        let host = url.host_str().ok_or(ProviderError::BadUrl)?.to_owned();
        Self::build(config, |b| b.https_only(true).resolve(&host, addr))
    }

    /// Without the address checks, for a mock server on this machine.
    #[doc(hidden)]
    pub fn connect_unchecked(config: ProviderConfig) -> Result<Self, ProviderError> {
        Self::build(config, |b| b)
    }

    fn build(
        config: ProviderConfig,
        guard: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
    ) -> Result<Self, ProviderError> {
        let builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(TIMEOUT)
            .connect_timeout(Duration::from_secs(10))
            .user_agent("keelhost");
        let http = guard(builder).build().map_err(unreachable)?;
        Ok(Self {
            http,
            config,
            new_token_limit: AtomicBool::new(false),
            no_reasoning: AtomicBool::new(false),
        })
    }

    fn body(&self, messages: &[Value], tools: &[Value], max_tokens: u32) -> Value {
        let limit = if self.new_token_limit.load(Ordering::Relaxed) {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        let mut body = json!({
            "model": self.config.model,
            "messages": messages,
            limit: max_tokens,
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
            body["tool_choice"] = json!("auto");
        }
        if self.no_reasoning.load(Ordering::Relaxed) {
            body["reasoning_effort"] = json!("none");
        }
        body
    }

    async fn send(&self, body: &Value) -> Result<Completion, ProviderError> {
        let url = format!(
            "{}/chat/completions",
            self.config.base_url.trim().trim_end_matches('/')
        );
        let mut resp = self
            .http
            .post(url)
            .bearer_auth(self.config.api_key.as_str())
            .json(body)
            .send()
            .await
            .map_err(unreachable)?;
        let status = resp.status().as_u16();
        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(unreachable)? {
            if bytes.len() + chunk.len() > MAX_ANSWER_BYTES {
                return Err(ProviderError::BadAnswer("it is too long".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        match status {
            200..=299 => parse(&bytes),
            401 | 403 => Err(ProviderError::Unauthorized),
            402 | 429 => Err(ProviderError::RateLimited),
            _ => Err(ProviderError::Refused {
                status,
                message: error_message(&bytes),
            }),
        }
    }

    /// Learns from a refusal what this model wants. True if a second try
    /// with the change makes sense.
    fn adapt(&self, e: &ProviderError) -> bool {
        let ProviderError::Refused {
            status: 400,
            message,
        } = e
        else {
            return false;
        };
        if message.contains("max_completion_tokens") {
            return !self.new_token_limit.swap(true, Ordering::Relaxed);
        }
        if message.contains("reasoning_effort") {
            return !self.no_reasoning.swap(true, Ordering::Relaxed);
        }
        false
    }
}

impl ChatModel for OpenAiCompatible {
    fn complete<'a>(
        &'a self,
        messages: &'a [Value],
        tools: &'a [Value],
        max_tokens: u32,
    ) -> BoxFuture<'a, Result<Completion, ProviderError>> {
        Box::pin(async move {
            loop {
                let body = self.body(messages, tools, max_tokens);
                match self.send(&body).await {
                    Err(e) if self.adapt(&e) => {}
                    other => return other,
                }
            }
        })
    }
}

fn unreachable(e: reqwest::Error) -> ProviderError {
    let why = if e.is_timeout() {
        "it took too long".to_owned()
    } else if e.is_connect() {
        "could not connect".to_owned()
    } else {
        e.without_url().to_string()
    };
    ProviderError::Unreachable(why)
}

fn parse(bytes: &[u8]) -> Result<Completion, ProviderError> {
    let raw: RawAnswer = serde_json::from_slice(bytes)
        .map_err(|e| ProviderError::BadAnswer(format!("not a chat completion ({e})")))?;
    let choice = raw
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| ProviderError::BadAnswer("it is empty".into()))?;
    Ok(Completion {
        message: choice.message,
        tokens: raw.usage.map(|u| u.total_tokens).filter(|t| *t > 0),
        cut_off: choice.finish_reason.as_deref() == Some("length"),
    })
}

/// The provider's own words, shortened and cleaned: some echo part of the
/// key.
fn error_message(bytes: &[u8]) -> String {
    let text = serde_json::from_slice::<Value>(bytes)
        .ok()
        .and_then(|v| {
            let e = v.get("error").unwrap_or(&v);
            e.get("message").or(Some(e))?.as_str().map(str::to_owned)
        })
        .unwrap_or_else(|| "no readable message".to_owned());
    let short: String = text.chars().filter(|c| !c.is_control()).take(300).collect();
    crate::redact::patterns(&short)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{bearer_token, body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn config(base_url: &str) -> ProviderConfig {
        ProviderConfig {
            base_url: base_url.to_owned(),
            model: "test-model".into(),
            api_key: Zeroizing::new("key-123".into()),
        }
    }

    #[test]
    fn only_plain_https_addresses() {
        let ok = parse_base_url(" https://api.example.com/v1/ ").unwrap();
        assert_eq!(ok.as_str(), "https://api.example.com/v1");
        for bad in [
            "http://api.example.com/v1",
            "https://user:pw@api.example.com/v1",
            "https://api.example.com/v1?key=1",
            "https://api.example.com/v1#x",
            "api.example.com",
            "",
        ] {
            assert_eq!(parse_base_url(bad), Err(ProviderError::BadUrl), "{bad}");
        }
    }

    #[tokio::test]
    async fn refuses_addresses_inside() {
        for host in [
            "127.0.0.1",
            "169.254.169.254",
            "[::1]",
            "10.0.0.5",
            "localhost",
        ] {
            let err = OpenAiCompatible::connect(config(&format!("https://{host}/v1"))).await;
            assert_eq!(err.unwrap_err(), ProviderError::NotPublic, "{host}");
        }
    }

    #[tokio::test]
    async fn sends_the_key_and_reads_the_answer() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(bearer_token("key-123"))
            .and(body_partial_json(json!({"model": "test-model", "max_tokens": 50})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": "hi"}, "finish_reason": "length"}],
                "usage": {"total_tokens": 12}
            })))
            .expect(1)
            .mount(&server)
            .await;
        let m =
            OpenAiCompatible::connect_unchecked(config(&format!("{}/v1/", server.uri()))).unwrap();
        let c = m.complete(&[], &[], 50).await.unwrap();
        assert_eq!(c.message["content"], "hi");
        assert_eq!((c.tokens, c.cut_off), (Some(12), true));
        assert!(!format!("{m:?}").contains("key-123"));
    }

    #[tokio::test]
    async fn adapts_to_what_a_model_wants() {
        let server = MockServer::start().await;
        let refuse = |text: &str| {
            ResponseTemplate::new(400).set_body_json(json!({"error": {"message": text}}))
        };
        Mock::given(body_partial_json(json!({"max_tokens": 50})))
            .respond_with(refuse(
                "Unsupported parameter: use 'max_completion_tokens' instead.",
            ))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(body_partial_json(
            json!({"max_completion_tokens": 50, "reasoning_effort": "none"}),
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"choices": [{"message": {"content": "ok"}}]})),
        )
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
        Mock::given(body_partial_json(json!({"max_completion_tokens": 50})))
            .respond_with(refuse("tools need reasoning_effort 'none' here"))
            .expect(1)
            .mount(&server)
            .await;
        let m = OpenAiCompatible::connect_unchecked(config(&server.uri())).unwrap();
        let c = m.complete(&[], &[], 50).await.unwrap();
        assert_eq!((c.tokens, c.cut_off), (None, false));
    }

    #[tokio::test]
    async fn refusals_are_clear_and_never_show_a_key() {
        for (status, body, want) in [
            (401, json!({}), ProviderError::Unauthorized),
            (429, json!({}), ProviderError::RateLimited),
            (
                404,
                json!({"error": {"message": "no such model for sk-abcdefghijklmnopqrstu"}}),
                ProviderError::Refused {
                    status: 404,
                    message: "no such model for [secret]".into(),
                },
            ),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .mount(&server)
                .await;
            let m = OpenAiCompatible::connect_unchecked(config(&server.uri())).unwrap();
            assert_eq!(m.complete(&[], &[], 5).await.unwrap_err(), want);
        }
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let server = MockServer::start().await;
        Mock::given(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(307).insert_header("Location", "/elsewhere"))
            .mount(&server)
            .await;
        Mock::given(path("/elsewhere"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;
        let m = OpenAiCompatible::connect_unchecked(config(&server.uri())).unwrap();
        assert!(matches!(
            m.complete(&[], &[], 5).await,
            Err(ProviderError::Refused { status: 307, .. })
        ));
    }
}
