//! An app's own PostgreSQL server (ADR-0019). The helper fixes the user,
//! the database name, the paths and the server's options; a request only
//! says for which app, with which password and how much memory.

use serde::{Deserialize, Serialize};

use crate::{AppName, ImageRef};

/// Password of the database user: 32 to 64 lowercase hex digits, so it
/// needs no quoting in a URL. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DbPassword(String);

impl DbPassword {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let hex = raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if hex && (32..=64).contains(&raw.len()) {
            Ok(Self(raw.to_owned()))
        } else {
            Err("invalid database password".to_owned())
        }
    }

    /// The secret value. Callers must not log it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for DbPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DbPassword(<redacted>)")
    }
}

impl TryFrom<String> for DbPassword {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<DbPassword> for String {
    fn from(value: DbPassword) -> Self {
        value.0
    }
}

/// Starts the app's database, replacing the container of an earlier
/// request. Its data is in a volume of its own and stays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunDatabase {
    pub app: AppName,
    /// The official `postgres` image, pinned by digest.
    pub image: ImageRef,
    /// Only used when the volume is empty; a database that exists keeps
    /// the password it was made with.
    pub password: DbPassword,
    pub memory_mib: u32,
}

impl RunDatabase {
    pub const MEMORY_MIB: std::ops::RangeInclusive<u32> = 128..=16_384;
    /// What the panel pulls. A new major version cannot read the files of
    /// an older one, so this must not change for databases that exist.
    pub const IMAGE: &'static str = "postgres:18-alpine";
    /// How the app reaches it, on the app's own network only.
    pub const HOST: &'static str = "db";
    pub const PORT: u16 = 5432;
    /// Name of both the user and the database.
    pub const USER: &'static str = "app";
}

/// Reads a piece of the newest dump `database.dump` made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadDump {
    pub app: AppName,
    pub offset: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_hex_and_never_printed() {
        let raw = "0123456789abcdef".repeat(2);
        let p = DbPassword::parse(&raw).unwrap();
        assert_eq!(p.expose(), raw);
        assert!(!format!("{p:?}").contains("0123"));
        let long = "a".repeat(65);
        for bad in [
            "",
            "abc",
            long.as_str(),
            &raw.to_uppercase(),
            "0123456789abcdef0123456789abcde'",
            "0123456789abcdef0123456789abcde\n",
        ] {
            assert!(DbPassword::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_image_is_a_valid_reference() {
        let image = ImageRef::parse(RunDatabase::IMAGE).unwrap();
        assert_eq!(image.repository(), "postgres");
    }
}
