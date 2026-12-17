//! Points an app's hostnames at this server.

use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use kh_cloudflare::{Client, CloudflareError};
use kh_secrets::MasterKey;
use kh_store::Store;
use thiserror::Error;

/// Where the Cloudflare token is sealed in the state store.
pub const CLOUDFLARE_SCOPE: &str = "integration";
pub const CLOUDFLARE_NAME: &str = "cloudflare_token";

#[derive(Debug, Error)]
pub enum DnsError {
    #[error(transparent)]
    Cloudflare(#[from] CloudflareError),
    #[error("could not read the Cloudflare token: {0}")]
    Token(String),
}

impl DnsError {
    pub fn is_transient(&self) -> bool {
        matches!(self, DnsError::Cloudflare(e) if e.is_transient())
    }
}

pub trait Dns: Send + Sync + 'static {
    /// Makes every host resolve to the given addresses. Returns false when
    /// DNS is not managed by Keelhost (no token), so the caller can note it.
    fn ensure(
        &self,
        hosts: &[String],
        ipv4: Option<Ipv4Addr>,
        ipv6: Option<Ipv6Addr>,
    ) -> impl Future<Output = Result<bool, DnsError>> + Send;
}

/// DNS is managed elsewhere.
#[derive(Debug, Clone, Copy)]
pub struct NoDns;

impl Dns for NoDns {
    async fn ensure(
        &self,
        _: &[String],
        _: Option<Ipv4Addr>,
        _: Option<Ipv6Addr>,
    ) -> Result<bool, DnsError> {
        Ok(false)
    }
}

/// Uses the Cloudflare token stored under [`CLOUDFLARE_SCOPE`], if any.
#[derive(Debug, Clone)]
pub struct CloudflareDns {
    pub store: Arc<Store>,
    pub key: Arc<MasterKey>,
    pub api_base: String,
}

impl CloudflareDns {
    fn client(&self) -> Result<Option<Client>, DnsError> {
        let token_err = |e: &dyn std::fmt::Display| DnsError::Token(e.to_string());
        let Some(sealed) = self
            .store
            .secret(CLOUDFLARE_SCOPE, CLOUDFLARE_NAME)
            .map_err(|e| token_err(&e))?
        else {
            return Ok(None);
        };
        let token = self
            .key
            .open(CLOUDFLARE_SCOPE, CLOUDFLARE_NAME, &sealed)
            .map_err(|e| token_err(&e))?;
        let token = std::str::from_utf8(&token).map_err(|e| token_err(&e))?;
        Ok(Some(Client::new(&self.api_base, token)?))
    }
}

impl Dns for CloudflareDns {
    async fn ensure(
        &self,
        hosts: &[String],
        ipv4: Option<Ipv4Addr>,
        ipv6: Option<Ipv6Addr>,
    ) -> Result<bool, DnsError> {
        let Some(client) = self.client()? else {
            return Ok(false);
        };
        for host in hosts {
            let zone = client.zone_for(host).await?;
            if let Some(ip) = ipv4 {
                client.upsert_a(&zone, host, ip).await?;
            }
            if let Some(ip) = ipv6 {
                client.upsert_aaaa(&zone, host, ip).await?;
            }
        }
        Ok(true)
    }
}
