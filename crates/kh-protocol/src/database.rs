//! An app's own database server (ADR-0019, ADR-0027) and its Redis. The
//! helper fixes the user, the database name, the paths and the server's
//! options; a request only says for which app, with which password and how
//! much memory.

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

/// Which database server an app has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseEngine {
    #[default]
    Postgres,
    Mariadb,
}

impl DatabaseEngine {
    pub const ALL: [Self; 2] = [Self::Postgres, Self::Mariadb];

    /// As it is stored and labelled. Also the repository of the official
    /// image, the only one that runs as this engine.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Mariadb => "mariadb",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.as_str() == raw)
    }

    /// What the panel pulls. A new major version of PostgreSQL cannot read
    /// the files of an older one, and MariaDB cannot go back, so these must
    /// not change for databases that exist.
    pub fn image(self) -> &'static str {
        match self {
            Self::Postgres => "postgres:18-alpine",
            // A long-term support release.
            Self::Mariadb => "mariadb:12.3",
        }
    }

    pub fn port(self) -> u16 {
        match self {
            Self::Postgres => 5432,
            Self::Mariadb => 3306,
        }
    }

    /// How its dumps end: PostgreSQL's own format, or SQL statements.
    pub fn dump_extension(self) -> &'static str {
        match self {
            Self::Postgres => "dump",
            Self::Mariadb => "sql",
        }
    }
}

/// Starts the app's database, replacing the container of an earlier
/// request. Its data is in a volume of its own and stays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunDatabase {
    pub app: AppName,
    pub engine: DatabaseEngine,
    /// The official image of that engine, pinned by digest.
    pub image: ImageRef,
    /// Only used when the volume is empty; a database that exists keeps
    /// the password it was made with.
    pub password: DbPassword,
    pub memory_mib: u32,
}

impl RunDatabase {
    pub const MEMORY_MIB: std::ops::RangeInclusive<u32> = 128..=16_384;
    /// How the app reaches it, on the app's own network only.
    pub const HOST: &'static str = "db";
    /// Name of both the user and the database.
    pub const USER: &'static str = "app";
}

/// Starts the app's Redis, replacing the container of an earlier request.
/// It keeps everything in memory: what it held is gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunCache {
    pub app: AppName,
    /// The official `redis` image, pinned by digest.
    pub image: ImageRef,
    pub password: DbPassword,
    /// Limit of the container. Redis itself uses three quarters of it.
    pub memory_mib: u32,
}

impl RunCache {
    pub const MEMORY_MIB: std::ops::RangeInclusive<u32> = 32..=16_384;
    /// What the panel pulls. Nothing is kept, so any version will do.
    pub const IMAGE: &'static str = "redis:8-alpine";
    pub const REPOSITORY: &'static str = "redis";
    /// How the app reaches it, on the app's own network only.
    pub const HOST: &'static str = "redis";
    pub const PORT: u16 = 6379;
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
    fn the_images_are_valid_references() {
        for engine in DatabaseEngine::ALL {
            let image = ImageRef::parse(engine.image()).unwrap();
            assert_eq!(image.repository(), engine.as_str());
            assert_eq!(DatabaseEngine::parse(engine.as_str()), Some(engine));
        }
        let image = ImageRef::parse(RunCache::IMAGE).unwrap();
        assert_eq!(image.repository(), RunCache::REPOSITORY);
    }
}
