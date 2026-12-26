//! Alert webhook. The URL is user-supplied, so every send is guarded
//! against SSRF: HTTPS only, the hostname is resolved once, every address
//! must be public ([`kh_core::net::is_public`]), the connection is pinned
//! to the checked address, and redirects are never followed.

use std::net::SocketAddr;
use std::time::Duration;

use kh_metrics::Signal;
use serde_json::json;

const TIMEOUT: Duration = Duration::from_secs(10);

/// Why a webhook URL was refused or a send failed. Messages never include
/// the URL itself (it may carry a token).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WebhookError {
    #[error("the webhook URL must be an https:// URL with a hostname")]
    BadUrl,
    #[error("the webhook host did not resolve")]
    Unresolved,
    #[error("the webhook host resolves to a private or reserved address")]
    NotPublic,
    #[error("the webhook request failed: {0}")]
    Send(String),
    #[error("the webhook answered HTTP {0}")]
    Status(u16),
}

/// Checks the shape of a webhook URL (no network access).
pub fn parse_webhook_url(raw: &str) -> Result<reqwest::Url, WebhookError> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| WebhookError::BadUrl)?;
    let ok = url.scheme() == "https"
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && raw.len() <= 2048;
    if ok {
        Ok(url)
    } else {
        Err(WebhookError::BadUrl)
    }
}

/// Resolves `host:port` and returns one address, refusing if any address
/// is not public (a name that mixes public and private answers is refused,
/// so DNS cannot steer the request by answer order).
pub async fn resolve_public(host: &str, port: u16) -> Result<SocketAddr, WebhookError> {
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        return if kh_core::net::is_public(ip) {
            Ok(SocketAddr::new(ip, port))
        } else {
            Err(WebhookError::NotPublic)
        };
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| WebhookError::Unresolved)?
        .collect();
    if addrs.is_empty() {
        return Err(WebhookError::Unresolved);
    }
    if addrs.iter().any(|a| !kh_core::net::is_public(a.ip())) {
        return Err(WebhookError::NotPublic);
    }
    Ok(addrs[0])
}

/// The JSON body: `text` and `content` make it readable in Slack and
/// Discord incoming webhooks as is; `alert` carries the details.
pub fn payload(signal: &Signal, at: i64) -> serde_json::Value {
    let state = if signal.firing { "ALERT" } else { "RESOLVED" };
    let text = format!("[Keelhost] {state}: {}", signal.message);
    json!({
        "text": text,
        "content": text,
        "alert": {
            "key": signal.key,
            "kind": signal.kind.as_str(),
            "subject": signal.subject,
            "firing": signal.firing,
            "message": signal.message,
            "at": at,
        }
    })
}

/// The JSON body for something that needs no action if the owner did it
/// themselves, such as a changed password.
pub fn notice(message: &str, at: i64) -> serde_json::Value {
    let text = format!("[Keelhost] ACCOUNT: {message} If this was not you, run `keel recover`.");
    json!({
        "text": text,
        "content": text,
        "notice": { "message": message, "at": at }
    })
}

/// POSTs `body` to `raw_url` with the SSRF guard described above.
pub async fn post_webhook(raw_url: &str, body: &serde_json::Value) -> Result<(), WebhookError> {
    let url = parse_webhook_url(raw_url)?;
    let host = url.host_str().ok_or(WebhookError::BadUrl)?.to_owned();
    let port = url.port_or_known_default().ok_or(WebhookError::BadUrl)?;
    let addr = resolve_public(&host, port).await?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(TIMEOUT)
        .resolve(&host, addr)
        .build()
        .map_err(|e| WebhookError::Send(e.without_url().to_string()))?;
    let resp = client
        .post(url)
        .header("User-Agent", "keelhost")
        .json(body)
        .send()
        .await
        .map_err(|e| WebhookError::Send(e.without_url().to_string()))?;
    let status = resp.status();
    if status.is_success() {
        Ok(())
    } else {
        Err(WebhookError::Status(status.as_u16()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kh_metrics::AlertKind;

    #[test]
    fn only_https_urls_without_credentials() {
        assert!(parse_webhook_url("https://hooks.example.com/services/T/B/x").is_ok());
        for bad in [
            "http://hooks.example.com/x",
            "ftp://example.com/",
            "https://user:pw@example.com/",
            "not a url",
            "file:///etc/passwd",
        ] {
            assert_eq!(
                parse_webhook_url(bad).unwrap_err(),
                WebhookError::BadUrl,
                "{bad}"
            );
        }
    }

    #[tokio::test]
    async fn refuses_private_and_metadata_targets() {
        for host in [
            "127.0.0.1",
            "169.254.169.254",
            "[::1]",
            "10.0.0.5",
            "localhost",
        ] {
            assert_eq!(
                resolve_public(host, 443).await.unwrap_err(),
                WebhookError::NotPublic,
                "{host}"
            );
        }
        let err = post_webhook("https://169.254.169.254/latest", &json!({})).await;
        assert_eq!(err.unwrap_err(), WebhookError::NotPublic);
    }

    #[test]
    fn payload_reads_well_in_chat_tools() {
        let s = Signal {
            key: "disk_full".into(),
            kind: AlertKind::DiskFull,
            subject: "host".into(),
            firing: true,
            message: "Disk is 91% full".into(),
        };
        let p = payload(&s, 5);
        assert_eq!(p["text"], "[Keelhost] ALERT: Disk is 91% full");
        assert_eq!(p["alert"]["kind"], "disk_full");
        let n = notice("The password was changed.", 5);
        assert_eq!(n["text"], n["content"]);
        assert!(n["text"].as_str().unwrap().contains("password was changed"));
    }
}
