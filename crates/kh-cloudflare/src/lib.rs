//! Cloudflare REST adapter: token check, zone lookup and DNS records.
//!
//! The token is the user's own, scoped to `Zone:DNS:Edit` (and `Zone:Read`)
//! for the zones they want Keelhost to manage. It is kept in memory only
//! for the lifetime of a [`Client`] and is never logged: `Client`'s `Debug`
//! output leaves it out.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use thiserror::Error;
use zeroize::Zeroizing;

pub const API_BASE: &str = "https://api.cloudflare.com/client/v4";

#[derive(Debug, Error)]
pub enum CloudflareError {
    #[error("could not reach Cloudflare: {0}")]
    Transport(String),
    #[error("Cloudflare rejected the request ({status}): {message}")]
    Api { status: u16, message: String },
    #[error("the token is not active")]
    TokenInactive,
    #[error("no zone in this account covers {0}")]
    NoZone(String),
    #[error("unexpected response from Cloudflare: {0}")]
    BadResponse(String),
}

impl CloudflareError {
    /// Network trouble and rate limits are worth retrying; a rejected token
    /// or a missing zone is not.
    pub fn is_transient(&self) -> bool {
        match self {
            CloudflareError::Transport(_) => true,
            CloudflareError::Api { status, .. } => *status == 429 || *status >= 500,
            _ => false,
        }
    }
}

type Result<T> = std::result::Result<T, CloudflareError>;

#[derive(Debug, Deserialize)]
struct Envelope<T> {
    success: bool,
    #[serde(default)]
    errors: Vec<ApiMessage>,
    result: Option<T>,
}

#[derive(Debug, Deserialize)]
struct ApiMessage {
    #[serde(default)]
    message: String,
}

#[derive(Debug, Deserialize)]
struct TokenStatus {
    status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Zone {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DnsRecord {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub content: String,
    #[serde(default)]
    pub proxied: bool,
}

/// What [`Client::upsert_address`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordChange {
    Created,
    Updated,
    Unchanged,
}

pub struct Client {
    http: reqwest::Client,
    base: String,
    token: Zeroizing<String>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// `base` is [`API_BASE`] in production and a mock server in tests.
    pub fn new(base: &str, token: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("keelhost/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| CloudflareError::Transport(e.to_string()))?;
        Ok(Self {
            http,
            base: base.trim_end_matches('/').to_owned(),
            token: Zeroizing::new(token.to_owned()),
        })
    }

    async fn send<T: DeserializeOwned>(&self, req: reqwest::RequestBuilder) -> Result<T> {
        let resp = req
            .bearer_auth(self.token.as_str())
            .send()
            .await
            // Without the URL: reqwest errors can include it, and query
            // strings carry hostnames we would rather keep out of logs.
            .map_err(|e| CloudflareError::Transport(e.without_url().to_string()))?;
        let status = resp.status().as_u16();
        let body: Envelope<T> = resp
            .json()
            .await
            .map_err(|e| CloudflareError::BadResponse(e.without_url().to_string()))?;
        if !body.success || !(200..300).contains(&status) {
            let message = body
                .errors
                .into_iter()
                .map(|m| m.message)
                .collect::<Vec<_>>()
                .join("; ");
            return Err(CloudflareError::Api { status, message });
        }
        body.result
            .ok_or_else(|| CloudflareError::BadResponse("missing result".into()))
    }

    /// Checks that the token is valid and active.
    pub async fn verify_token(&self) -> Result<()> {
        let url = format!("{}/user/tokens/verify", self.base);
        let status: TokenStatus = self.send(self.http.get(url)).await?;
        if status.status == "active" {
            Ok(())
        } else {
            Err(CloudflareError::TokenInactive)
        }
    }

    /// Finds the zone that holds `host`, trying the longest suffix first
    /// (`a.b.example.co.id`, then `b.example.co.id`, ...).
    pub async fn zone_for(&self, host: &str) -> Result<Zone> {
        let labels: Vec<&str> = host.trim_start_matches("*.").split('.').collect();
        for start in 0..labels.len().saturating_sub(1) {
            let candidate = labels[start..].join(".");
            let url = format!("{}/zones", self.base);
            let req = self
                .http
                .get(url)
                .query(&[("name", candidate.as_str()), ("status", "active")]);
            let zones: Vec<Zone> = self.send(req).await?;
            if let Some(zone) = zones.into_iter().find(|z| z.name == candidate) {
                return Ok(zone);
            }
        }
        Err(CloudflareError::NoZone(host.to_owned()))
    }

    async fn records(&self, zone: &Zone, kind: &str, name: &str) -> Result<Vec<DnsRecord>> {
        let url = format!("{}/zones/{}/dns_records", self.base, zone.id);
        let req = self.http.get(url).query(&[("type", kind), ("name", name)]);
        self.send(req).await
    }

    /// Points `name` at `content` with an `A` or `AAAA` record. Records are
    /// DNS-only (not proxied) so that Caddy can get certificates directly.
    async fn upsert(
        &self,
        zone: &Zone,
        kind: &str,
        name: &str,
        content: &str,
    ) -> Result<RecordChange> {
        let existing = self.records(zone, kind, name).await?;
        let body = json!({
            "type": kind,
            "name": name,
            "content": content,
            "ttl": 1,
            "proxied": false,
            "comment": "managed by keelhost",
        });
        match existing.first() {
            Some(r) if r.content == content && !r.proxied => Ok(RecordChange::Unchanged),
            Some(r) => {
                let url = format!("{}/zones/{}/dns_records/{}", self.base, zone.id, r.id);
                let _: DnsRecord = self.send(self.http.put(url).json(&body)).await?;
                Ok(RecordChange::Updated)
            }
            None => {
                let url = format!("{}/zones/{}/dns_records", self.base, zone.id);
                let _: DnsRecord = self.send(self.http.post(url).json(&body)).await?;
                Ok(RecordChange::Created)
            }
        }
    }

    pub async fn upsert_a(&self, zone: &Zone, name: &str, ip: Ipv4Addr) -> Result<RecordChange> {
        self.upsert(zone, "A", name, &ip.to_string()).await
    }

    pub async fn upsert_aaaa(&self, zone: &Zone, name: &str, ip: Ipv6Addr) -> Result<RecordChange> {
        self.upsert(zone, "AAAA", name, &ip.to_string()).await
    }
}

#[cfg(test)]
mod tests;
