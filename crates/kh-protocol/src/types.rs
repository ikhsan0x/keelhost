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

/// A `sha256:` content digest of an OCI image, lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ImageDigest(String);

impl ImageDigest {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let ok = raw.strip_prefix("sha256:").is_some_and(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        });
        if ok {
            Ok(Self(raw.to_owned()))
        } else {
            Err(format!("invalid image digest {raw:?}"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ImageDigest {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<ImageDigest> for String {
    fn from(value: ImageDigest) -> Self {
        value.0
    }
}

/// An OCI image reference: `[registry/]path[:tag][@sha256:<hex>]`.
///
/// Stricter than the OCI grammar on purpose: lowercase path components,
/// a registry must be a public DNS name (optionally with a port), and IP
/// literals, `localhost` and `.internal` registries are refused so a pull
/// cannot be turned into a request to the host or the metadata service.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ImageRef {
    raw: String,
    /// `registry/path` or `path`, without tag or digest.
    repository: String,
    tag: Option<String>,
    digest: Option<ImageDigest>,
}

impl ImageRef {
    pub const MAX_LEN: usize = 255;

    pub fn parse(raw: &str) -> Result<Self, String> {
        let err = || format!("invalid image reference {raw:?}");
        if raw.is_empty() || raw.len() > Self::MAX_LEN || !raw.is_ascii() {
            return Err(err());
        }
        let (name_tag, digest) = match raw.split_once('@') {
            Some((n, d)) => (n, Some(ImageDigest::parse(d).map_err(|_| err())?)),
            None => (raw, None),
        };
        // A tag is the part after the last ':' that comes after the last '/'.
        let last_slash = name_tag.rfind('/').map_or(0, |i| i + 1);
        let (repository, tag) = match name_tag[last_slash..].rfind(':') {
            Some(i) => {
                let at = last_slash + i;
                (&name_tag[..at], Some(&name_tag[at + 1..]))
            }
            None => (name_tag, None),
        };
        if let Some(tag) = tag {
            let ok = !tag.is_empty()
                && tag.len() <= 128
                && tag.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                && tag
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
            if !ok {
                return Err(err());
            }
        }
        let mut parts: Vec<&str> = repository.split('/').collect();
        if parts.len() > 1 && looks_like_registry(parts[0]) {
            if !valid_registry(parts[0]) {
                return Err(err());
            }
            parts.remove(0);
        }
        if parts.is_empty() || !parts.iter().all(|p| valid_path_component(p)) {
            return Err(err());
        }
        Ok(Self {
            raw: raw.to_owned(),
            repository: repository.to_owned(),
            tag: tag.map(str::to_owned),
            digest,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }

    pub fn repository(&self) -> &str {
        &self.repository
    }

    pub fn tag(&self) -> Option<&str> {
        self.tag.as_deref()
    }

    pub fn digest(&self) -> Option<&ImageDigest> {
        self.digest.as_ref()
    }

    /// True when the reference names exactly one image by content digest.
    pub fn is_pinned(&self) -> bool {
        self.digest.is_some()
    }

    /// `repository@digest`, dropping any tag.
    pub fn pinned_to(&self, digest: &ImageDigest) -> ImageRef {
        let raw = format!("{}@{}", self.repository, digest.as_str());
        ImageRef {
            raw,
            repository: self.repository.clone(),
            tag: None,
            digest: Some(digest.clone()),
        }
    }
}

fn looks_like_registry(first: &str) -> bool {
    first.contains('.') || first.contains(':') || first == "localhost"
}

fn valid_registry(host_port: &str) -> bool {
    let (host, port) = match host_port.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_port, None),
    };
    if let Some(p) = port
        && !(p.parse::<u16>().is_ok_and(|n| n > 0) && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    Hostname::parse(host).is_ok_and(|h| !h.is_wildcard())
}

fn valid_path_component(p: &str) -> bool {
    // [a-z0-9]+ separated by single '.', '_', '__' or '-' runs.
    if p.is_empty() || p.len() > 128 {
        return false;
    }
    let bytes = p.as_bytes();
    let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !alnum(bytes[0]) || !alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    p.bytes()
        .all(|b| alnum(b) || matches!(b, b'.' | b'_' | b'-'))
        && !p.contains("..")
        && !p.contains("___")
        && !p.contains("._")
        && !p.contains("_.")
}

impl TryFrom<String> for ImageRef {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<ImageRef> for String {
    fn from(value: ImageRef) -> Self {
        value.raw
    }
}

/// Environment variable name: `[A-Z_][A-Z0-9_]*`, at most 128 bytes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct EnvName(String);

impl EnvName {
    pub const MAX_LEN: usize = 128;

    pub fn parse(raw: &str) -> Result<Self, String> {
        let ok = !raw.is_empty()
            && raw.len() <= Self::MAX_LEN
            && raw.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
            && raw
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if ok {
            Ok(Self(raw.to_owned()))
        } else {
            Err(format!("invalid environment variable name {raw:?}"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for EnvName {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<EnvName> for String {
    fn from(value: EnvName) -> Self {
        value.0
    }
}

/// Environment variable value. May hold a secret, so `Debug` never prints
/// it; only the container receives the value.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct EnvValue(String);

impl EnvValue {
    pub const MAX_LEN: usize = 8 * 1024;

    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.len() > Self::MAX_LEN || raw.contains('\0') {
            return Err("invalid environment variable value".to_owned());
        }
        Ok(Self(raw.to_owned()))
    }

    /// The secret value. Callers must not log it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for EnvValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EnvValue(<redacted>)")
    }
}

impl TryFrom<String> for EnvValue {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<EnvValue> for String {
    fn from(value: EnvValue) -> Self {
        value.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvVar {
    pub name: EnvName,
    pub value: EnvValue,
}

/// Resource limits every app container gets. There is no "unlimited".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub memory_mib: u32,
    /// CPU in thousandths of a core (1000 = one core).
    pub cpu_millis: u32,
    pub pids: u32,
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
    fn image_refs() {
        for ok in [
            "nginx",
            "nginx:1.27-alpine",
            "nginxinc/nginx-unprivileged:alpine",
            "ghcr.io/acme/web:v1.2.3",
            "registry.example.com:5000/team/app",
            "docker.io/library/redis@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "my_org/app__x.y-z:latest",
        ] {
            assert!(ImageRef::parse(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "Nginx",
            "nginx:",
            "nginx:-bad",
            "127.0.0.1:5000/app",
            "169.254.169.254/app",
            "localhost:5000/app",
            "metadata.google.internal/app",
            "registry.example.com:99999/app",
            "app/../etc",
            "app//x",
            "-app",
            "app@sha256:short",
            "app@md5:0123",
            "app name",
            "app;rm -rf",
            "app\\x",
        ] {
            assert!(ImageRef::parse(bad).is_err(), "{bad}");
        }
        let r = ImageRef::parse("ghcr.io/acme/web:v1").unwrap();
        assert_eq!(r.repository(), "ghcr.io/acme/web");
        assert_eq!(r.tag(), Some("v1"));
        assert!(!r.is_pinned());
        let d = ImageDigest::parse(&format!("sha256:{}", "a".repeat(64))).unwrap();
        let p = r.pinned_to(&d);
        assert!(p.is_pinned());
        assert_eq!(
            p.as_str(),
            format!("ghcr.io/acme/web@sha256:{}", "a".repeat(64))
        );
        assert_eq!(ImageRef::parse(p.as_str()).unwrap(), p);
    }

    #[test]
    fn env_names_and_values() {
        assert!(EnvName::parse("DATABASE_URL").is_ok());
        assert!(EnvName::parse("_X1").is_ok());
        for bad in ["", "1X", "lower", "A-B", "A B", "A=B"] {
            assert!(EnvName::parse(bad).is_err(), "{bad}");
        }
        assert!(EnvValue::parse("postgres://u:p@db/x?a=b&c").is_ok());
        assert!(EnvValue::parse("a\u{0}b").is_err());
        assert!(EnvValue::parse(&"x".repeat(EnvValue::MAX_LEN + 1)).is_err());
        let v = EnvValue::parse("hunter2").unwrap();
        assert!(!format!("{v:?}").contains("hunter2"));
    }

    #[test]
    fn upstream_rejects_unknown_fields() {
        let r: Result<Upstream, _> =
            serde_json::from_str(r#"{"kind":"loopback","port":3000,"host":"0.0.0.0"}"#);
        assert!(r.is_err());
    }
}
