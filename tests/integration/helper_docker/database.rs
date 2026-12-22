//! An app's PostgreSQL server against a real daemon, from the official
//! image. `psql` runs in containers of that image on the app's network, as
//! the app would connect.

use kh_protocol::{
    DbPassword, EnsureVolume, ImageDigest, ReadDump, RunDatabase, RunTask, TaskCommand, VolumeKind,
};

use super::*;

struct Database<'a> {
    h: &'a Harness,
    run: RunDatabase,
}

impl Database<'_> {
    fn app(&self) -> AppRef {
        AppRef {
            app: self.run.app.clone(),
        }
    }

    /// Starts it and waits until it answers.
    fn start(&self) {
        ok(self.h, Operation::DatabaseRun(self.run.clone()));
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let status = ok(self.h, Operation::DatabaseStatus(self.app()));
            match status {
                OkDetail::DatabaseStatus { ready: true, .. } => return,
                _ => assert!(Instant::now() < deadline, "{status:?}"),
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// Runs one statement as a task of the app. Returns what it printed.
    fn sql(&self, password: &str, sql: &str) -> (i32, String) {
        let url = format!("postgres://app:{password}@db:5432/app");
        let command = ["psql", &url, "-X", "-A", "-t", "-c", sql];
        let task = RunTask {
            app: self.run.app.clone(),
            schedule: 1,
            image: self.run.image.clone(),
            command: TaskCommand::parse(command.map(str::to_owned).to_vec()).unwrap(),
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
        } = ok(self.h, Operation::DockerRunTask(task))
        else {
            panic!("expected TaskFinished");
        };
        let text: Vec<_> = lines.into_iter().map(|l| l.text).collect();
        (exit_code, text.join("\n"))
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

fn docker(args: &[&str], input: &[u8]) -> String {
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
    let image = ImageRef::parse(RunDatabase::IMAGE).unwrap();
    let pull = PullImage {
        image: image.clone(),
    };
    let OkDetail::ImagePulled { digest } = ok(h, Operation::DockerPullImage(pull)) else {
        panic!("expected ImagePulled");
    };
    let digest: ImageDigest = digest;
    let password = "0123456789abcdef".repeat(2);
    let mut db = Database {
        h,
        run: RunDatabase {
            app: app.clone(),
            image: image.pinned_to(&digest),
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
    env.stop();
    let mount = env
        .volumes
        .dir
        .join("mnt")
        .join(format!("{}.db", app.as_str()));
    let umount = std::process::Command::new("umount").arg(mount).status();
    assert!(umount.unwrap().success());
    docker(&["network", "rm", &format!("kh-net-{}", app.as_str())], b"");
}
