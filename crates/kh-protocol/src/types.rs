//! Validated argument types. Validation happens during deserialization, so
//! an invalid value can never reach a handler.

use serde::{Deserialize, Serialize};

/// Application name as used on the wire. Same rules as `kh_core::AppSlug`;
/// duplicated on purpose so the helper does not depend on `kh-core`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AppName(String);

impl AppName {
    pub const MAX_LEN: usize = 32;

    pub fn parse(raw: &str) -> Result<Self, String> {
        let ok = !raw.is_empty()
            && raw.len() <= Self::MAX_LEN
            && raw.starts_with(|c: char| c.is_ascii_lowercase())
            && !raw.ends_with('-')
            && !raw.contains("--")
            && raw
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if ok {
            Ok(Self(raw.to_owned()))
        } else {
            Err(format!("invalid app name {raw:?}"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for AppName {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<AppName> for String {
    fn from(value: AppName) -> Self {
        value.0
    }
}

/// A public DNS hostname, lowercase, without port or trailing dot.
/// A single leading `*.` label is allowed for wildcard certificates.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hostname(String);

impl Hostname {
    pub const MAX_LEN: usize = 253;

    pub fn parse(raw: &str) -> Result<Self, String> {
        let err = || format!("invalid hostname {raw:?}");
        if raw.is_empty() || raw.len() > Self::MAX_LEN {
            return Err(err());
        }
        let rest = raw.strip_prefix("*.").unwrap_or(raw);
        let labels: Vec<&str> = rest.split('.').collect();
        if labels.len() < 2 {
            // Bare names like "localhost" are never public.
            return Err(err());
        }
        for label in &labels {
            let valid = !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
            if !valid {
                return Err(err());
            }
        }
        // An all-numeric last label means an IP literal, not a domain.
        if labels
            .last()
            .is_some_and(|tld| tld.chars().all(|c| c.is_ascii_digit()))
        {
            return Err(err());
        }
        if rest == "localhost" || rest.ends_with(".localhost") || rest.ends_with(".internal") {
            return Err(err());
        }
        Ok(Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_wildcard(&self) -> bool {
        self.0.starts_with("*.")
    }
}

impl TryFrom<String> for Hostname {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<Hostname> for String {
    fn from(value: Hostname) -> Self {
        value.0
    }
}

/// Where Caddy forwards traffic. There is no free-form address: the helper
/// derives the dial target itself, so the panel cannot point Caddy at an
/// arbitrary host, the metadata service or a Unix socket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Upstream {
    /// A port published on 127.0.0.1 (never 0.0.0.0).
    Loopback { port: u16 },
    /// The app's own container on its per-app Docker network.
    AppContainer { port: u16 },
}

impl Upstream {
    pub fn port(&self) -> u16 {
        match self {
            Upstream::Loopback { port } | Upstream::AppContainer { port } => *port,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostname_accepts_public_names() {
        for h in [
            "example.com",
            "blog.client-a.co.id",
            "*.example.dev",
            "a1.b2.io",
        ] {
            assert!(Hostname::parse(h).is_ok(), "{h}");
        }
    }

    #[test]
    fn hostname_rejects_unsafe_values() {
        let long_label = format!("{}.com", "a".repeat(64));
        for h in [
            "",
            "localhost",
            "app.localhost",
            "metadata.google.internal",
            "169.254.169.254",
            "127.0.0.1",
            "Example.com",
            "exa mple.com",
            "example.com.",
            "-bad.com",
            "bad-.com",
            "*.*.example.com",
            "a.*.example.com",
            "example.com:443",
            "example.com/path",
            "unix//run/x.sock",
            long_label.as_str(),
        ] {
            assert!(Hostname::parse(h).is_err(), "{h}");
        }
    }

    #[test]
    fn upstream_rejects_unknown_fields() {
        let r: Result<Upstream, _> =
            serde_json::from_str(r#"{"kind":"loopback","port":3000,"host":"0.0.0.0"}"#);
        assert!(r.is_err());
    }
}
