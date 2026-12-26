use serde::{Deserialize, Serialize};

use crate::CoreError;
use crate::source::BuildHints;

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

/// An app the panel brings along (ADR-0026).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Template {
    Wordpress,
}

impl Template {
    /// As people write it.
    pub fn title(self) -> &'static str {
        match self {
            Template::Wordpress => "WordPress",
        }
    }

    /// Port its server listens on inside the container.
    pub fn port(self) -> u16 {
        match self {
            Template::Wordpress => 8080,
        }
    }

    /// Where its image expects the app's volume, which it cannot do without.
    pub fn volume_path(self) -> &'static str {
        match self {
            Template::Wordpress => "/var/www/html",
        }
    }
}

/// Where an app's code comes from.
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
    /// A Git repository whose files say how it is built (ADR-0032).
    GitAuto {
        url: String,
        branch: String,
        #[serde(default)]
        hints: BuildHints,
    },
    /// An official image with the panel's own set-up, built here.
    Template { template: Template },
}

impl Source {
    /// Container port a static site's server listens on.
    pub const STATIC_SITE_PORT: u16 = 8080;

    /// Checks the fields that end up on a `git` command line or in a build
    /// request. OCI references are checked by the helper protocol types.
    pub fn validate(&self) -> Result<(), CoreError> {
        match self {
            Source::OciImage { .. } | Source::Template { .. } => Ok(()),
            Source::GitDockerfile {
                url,
                branch,
                dockerfile,
            } => {
                crate::source::GitUrl::parse(url)?;
                crate::source::check_branch(branch)?;
                crate::source::check_repo_path(dockerfile)
            }
            Source::StaticSite { url, branch } => {
                crate::source::GitUrl::parse(url)?;
                crate::source::check_branch(branch)
            }
            Source::GitAuto { url, branch, hints } => {
                crate::source::GitUrl::parse(url)?;
                crate::source::check_branch(branch)?;
                hints.validate()
            }
        }
    }

    /// True for sources the panel builds from Git.
    pub fn is_git(&self) -> bool {
        matches!(
            self,
            Source::GitDockerfile { .. } | Source::StaticSite { .. } | Source::GitAuto { .. }
        )
    }

    pub fn template(&self) -> Option<Template> {
        match self {
            Source::Template { template } => Some(*template),
            _ => None,
        }
    }

    /// The repository and branch of a source that comes from Git.
    pub fn repository(&self) -> Option<(crate::source::GitUrl, &str)> {
        match self {
            Source::GitDockerfile { url, branch, .. }
            | Source::StaticSite { url, branch }
            | Source::GitAuto { url, branch, .. } => {
                Some((crate::source::GitUrl::parse(url).ok()?, branch))
            }
            Source::OciImage { .. } | Source::Template { .. } => None,
        }
    }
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
