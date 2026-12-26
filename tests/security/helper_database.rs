//! Security regression tests for app databases and Redis (ADR-0019,
//! ADR-0027): only the official images, no port, only the database's own
//! volume, and a dump that is either whole or refused.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use keelhost_tests::{FAKE_BUILD_ID, Harness, VolumeEnv};
use kh_protocol::{
    AppName, AppRef, DatabaseEngine, DbPassword, ErrorCode, ImageRef, ListDir, OkDetail, Operation,
    Outcome, ReadDump, Request, RunCache, RunDatabase, VolumePath,
};
use serde_json::{Value, json};

const PINNED: &str =
    "postgres@sha256:1111111111111111111111111111111111111111111111111111111111111111";

fn blog() -> AppName {
    AppName::parse("blog").unwrap()
}

fn database() -> RunDatabase {
    RunDatabase {
        app: blog(),
        engine: DatabaseEngine::Postgres,
        image: ImageRef::parse(PINNED).unwrap(),
        password: DbPassword::parse(&"5ec2e7".repeat(6)).unwrap(),
        memory_mib: 256,
    }
}

fn mariadb() -> RunDatabase {
    RunDatabase {
        engine: DatabaseEngine::Mariadb,
        image: ImageRef::parse(&PINNED.replace("postgres", "mariadb")).unwrap(),
        ..database()
    }
}

fn cache() -> RunCache {
    RunCache {
        app: blog(),
        image: ImageRef::parse(&PINNED.replace("postgres", "redis")).unwrap(),
        password: database().password,
        memory_mib: 64,
    }
}

/// A helper whose databases answer at once.
fn setup() -> VolumeEnv {
    let env = VolumeEnv::start();
    env.h.docker.state.lock().unwrap().health = Some("healthy");
    env
}

fn call(h: &Harness, op: Operation) -> Result<OkDetail, (ErrorCode, String)> {
    match h.call(&Request::new(5, op)).unwrap().outcome {
        Outcome::Ok(detail) => Ok(detail),
        Outcome::Err { code, message } => Err((code, message)),
    }
}

fn running(h: &Harness) -> Vec<String> {
    let st = h.docker.state.lock().unwrap();
    st.containers.keys().cloned().collect()
}

fn dump(h: &Harness) -> Result<OkDetail, (ErrorCode, String)> {
    call(h, Operation::DatabaseDump(AppRef { app: blog() }))
}

#[test]
fn only_the_pinned_official_image_runs_as_a_database() {
    let env = setup();
    let h = &env.h;
    env.mounted("blog.db", 2);
    let digest = PINNED.split_once('@').unwrap().1;
    let image = |repo: &str| ImageRef::parse(&format!("{repo}@{digest}")).unwrap();
    let mut bad = vec![
        ImageRef::parse("postgres:18-alpine").unwrap(),
        image("evil/postgres"),
        image("ghcr.io/library/postgres"),
        image("docker.io/evil/postgres"),
        image("postgres-x"),
        // The engine and the image must agree.
        image("mariadb"),
    ];
    bad.push(ImageRef::parse(&format!("keelhost.invalid/blog@{FAKE_BUILD_ID}")).unwrap());
    for image in bad {
        let name = image.as_str().to_owned();
        let req = RunDatabase {
            image,
            ..database()
        };
        let (code, _) = call(h, Operation::DatabaseRun(req)).unwrap_err();
        assert_eq!(code, ErrorCode::InvariantViolation, "{name}");
    }
    for change in [
        RunDatabase {
            memory_mib: 0,
            ..database()
        },
        RunDatabase {
            memory_mib: 1 << 20,
            ..database()
        },
        RunDatabase {
            app: AppName::parse("caddy").unwrap(),
            ..database()
        },
    ] {
        let (code, _) = call(h, Operation::DatabaseRun(change)).unwrap_err();
        assert_eq!(code, ErrorCode::InvariantViolation);
    }
    assert!(h.docker.requests().is_empty());
    let req = RunDatabase {
        image: image("docker.io/library/postgres"),
        ..database()
    };
    assert!(call(h, Operation::DatabaseRun(req)).is_ok());
}

#[test]
fn a_request_cannot_say_more_than_the_type_allows() {
    let body = |extra: &str, password: &str| {
        format!(
            r#"{{"version":14,"id":1,"op":{{"name":"database.run","args":{{"app":"blog","engine":"postgres","image":"{PINNED}","password":"{password}","memory_mib":256{extra}}}}}}}"#
        )
    };
    let ok = |json: String| kh_protocol::decode_request(json.as_bytes()).is_ok();
    let password = "ab".repeat(16);
    assert!(ok(body("", &password)));
    for extra in [
        r#","host_port":5432"#,
        r#","command":["sh"]"#,
        r#","env":[]"#,
        r#","volume":"/etc""#,
        r#","options":["--skip-grant-tables"]"#,
    ] {
        assert!(!ok(body(extra, &password)), "{extra}");
    }
    assert!(!ok(body("", "short")));
    assert!(!ok(body("", &"' or 1=1 --".repeat(4))));
}

#[test]
fn the_database_gets_its_own_volume_and_no_port() {
    let env = setup();
    let h = &env.h;
    // The app's volume is no substitute for the database's.
    env.mounted("blog", 1);
    assert!(call(h, Operation::DatabaseRun(database())).is_err());
    assert!(running(h).is_empty());

    env.mounted("blog.db", 2);
    call(h, Operation::DatabaseRun(database())).unwrap();
    assert_eq!(running(h), ["kh-db-blog"]);
    let create: Value = {
        let st = h.docker.state.lock().unwrap();
        st.containers["kh-db-blog"].0.clone()
    };
    let hc = &create["HostConfig"];
    let source = hc["Mounts"][0]["Source"].as_str().unwrap();
    assert!(source.ends_with("/mnt/blog.db/data"), "{source}");
    assert_eq!(hc["Mounts"].as_array().unwrap().len(), 1);
    assert_eq!(hc["PortBindings"], json!({}));
    assert_eq!(hc["NetworkMode"], "kh-net-blog");
    assert_eq!(create["User"], "70:70");

    // It is no app deployment to the monitor, and its files are not
    // reachable through the app's file manager.
    let Ok(OkDetail::ContainerStats { containers, .. }) = call(h, Operation::DockerStats) else {
        panic!("expected stats");
    };
    assert!(containers.is_empty());
    std::fs::write(std::path::Path::new(source).join("secret"), "x").unwrap();
    let list = ListDir {
        app: blog(),
        path: VolumePath::root(),
        offset: 0,
    };
    let Ok(OkDetail::DirListed { entries, .. }) = call(h, Operation::VolumeListDir(list)) else {
        panic!("expected a listing");
    };
    assert!(entries.is_empty(), "{entries:?}");
}

#[test]
fn a_weakened_or_foreign_container_is_never_used() {
    let env = setup();
    let h = &env.h;
    env.mounted("blog.db", 2);
    h.docker.state.lock().unwrap().tamper = Some(("ReadonlyRootfs".into(), json!(false)));
    let (code, _) = call(h, Operation::DatabaseRun(database())).unwrap_err();
    assert_eq!(code, ErrorCode::Upstream);
    assert!(running(h).is_empty());

    h.docker.state.lock().unwrap().tamper = None;
    h.docker.add_foreign_container("kh-db-blog");
    let app = || AppRef { app: blog() };
    for op in [
        Operation::DatabaseRun(database()),
        Operation::DatabaseStatus(app()),
        Operation::DatabaseDump(app()),
        Operation::DatabaseRemove(app()),
    ] {
        let name = op.name();
        let (code, _) = call(h, op).unwrap_err();
        assert_eq!(code, ErrorCode::Conflict, "{name}");
    }
    assert_eq!(running(h), ["kh-db-blog"], "it was left alone");
}

#[test]
fn the_password_does_not_come_back_in_a_status() {
    let env = setup();
    let h = &env.h;
    env.mounted("blog.db", 2);
    call(h, Operation::DatabaseRun(database())).unwrap();
    let status = || call(h, Operation::DatabaseStatus(AppRef { app: blog() })).unwrap();
    {
        let mut st = h.docker.state.lock().unwrap();
        let line = format!("t password {}\n", database().password.expose());
        st.logs.insert("kh-db-blog".into(), vec![(2, line)]);
    }
    assert!(matches!(
        status(),
        OkDetail::DatabaseStatus { ready: true, ref lines, .. } if lines.is_empty()
    ));
    h.docker.state.lock().unwrap().health = Some("starting");
    let OkDetail::DatabaseStatus { ready, lines, .. } = status() else {
        panic!("expected a status");
    };
    assert!(!ready);
    assert!(lines[0].text.contains("[POSTGRES_PASSWORD]"), "{lines:?}");
}

#[test]
fn a_dump_is_whole_or_refused_and_goes_with_the_database() {
    let env = setup();
    let h = &env.h;
    env.mounted("blog.db", 2);
    let read = |offset| {
        call(
            h,
            Operation::DatabaseReadDump(ReadDump {
                app: blog(),
                offset,
            }),
        )
    };
    assert_eq!(dump(h).unwrap_err().0, ErrorCode::Conflict, "none runs");
    call(h, Operation::DatabaseRun(database())).unwrap();
    assert_eq!(read(0).unwrap_err().0, ErrorCode::NotFound);

    let bytes: Vec<u8> = (0..40_000u32).map(|n| (n % 256) as u8).collect();
    h.docker.state.lock().unwrap().exec = (bytes.clone(), Some(0));
    assert_eq!(dump(h), Ok(OkDetail::DatabaseDumped { size: 40_000 }));
    let whole = || {
        let mut got = Vec::new();
        while let Ok(OkDetail::FileChunk { data, .. }) = read(got.len() as u64) {
            if data.0.is_empty() {
                break;
            }
            got.extend(data.0);
        }
        got
    };
    assert_eq!(whole(), bytes);

    // pg_dump failed, or its output broke off: the last good one stays.
    for (code, want) in [(Some(1), "code 1"), (None, "broke off")] {
        h.docker.state.lock().unwrap().exec = (vec![7; 10], code);
        let (_, message) = dump(h).unwrap_err();
        assert!(message.contains(want), "{message}");
        assert_eq!(whole(), bytes);
    }
    // Fixed words only: the request had no say in what runs.
    let exec = h
        .docker
        .requests()
        .into_iter()
        .find(|r| r.path.ends_with("/exec"));
    let exec: Value = serde_json::from_str(&exec.unwrap().body).unwrap();
    assert_eq!(exec["Cmd"][0], "pg_dump");
    assert_eq!(exec.get("Privileged"), None);

    let removed = call(h, Operation::DatabaseRemove(AppRef { app: blog() })).unwrap();
    assert_eq!(removed, OkDetail::AppRemoved { existed: true });
    assert!(running(h).is_empty());
    assert_eq!(read(0).unwrap_err().0, ErrorCode::NotFound);
}

#[test]
fn mariadb_gets_the_same_walls_and_its_own_dump_program() {
    let env = setup();
    let h = &env.h;
    let wrong = RunDatabase {
        engine: DatabaseEngine::Mariadb,
        ..database()
    };
    let (code, _) = call(h, Operation::DatabaseRun(wrong)).unwrap_err();
    assert_eq!(code, ErrorCode::InvariantViolation);
    env.mounted("blog.db", 2);
    call(h, Operation::DatabaseRun(mariadb())).unwrap();
    assert_eq!(running(h), ["kh-db-blog"], "in place of any other engine");
    let create: Value = {
        let st = h.docker.state.lock().unwrap();
        st.containers["kh-db-blog"].0.clone()
    };
    let hc = &create["HostConfig"];
    assert_eq!(create["User"], "999:999");
    assert_eq!(hc["PortBindings"], json!({}));
    assert_eq!(hc["CapDrop"], json!(["ALL"]));
    assert_eq!(hc["ReadonlyRootfs"], json!(true));

    h.docker.state.lock().unwrap().exec = (b"-- SQL".to_vec(), Some(0));
    assert_eq!(dump(h), Ok(OkDetail::DatabaseDumped { size: 6 }));
    let mut requests = h.docker.requests().into_iter();
    let exec = requests.rfind(|r| r.path.ends_with("/exec"));
    let exec = exec.unwrap().body;
    assert!(exec.contains("mariadb-dump") && !exec.contains("pg_dump"));
    let password = mariadb().password;
    assert!(!exec.contains(password.expose()));

    // Neither does the password come back in what it logs.
    let mut st = h.docker.state.lock().unwrap();
    let line = format!("t password {}\n", password.expose());
    st.logs.insert("kh-db-blog".into(), vec![(2, line)]);
    st.health = Some("starting");
    drop(st);
    let op = Operation::DatabaseStatus(AppRef { app: blog() });
    let Ok(OkDetail::DatabaseStatus { lines, .. }) = call(h, op) else {
        panic!("expected a status");
    };
    assert!(!lines[0].text.contains(password.expose()), "{lines:?}");
}

#[test]
fn a_redis_is_the_official_one_without_port_volume_or_visible_password() {
    let env = setup();
    let h = &env.h;
    let digest = PINNED.split_once('@').unwrap().1;
    for image in [
        "redis:8-alpine".to_owned(),
        format!("evil/redis@{digest}"),
        format!("ghcr.io/library/redis@{digest}"),
        PINNED.to_owned(),
    ] {
        let req = RunCache {
            image: ImageRef::parse(&image).unwrap(),
            ..cache()
        };
        let (code, _) = call(h, Operation::CacheRun(req)).unwrap_err();
        assert_eq!(code, ErrorCode::InvariantViolation, "{image}");
    }
    for memory_mib in [0, 31, 1 << 20] {
        let req = RunCache {
            memory_mib,
            ..cache()
        };
        let (code, _) = call(h, Operation::CacheRun(req)).unwrap_err();
        assert_eq!(code, ErrorCode::InvariantViolation, "{memory_mib}");
    }
    assert!(h.docker.requests().is_empty());

    call(h, Operation::CacheRun(cache())).unwrap();
    assert_eq!(running(h), ["kh-cache-blog"]);
    let create: Value = {
        let st = h.docker.state.lock().unwrap();
        st.containers["kh-cache-blog"].0.clone()
    };
    let hc = &create["HostConfig"];
    assert_eq!(hc["PortBindings"], json!({}));
    assert_eq!(hc["Mounts"], json!([]));
    assert_eq!(hc["NetworkMode"], "kh-net-blog");
    assert!(
        !create["Cmd"]
            .to_string()
            .contains(cache().password.expose())
    );
    let Ok(OkDetail::ContainerStats { containers, .. }) = call(h, Operation::DockerStats) else {
        panic!("expected stats");
    };
    assert!(containers.is_empty(), "it is no app deployment");
    let app = || AppRef { app: blog() };
    let status = call(h, Operation::CacheStatus(app())).unwrap();
    assert!(matches!(
        status,
        OkDetail::DatabaseStatus { ready: true, .. }
    ));
    let removed = call(h, Operation::CacheRemove(app())).unwrap();
    assert_eq!(removed, OkDetail::AppRemoved { existed: true });
    assert!(running(h).is_empty());

    // A container of that name that Keelhost did not make is left alone.
    h.docker.add_foreign_container("kh-cache-blog");
    for op in [
        Operation::CacheRun(cache()),
        Operation::CacheStatus(app()),
        Operation::CacheRemove(app()),
    ] {
        let name = op.name();
        let (code, _) = call(h, op).unwrap_err();
        assert_eq!(code, ErrorCode::Conflict, "{name}");
    }
    assert_eq!(running(h), ["kh-cache-blog"]);
}
