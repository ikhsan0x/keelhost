//! What the panel knows about app databases (ADR-0019): the password, the
//! variables an app finds its database with, and dumps.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use kh_jobs::{Clock, Failure};
use kh_protocol::{
    AppName, AppRef, DbPassword, EnvName, EnvValue, EnvVar, OkDetail, Operation, ReadDump,
    RunDatabase,
};
use kh_secrets::MasterKey;
use kh_store::Store;

use crate::backup::BoxFuture;
use crate::{Helper, HelperError};

const PASSWORD: &str = "password";

/// Scope under which a database's password is sealed. It outlives the
/// database, as the volume does.
pub fn db_scope(slug: &str) -> String {
    format!("db:{slug}")
}

fn fail(e: impl std::fmt::Display) -> Failure {
    Failure::permanent(format!("database password: {e}"))
}

fn stored_password(
    store: &Store,
    key: &MasterKey,
    slug: &str,
) -> Result<Option<DbPassword>, Failure> {
    let scope = db_scope(slug);
    let Some(sealed) = store.secret(&scope, PASSWORD).map_err(fail)? else {
        return Ok(None);
    };
    let plain = key.open(&scope, PASSWORD, &sealed).map_err(fail)?;
    let text = std::str::from_utf8(&plain).map_err(fail)?;
    DbPassword::parse(text).map(Some).map_err(fail)
}

/// The database's password. Made on first use, then kept.
pub(crate) fn password(
    store: &Store,
    key: &MasterKey,
    slug: &str,
    now: i64,
) -> Result<DbPassword, Failure> {
    if let Some(p) = stored_password(store, key, slug)? {
        return Ok(p);
    }
    let mut bytes = [0u8; 24];
    kh_secrets::random_bytes(&mut bytes).map_err(fail)?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let password = DbPassword::parse(&hex).map_err(fail)?;
    let scope = db_scope(slug);
    let sealed = key.seal(&scope, PASSWORD, hex.as_bytes()).map_err(fail)?;
    store
        .put_secret(&scope, PASSWORD, &sealed, now)
        .map_err(fail)?;
    Ok(password)
}

/// Adds how to reach the app's database, if it has one: `DATABASE_URL`
/// and `DB_URL`, and the variables every PostgreSQL client reads. What the owner set
/// under one of these names is left alone.
pub(crate) fn add_connection(
    env: &mut Vec<EnvVar>,
    store: &Store,
    key: &MasterKey,
    slug: &str,
) -> Result<(), Failure> {
    let row = store.database(slug).map_err(fail)?;
    if !row.is_some_and(|d| d.started_at.is_some()) {
        return Ok(());
    }
    let Some(password) = stored_password(store, key, slug)? else {
        return Ok(());
    };
    let (user, host, port) = (RunDatabase::USER, RunDatabase::HOST, RunDatabase::PORT);
    let password = password.expose();
    let url = format!("postgres://{user}:{password}@{host}:{port}/{user}");
    for (name, value) in [
        ("DATABASE_URL", url.clone()),
        // The name Laravel uses.
        ("DB_URL", url),
        ("PGHOST", host.to_owned()),
        ("PGPORT", port.to_string()),
        ("PGUSER", user.to_owned()),
        ("PGPASSWORD", password.to_owned()),
        ("PGDATABASE", user.to_owned()),
    ] {
        if env.iter().any(|e| e.name.as_str() == name) {
            continue;
        }
        env.push(EnvVar {
            name: EnvName::parse(name).map_err(fail)?,
            value: EnvValue::parse(&value).map_err(fail)?,
        });
    }
    Ok(())
}

/// Has the helper dump the app's database and records how that went.
pub(crate) async fn dump<H: Helper>(
    helper: &H,
    store: &Store,
    app: &AppName,
    now: i64,
) -> Result<u64, HelperError> {
    let op = Operation::DatabaseDump(AppRef { app: app.clone() });
    let result = match helper.call(op).await {
        Ok(OkDetail::DatabaseDumped { size }) => Ok(size),
        Ok(_) => Err(HelperError::Protocol("unexpected answer".into())),
        Err(e) => Err(e),
    };
    let message = result.as_ref().err().map(ToString::to_string);
    let outcome = match (&result, &message) {
        (Ok(size), _) => Ok(i64::try_from(*size).unwrap_or(i64::MAX)),
        (Err(_), m) => Err(m.as_deref().unwrap_or_default()),
    };
    if let Err(e) = store.record_dump(app.as_str(), outcome, now) {
        tracing::warn!(app = app.as_str(), error = %e, "could not record a dump");
    }
    result
}

/// Puts a dump of every database into a backup.
pub trait DumpAll: Send + Sync {
    /// Writes `<app>.dump` files into `dir`, which exists. Returns what
    /// went wrong, one line per database that is missing.
    fn dump_all<'a>(&'a self, dir: &'a Path) -> BoxFuture<'a, Vec<String>>;
}

/// The real [`DumpAll`], through the helper.
pub struct Dumper<H> {
    pub store: Arc<Store>,
    pub helper: Arc<H>,
    pub clock: Clock,
}

impl<H> std::fmt::Debug for Dumper<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dumper").finish_non_exhaustive()
    }
}

impl<H: Helper> Dumper<H> {
    async fn one(&self, slug: &str, dir: &Path) -> Result<(), String> {
        let app = AppName::parse(slug)?;
        dump(&*self.helper, &self.store, &app, (self.clock)())
            .await
            .map_err(|e| e.to_string())?;
        let path = dir.join(format!("{slug}.dump"));
        let copied = self.copy(&app, &path).await;
        if copied.is_err() {
            // Half a dump is worse than none.
            let _ = std::fs::remove_file(&path);
        }
        copied
    }

    async fn copy(&self, app: &AppName, path: &Path) -> Result<(), String> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| e.to_string())?;
        let (mut offset, mut first) = (0u64, None);
        loop {
            let op = Operation::DatabaseReadDump(ReadDump {
                app: app.clone(),
                offset,
            });
            let (data, size, version) = match self.helper.call(op).await {
                Ok(OkDetail::FileChunk {
                    data,
                    size,
                    version,
                }) => (data.0, size, version),
                Ok(_) => return Err("unexpected answer from the helper".into()),
                Err(e) => return Err(e.to_string()),
            };
            // Somebody asked for another dump meanwhile.
            if *first.get_or_insert_with(|| version.clone()) != version {
                return Err("the dump was replaced while it was copied".into());
            }
            file.write_all(&data).map_err(|e| e.to_string())?;
            offset += data.len() as u64;
            if offset >= size {
                return file.sync_all().map_err(|e| e.to_string());
            }
            if data.is_empty() {
                return Err("the dump ended early".into());
            }
        }
    }
}

impl<H: Helper> DumpAll for Dumper<H> {
    fn dump_all<'a>(&'a self, dir: &'a Path) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            let slugs = match self.store.started_databases() {
                Ok(s) => s,
                Err(e) => return vec![e.to_string()],
            };
            let mut problems = Vec::new();
            for slug in slugs {
                if let Err(e) = self.one(&slug, dir).await {
                    tracing::warn!(app = slug, error = %e, "database left out of the backup");
                    problems.push(format!("{slug}: {e}"));
                }
            }
            problems
        })
    }
}

#[cfg(test)]
#[path = "database/tests.rs"]
mod tests;
