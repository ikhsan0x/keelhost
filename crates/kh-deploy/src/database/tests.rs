#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;

use kh_protocol::{ErrorCode, FileVersion, HexBytes};
use kh_store::apps::{AppLimits, NewApp};

use super::*;

fn store() -> (Arc<Store>, MasterKey) {
    let store = Arc::new(Store::open_in_memory().unwrap());
    for slug in ["blog", "shop"] {
        let app = NewApp {
            slug,
            source_json: "{}",
            internal_port: 80,
            limits: AppLimits::default(),
            domains: &[],
            volume: None,
        };
        store.create_app(&app, 1).unwrap();
        store.put_database(slug, "postgres", 1024, 256, 1).unwrap();
    }
    // What MariaDB dumps is SQL, and is named so.
    store.delete_database("shop").unwrap();
    store.put_database("shop", "mariadb", 1024, 256, 1).unwrap();
    (store, MasterKey::generate().unwrap())
}

#[test]
fn an_app_finds_its_database_once_it_runs() {
    let (store, key) = store();
    let made = password(&store, &key, "blog", 1).unwrap();
    assert_eq!(password(&store, &key, "blog", 2).unwrap(), made);
    assert_ne!(password(&store, &key, "shop", 2).unwrap(), made);

    let mine = EnvVar {
        name: EnvName::parse("PGUSER").unwrap(),
        value: EnvValue::parse("me").unwrap(),
    };
    let mut env = vec![mine.clone()];
    add_connection(&mut env, &store, &key, "blog").unwrap();
    assert_eq!(env.len(), 1, "not started yet");
    store.set_database_started("blog", 1).unwrap();
    add_connection(&mut env, &store, &key, "blog").unwrap();
    let get = |name: &str| {
        let mut found = env.iter().filter(|e| e.name.as_str() == name);
        let value = found.next().unwrap().value.expose().to_owned();
        assert!(found.next().is_none(), "{name} twice");
        value
    };
    let url = format!("postgres://app:{}@db:5432/app", made.expose());
    assert_eq!(get("DATABASE_URL"), url);
    assert_eq!(get("DB_URL"), url);
    assert_eq!(get("PGPASSWORD"), made.expose());
    assert_eq!(get("PGHOST"), "db");
    assert_eq!(get("PGUSER"), "me", "the owner's own value wins");

    // The data outlives the database, so the password does too.
    store.delete_app("blog").unwrap();
    assert_eq!(password(&store, &key, "blog", 3).unwrap(), made);
}

/// Hands out `bytes` in pieces of 4; refuses to dump `shop`.
struct Dumps {
    bytes: Vec<u8>,
    /// The version changes from this offset on.
    replaced_at: Mutex<u64>,
}

impl Helper for Dumps {
    async fn call(&self, op: Operation) -> Result<OkDetail, HelperError> {
        match op {
            Operation::DatabaseDump(a) if a.app.as_str() == "shop" => Err(HelperError::Refused {
                op: "database.dump",
                code: ErrorCode::Conflict,
                message: "the database is not running".into(),
            }),
            Operation::DatabaseDump(_) => Ok(OkDetail::DatabaseDumped {
                size: self.bytes.len() as u64,
            }),
            Operation::DatabaseReadDump(r) => {
                let from = usize::try_from(r.offset).unwrap();
                let to = self.bytes.len().min(from + 4);
                let new = r.offset >= *self.replaced_at.lock().unwrap();
                let version = if new { "2-2" } else { "1-1" };
                Ok(OkDetail::FileChunk {
                    data: HexBytes(self.bytes[from..to].to_vec()),
                    size: self.bytes.len() as u64,
                    version: FileVersion::parse(version).unwrap(),
                })
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_backup_gets_every_dump_it_can() {
    let (store, _) = store();
    for slug in ["blog", "shop"] {
        store.set_database_started(slug, 1).unwrap();
    }
    let helper = Arc::new(Dumps {
        bytes: b"PGDMP-1234".to_vec(),
        replaced_at: Mutex::new(u64::MAX),
    });
    let dumper = Dumper {
        store: store.clone(),
        helper: helper.clone(),
        clock: Arc::new(|| 7),
    };
    let dir = tempfile::tempdir().unwrap();
    let problems = dumper.dump_all(dir.path()).await;
    assert_eq!(problems.len(), 1);
    assert!(problems[0].starts_with("shop: "), "{problems:?}");
    let copy = std::fs::read(dir.path().join("blog.dump")).unwrap();
    assert_eq!(copy, b"PGDMP-1234");
    assert!(!dir.path().join("shop.sql").exists());
    let row = store.database("blog").unwrap().unwrap();
    assert_eq!((row.dumped_at, row.dump_bytes), (Some(7), Some(10)));
    let row = store.database("shop").unwrap().unwrap();
    assert!(row.dump_error.unwrap().contains("not running"));

    // Replaced half way: no mix of two dumps.
    *helper.replaced_at.lock().unwrap() = 4;
    let dir = tempfile::tempdir().unwrap();
    let problems = dumper.dump_all(dir.path()).await;
    assert!(problems[0].contains("replaced"), "{problems:?}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
