//! An app's database server and Redis against a real daemon, from the
//! official images. Clients run in containers of the same image on the app's
//! network, as the app would connect.

use kh_protocol::{
    DatabaseEngine, DbPassword, EnsureVolume, ReadDump, RunCache, RunDatabase, RunTask,
    TaskCommand, VolumeKind,
};

use super::*;

pub(super) struct Database<'a> {
    pub(super) h: &'a Harness,
    pub(super) run: RunDatabase,
}

/// Asks until the server answers.
fn wait_ready(h: &Harness, status: Operation) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match ok(h, status.clone()) {
            OkDetail::DatabaseStatus { ready: true, .. } => return,
            other => assert!(Instant::now() < deadline, "{other:?}"),
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// Pulls a tag and returns it with its digest.
pub(super) fn pulled(h: &Harness, tag: &str) -> ImageRef {
    let image = ImageRef::parse(tag).unwrap();
    let pull = PullImage {
        image: image.clone(),
    };
    let OkDetail::ImagePulled { digest } = ok(h, Operation::DockerPullImage(pull)) else {
        panic!("expected ImagePulled");
    };
    image.pinned_to(&digest)
}

/// Runs one command in a container of `image`, as a task of the app.
/// Returns its exit code and what it printed.
pub(super) fn task(
    h: &Harness,
    app: &AppName,
    image: &ImageRef,
    command: &[&str],
) -> (i32, String) {
    let task = RunTask {
        app: app.clone(),
        schedule: 1,
        image: image.clone(),
        command: TaskCommand::parse(command.iter().map(|c| (*c).to_owned()).collect()).unwrap(),
        timeout_secs: 30,
        limits: Limits {
            memory_mib: 128,
            cpu_millis: 1000,
            pids: 64,
        },
        env: vec![],
        volume: None,
    };
    let OkDetail::TaskFinished {
        exit_code, lines, ..
    } = ok(h, Operation::DockerRunTask(task))
    else {
        panic!("expected TaskFinished");
    };
    let text: Vec<_> = lines.into_iter().map(|l| l.text).collect();
    (exit_code, text.join("\n"))
}

impl Database<'_> {
    fn app(&self) -> AppRef {
        AppRef {
            app: self.run.app.clone(),
        }
    }

    /// Starts it and waits until it answers.
    pub(super) fn start(&self) {
        ok(self.h, Operation::DatabaseRun(self.run.clone()));
        wait_ready(self.h, Operation::DatabaseStatus(self.app()));
    }

    /// Runs one statement as a task of the app. Returns what it printed.
    fn sql(&self, password: &str, sql: &str) -> (i32, String) {
        let url = format!("postgres://app:{password}@db:5432/app");
        let password = format!("--password={password}");
        let command = match self.run.engine {
            DatabaseEngine::Postgres => vec!["psql", &url, "-X", "-A", "-t", "-c", sql],
            DatabaseEngine::Mariadb => vec![
                "mariadb",
                "--host=db",
                "--user=app",
                &password,
                "--batch",
                "-N",
                "-e",
                sql,
                "app",
            ],
        };
        task(self.h, &self.run.app, &self.run.image, &command)
    }

    fn dump(&self) -> Vec<u8> {
        let OkDetail::DatabaseDumped { size } = ok(self.h, Operation::DatabaseDump(self.app()))
        else {
            panic!("expected DatabaseDumped");
        };
        let mut got = Vec::new();
        while (got.len() as u64) < size {
            let read = ReadDump {
                app: self.run.app.clone(),
                offset: got.len() as u64,
            };
            let OkDetail::FileChunk { data, .. } = ok(self.h, Operation::DatabaseReadDump(read))
            else {
                panic!("expected FileChunk");
            };
            assert!(!data.0.is_empty());
            got.extend(data.0);
        }
        got
    }
}

pub(super) fn docker(args: &[&str], input: &[u8]) -> String {
    let socket = std::env::var("KEELHOST_TEST_DOCKER").unwrap();
    let mut child = std::process::Command::new("docker")
        .args(["-H", &format!("unix://{socket}")])
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "docker {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
#[ignore = "needs root, loop devices, mkfs.ext4 and a Docker daemon that can pull postgres:18-alpine; \
            set KEELHOST_TEST_DOCKER and KEELHOST_TEST_VOLUMES=1 and pass --ignored"]
fn database_keeps_its_data_and_is_dumped_against_real_docker() {
    let env = VolumeHost::start();
    let h = &env.h;
    let app = AppName::parse(&format!("p{}", std::process::id())).unwrap();
    let app_ref = || AppRef { app: app.clone() };
    ok(h, Operation::DockerEnsureNetwork(app_ref()));
    let ensure = EnsureVolume {
        app: app.clone(),
        kind: VolumeKind::Database,
        size_mib: 256,
    };
    ok(h, Operation::VolumeEnsure(ensure));
    let password = "0123456789abcdef".repeat(2);
    let mut db = Database {
        h,
        run: RunDatabase {
            app: app.clone(),
            engine: DatabaseEngine::Postgres,
            image: pulled(h, DatabaseEngine::Postgres.image()),
            password: DbPassword::parse(&password).unwrap(),
            memory_mib: 128,
        },
    };
    db.start();
    let made = db.sql(
        &password,
        "create table t as select g, md5(g::text) from generate_series(1,50000) g",
    );
    assert_eq!(made, (0, "SELECT 50000".into()));
    let (code, text) = db.sql("wrong", "select 1");
    assert_ne!(code, 0);
    assert!(text.contains("password authentication failed"), "{text}");

    // More memory means a new container; the data stays.
    db.run.memory_mib = 256;
    db.start();
    let shown = db.sql(
        &password,
        "select count(*), current_setting('shared_buffers') from t",
    );
    assert_eq!(shown, (0, "50000|64MB".into()));

    // The way back from a dump, as the runbook describes it.
    let dump = db.dump();
    assert!(dump.starts_with(b"PGDMP"));
    db.sql(&password, "drop table t; create table later(x int)");
    let name = format!("kh-db-{}", app.as_str());
    let restore = "pg_restore -U app -d app --clean --if-exists --no-owner";
    let mut args = vec!["exec", "-i", name.as_str()];
    args.extend(restore.split(' '));
    docker(&args, &dump);
    let count = db.sql(&password, "select count(*) from t");
    assert_eq!(count, (0, "50000".into()));

    let removed = ok(h, Operation::DatabaseRemove(app_ref()));
    assert_eq!(removed, OkDetail::AppRemoved { existed: true });
    let gone = ok(h, Operation::DatabaseStatus(app_ref()));
    assert!(matches!(
        gone,
        OkDetail::DatabaseStatus {
            state: ContainerState::Missing,
            ready: false,
            ..
        }
    ));
    clean_up(&env, &app, &[".db"]);
}

/// Unmounts the app's volumes, by the endings of their names, and removes
/// its network.
pub(super) fn clean_up(env: &VolumeHost, app: &AppName, volumes: &[&str]) {
    env.stop();
    for ending in volumes {
        let mount = env.volumes.dir.join("mnt");
        let mount = mount.join(format!("{}{ending}", app.as_str()));
        let umount = std::process::Command::new("umount").arg(mount).status();
        assert!(umount.unwrap().success());
    }
    docker(&["network", "rm", &format!("kh-net-{}", app.as_str())], b"");
}

#[test]
#[ignore = "needs root, loop devices, mkfs.ext4 and a Docker daemon that can pull mariadb:12.3; \
            set KEELHOST_TEST_DOCKER and KEELHOST_TEST_VOLUMES=1 and pass --ignored"]
fn mariadb_keeps_its_data_and_is_dumped_against_real_docker() {
    let env = VolumeHost::start();
    let h = &env.h;
    let app = AppName::parse(&format!("m{}", std::process::id())).unwrap();
    let app_ref = || AppRef { app: app.clone() };
    ok(h, Operation::DockerEnsureNetwork(app_ref()));
    let ensure = EnsureVolume {
        app: app.clone(),
        kind: VolumeKind::Database,
        size_mib: 512,
    };
    ok(h, Operation::VolumeEnsure(ensure));
    let password = "0123456789abcdef".repeat(2);
    let mut db = Database {
        h,
        run: RunDatabase {
            app: app.clone(),
            engine: DatabaseEngine::Mariadb,
            image: pulled(h, DatabaseEngine::Mariadb.image()),
            password: DbPassword::parse(&password).unwrap(),
            memory_mib: 128,
        },
    };
    db.start();
    let made = db.sql(
        &password,
        "create table t as select seq g, md5(seq) from seq_1_to_50000; select count(*) from t",
    );
    assert_eq!(made, (0, "50000".into()));
    let (code, text) = db.sql("wrong", "select 1");
    assert_ne!(code, 0);
    assert!(text.contains("Access denied"), "{text}");

    // More memory means a new container; the data stays.
    db.run.memory_mib = 256;
    db.start();
    let shown = db.sql(
        &password,
        "select count(*), @@innodb_buffer_pool_size div 1048576 from t",
    );
    assert_eq!(shown, (0, "50000\t64".into()));

    // The way back from a dump, as the runbook describes it.
    let dump = db.dump();
    assert!(String::from_utf8_lossy(&dump).contains("CREATE TABLE `t`"));
    db.sql(&password, "drop table t; create table later(x int)");
    let name = format!("kh-db-{}", app.as_str());
    let load = "MYSQL_PWD=\"$MARIADB_PASSWORD\" exec mariadb --user=app app";
    docker(&["exec", "-i", &name, "sh", "-c", load], &dump);
    let count = db.sql(&password, "select count(*) from t");
    assert_eq!(count, (0, "50000".into()));

    let removed = ok(h, Operation::DatabaseRemove(app_ref()));
    assert_eq!(removed, OkDetail::AppRemoved { existed: true });
    clean_up(&env, &app, &[".db"]);
}

#[test]
#[ignore = "needs a Docker daemon that can pull redis:8-alpine and what `VolumeHost` needs; \
            set KEELHOST_TEST_DOCKER and KEELHOST_TEST_VOLUMES=1 and pass --ignored"]
fn a_redis_answers_its_app_only_with_the_password_against_real_docker() {
    let env = VolumeHost::start();
    let h = &env.h;
    let app = AppName::parse(&format!("r{}", std::process::id())).unwrap();
    let app_ref = || AppRef { app: app.clone() };
    ok(h, Operation::DockerEnsureNetwork(app_ref()));
    let password = "0123456789abcdef".repeat(2);
    let run = RunCache {
        app: app.clone(),
        image: pulled(h, RunCache::IMAGE),
        password: DbPassword::parse(&password).unwrap(),
        memory_mib: 64,
    };
    ok(h, Operation::CacheRun(run.clone()));
    wait_ready(h, Operation::CacheStatus(app_ref()));
    let url = format!("redis://:{password}@redis:6379/0");
    let with = ["redis-cli", "--no-auth-warning", "-u", &url];
    let ask = |command: &[&str]| task(h, &app, &run.image, &[&with, command].concat());
    assert_eq!(ask(&["set", "k", "v"]), (0, "OK".into()));
    assert_eq!(ask(&["get", "k"]), (0, "v".into()));
    let (_, limit) = ask(&["config", "get", "maxmemory"]);
    assert!(limit.ends_with(&(48 * 1024 * 1024).to_string()), "{limit}");
    let (_, text) = task(
        h,
        &app,
        &run.image,
        &["redis-cli", "-h", "redis", "get", "k"],
    );
    assert!(text.contains("NOAUTH"), "{text}");
    // Nobody on the server sees the password in the list of processes.
    let name = format!("kh-cache-{}", app.as_str());
    let processes = docker(&["top", &name], b"");
    assert!(!processes.contains(&password), "{processes}");

    let removed = ok(h, Operation::CacheRemove(app_ref()));
    assert_eq!(removed, OkDetail::AppRemoved { existed: true });
    clean_up(&env, &app, &[]);
}
