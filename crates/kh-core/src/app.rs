use serde::{Deserialize, Serialize};

use crate::CoreError;

/// URL- and DNS-safe application identifier, e.g. `blog` or `client-a-api`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AppSlug(String);

impl AppSlug {
    pub const MAX_LEN: usize = 32;

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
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
            Err(CoreError::InvalidSlug(raw.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for AppSlug {
    type Error = CoreError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<AppSlug> for String {
    fn from(value: AppSlug) -> Self {
        value.0
    }
}

impl std::fmt::Display for AppSlug {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where an app's code comes from. P0 supports these three sources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// A pre-built OCI image, pinned by digest when possible.
    OciImage { reference: String },
    /// A Git repository that contains a Dockerfile.
    GitDockerfile {
        url: String,
        branch: String,
        dockerfile: String,
    },
    /// A static site built from Git and served by Caddy.
    StaticSite { url: String, branch: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub slug: AppSlug,
    pub source: Source,
    /// Public hostnames routed to this app through Caddy.
    pub domains: Vec<String>,
    /// Port the app listens on inside its container.
    pub internal_port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DeploymentId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentState {
    Pending,
    Building,
    Starting,
    Live,
    Failed,
    RolledBack,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deployment {
    pub id: DeploymentId,
    pub app: AppSlug,
    pub state: DeploymentState,
    /// Image digest that this deployment runs, once known.
    pub image_digest: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_slugs() {
        for s in ["a", "blog", "client-a-api", "x1"] {
            assert!(AppSlug::parse(s).is_ok(), "{s}");
        }
    }

    #[test]
    fn rejects_invalid_slugs() {
        let long = "a".repeat(33);
        for s in [
            "",
            "1app",
            "App",
            "a_b",
            "a-",
            "a--b",
            "../x",
            long.as_str(),
        ] {
            assert!(AppSlug::parse(s).is_err(), "{s}");
        }
    }

    #[test]
    fn slug_deserialization_validates() {
        let bad: Result<AppSlug, _> = serde_json::from_str("\"Bad Slug\"");
        assert!(bad.is_err());
    }
}
