//! Validation for the off-site backup target.
//!
//! Backups go to an S3-compatible bucket (Amazon S3, Cloudflare R2,
//! Backblaze B2, MinIO, ...) through restic. Every value here ends up on a
//! `restic` command line or in its environment, so the rules are strict:
//! an `https://` endpoint on a public DNS name, plain bucket and prefix
//! names, and no option-looking values.

use serde::{Deserialize, Serialize};

use crate::CoreError;
use crate::source::valid_public_host;

fn bad(msg: impl Into<String>) -> CoreError {
    CoreError::InvalidBackup(msg.into())
}

/// The non-secret half of a backup target. The secret access key and the
/// repository password are stored sealed, apart from this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "TargetFields", into = "TargetFields")]
pub struct BackupTarget {
    host: String,
    port: u16,
    bucket: String,
    prefix: Option<String>,
    region: Option<String>,
    access_key_id: String,
}

/// The stored and wire form of a [`BackupTarget`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetFields {
    /// `https://host[:port]`, for example
    /// `https://<account>.r2.cloudflarestorage.com`.
    pub endpoint: String,
    pub bucket: String,
    /// Folder inside the bucket; use one per server.
    pub prefix: Option<String>,
    /// Region name, when the provider needs one (`auto` on R2).
    pub region: Option<String>,
    pub access_key_id: String,
}

impl TryFrom<TargetFields> for BackupTarget {
    type Error = CoreError;
    fn try_from(f: TargetFields) -> Result<Self, CoreError> {
        BackupTarget::new(f)
    }
}

impl From<BackupTarget> for TargetFields {
    fn from(t: BackupTarget) -> Self {
        TargetFields {
            endpoint: t.endpoint(),
            bucket: t.bucket,
            prefix: t.prefix,
            region: t.region,
            access_key_id: t.access_key_id,
        }
    }
}

fn blank_to_none(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

impl BackupTarget {
    pub fn new(f: TargetFields) -> Result<Self, CoreError> {
        let (host, port) = parse_endpoint(f.endpoint.trim())?;
        let bucket = f.bucket.trim().to_owned();
        check_bucket(&bucket)?;
        let prefix = blank_to_none(f.prefix).map(|p| p.trim_matches('/').to_owned());
        if let Some(p) = &prefix {
            check_prefix(p)?;
        }
        let region = blank_to_none(f.region);
        if let Some(r) = &region {
            check_region(r)?;
        }
        let access_key_id = f.access_key_id.trim().to_owned();
        check_key_text("access key ID", &access_key_id, 128)?;
        Ok(Self {
            host,
            port,
            bucket,
            prefix,
            region,
            access_key_id,
        })
    }

    /// The DNS name to resolve (lowercase, never an IP literal).
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn endpoint(&self) -> String {
        if self.port == 443 {
            format!("https://{}", self.host)
        } else {
            format!("https://{}:{}", self.host, self.port)
        }
    }

    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    pub fn prefix(&self) -> Option<&str> {
        self.prefix.as_deref()
    }

    pub fn region(&self) -> Option<&str> {
        self.region.as_deref()
    }

    pub fn access_key_id(&self) -> &str {
        &self.access_key_id
    }

    /// restic's repository string: `s3:https://host[:port]/bucket[/prefix]`.
    pub fn repository(&self) -> String {
        match &self.prefix {
            Some(p) => format!("s3:{}/{}/{p}", self.endpoint(), self.bucket),
            None => format!("s3:{}/{}", self.endpoint(), self.bucket),
        }
    }
}

fn parse_endpoint(raw: &str) -> Result<(String, u16), CoreError> {
    let err = || bad(format!("invalid endpoint {raw:?}: use https://host[:port]"));
    if raw.len() > 300 || !raw.is_ascii() {
        return Err(err());
    }
    let rest = raw
        .strip_prefix("https://")
        .ok_or_else(|| bad("the endpoint must start with https://"))?;
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.contains('@') {
        return Err(bad("the endpoint may not contain credentials"));
    }
    if authority.contains(['/', '?', '#']) {
        return Err(bad(
            "the endpoint is only the server (https://host); put the bucket and folder in their own fields",
        ));
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => {
            let port: u16 = p
                .parse()
                .ok()
                .filter(|n| *n > 0 && p.bytes().all(|b| b.is_ascii_digit()))
                .ok_or_else(err)?;
            (h, port)
        }
        None => (authority, 443),
    };
    let host = host.to_ascii_lowercase();
    if !valid_public_host(&host) {
        return Err(bad(format!(
            "{host:?} is not a public DNS name; IP addresses and local names are not allowed"
        )));
    }
    Ok((host, port))
}

/// S3 bucket naming rules: 3-63 of `[a-z0-9.-]`, starting and ending
/// with a letter or digit, no `..`.
fn check_bucket(b: &str) -> Result<(), CoreError> {
    let ok = (3..=63).contains(&b.len())
        && b.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.' || c == b'-')
        && b.starts_with(|c: char| c.is_ascii_alphanumeric())
        && b.ends_with(|c: char| c.is_ascii_alphanumeric())
        && !b.contains("..");
    if ok {
        Ok(())
    } else {
        Err(bad(format!(
            "invalid bucket name {b:?}: use 3-63 lowercase letters, digits, dots and hyphens"
        )))
    }
}

/// Folder inside the bucket: segments of `[A-Za-z0-9._-]`, separated by
/// `/`, none of them `.` or `..`.
fn check_prefix(p: &str) -> Result<(), CoreError> {
    let ok = p.len() <= 200
        && p.split('/').all(|seg| {
            !seg.is_empty()
                && seg != "."
                && seg != ".."
                && !seg.starts_with('-')
                && seg
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        });
    if ok {
        Ok(())
    } else {
        Err(bad(format!(
            "invalid folder {p:?}: use letters, digits, dots, dashes and underscores, separated by /"
        )))
    }
}

fn check_region(r: &str) -> Result<(), CoreError> {
    let ok = (1..=32).contains(&r.len())
        && !r.starts_with('-')
        && r.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
    if ok {
        Ok(())
    } else {
        Err(bad(format!("invalid region {r:?}")))
    }
}

/// Access keys: printable ASCII without spaces.
fn check_key_text(what: &str, v: &str, max: usize) -> Result<(), CoreError> {
    if v.is_empty() || v.len() > max || !v.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(bad(format!("the {what} does not look right")));
    }
    Ok(())
}

pub fn check_secret_access_key(v: &str) -> Result<(), CoreError> {
    check_key_text("secret access key", v, 256)
}

/// The repository password. It encrypts every backup and is needed to
/// restore on a new server, so it must be long; the panel never shows it
/// again.
pub fn check_password(v: &str) -> Result<(), CoreError> {
    let chars = v.chars().count();
    if !(Retention::MIN_PASSWORD_CHARS..=256).contains(&chars) {
        return Err(bad(format!(
            "the repository password needs {} to 256 characters",
            Retention::MIN_PASSWORD_CHARS
        )));
    }
    if v.chars().any(char::is_control) || v.trim() != v {
        return Err(bad(
            "the repository password may not contain control characters or start or end with a space",
        ));
    }
    Ok(())
}

/// How many snapshots `restic forget` keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retention {
    pub daily: u16,
    pub weekly: u16,
    pub monthly: u16,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            daily: 7,
            weekly: 4,
            monthly: 6,
        }
    }
}

impl Retention {
    pub const MAX: u16 = 400;
    pub const MIN_PASSWORD_CHARS: usize = 16;

    pub fn check(&self) -> Result<(), CoreError> {
        let all = [self.daily, self.weekly, self.monthly];
        if all.iter().any(|n| *n > Self::MAX) {
            return Err(bad(format!("keep at most {} of each", Self::MAX)));
        }
        if all.iter().all(|n| *n == 0) {
            return Err(bad("keep at least one snapshot"));
        }
        Ok(())
    }
}

/// The backup schedule: one backup a day when enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub enabled: bool,
    pub retention: Retention,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(endpoint: &str, bucket: &str, prefix: Option<&str>) -> TargetFields {
        TargetFields {
            endpoint: endpoint.into(),
            bucket: bucket.into(),
            prefix: prefix.map(Into::into),
            region: None,
            access_key_id: "AKIAEXAMPLE".into(),
        }
    }

    #[test]
    fn accepts_r2_s3_and_custom_ports() {
        let t = BackupTarget::new(fields(
            "https://0123abcd.r2.cloudflarestorage.com/",
            "kh-backups",
            Some("/vps-1/"),
        ))
        .unwrap();
        assert_eq!(
            t.repository(),
            "s3:https://0123abcd.r2.cloudflarestorage.com/kh-backups/vps-1"
        );
        let t = BackupTarget::new(fields("https://S3.Example.com:9000", "b.1-x", None)).unwrap();
        assert_eq!(t.host(), "s3.example.com");
        assert_eq!(t.repository(), "s3:https://s3.example.com:9000/b.1-x");
        // The stored form round-trips through serde with validation.
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<BackupTarget>(&json).unwrap(), t);
    }

    #[test]
    fn refuses_unsafe_targets() {
        for (endpoint, bucket, prefix) in [
            ("http://s3.example.com", "bucket", None),
            ("https://user:pw@s3.example.com", "bucket", None),
            ("https://127.0.0.1", "bucket", None),
            ("https://localhost:9000", "bucket", None),
            ("https://minio.internal", "bucket", None),
            ("https://s3.example.com/bucket", "bucket", None),
            ("https://s3.example.com?x=1", "bucket", None),
            ("https://s3.example.com:0", "bucket", None),
            ("https://s3.example.com", "Bucket", None),
            ("https://s3.example.com", "-bucket", None),
            ("https://s3.example.com", "a..b", None),
            ("https://s3.example.com", "bucket", Some("a/../b")),
            ("https://s3.example.com", "bucket", Some("a//b")),
            ("https://s3.example.com", "bucket", Some("-o")),
            ("https://s3.example.com", "bucket", Some("a b")),
        ] {
            assert!(
                BackupTarget::new(fields(endpoint, bucket, prefix)).is_err(),
                "{endpoint} {bucket} {prefix:?}"
            );
        }
        let mut f = fields("https://s3.example.com", "bucket", None);
        f.region = Some("us east".into());
        assert!(BackupTarget::new(f).is_err());
        let mut f = fields("https://s3.example.com", "bucket", None);
        f.access_key_id = "has space".into();
        assert!(BackupTarget::new(f).is_err());
        // A stored value is validated again when read back.
        let bad_json = r#"{"endpoint":"https://10.0.0.1","bucket":"b12","prefix":null,"region":null,"access_key_id":"k"}"#;
        assert!(serde_json::from_str::<BackupTarget>(bad_json).is_err());
    }

    #[test]
    fn passwords_and_retention() {
        assert!(check_password("short").is_err());
        assert!(check_password(" leading space password").is_err());
        assert!(check_password("line\nbreak in the password").is_err());
        assert!(check_password("correct horse battery staple").is_ok());
        assert!(check_secret_access_key("abc/DEF+123").is_ok());
        assert!(check_secret_access_key("").is_err());
        assert!(Retention::default().check().is_ok());
        let none = Retention {
            daily: 0,
            weekly: 0,
            monthly: 0,
        };
        assert!(none.check().is_err());
        let huge = Retention {
            daily: 1000,
            ..Retention::default()
        };
        assert!(huge.check().is_err());
    }
}
