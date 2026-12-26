//! What differs between the database engines: the user and options each
//! server runs with, how to tell that it answers, and how it is dumped.
//! Nothing here comes from a request except numbers and the password.

use kh_protocol::{DatabaseEngine, RunDatabase};

const PGDATA: &str = "/data/pgdata";

/// A stored password hash that no password has, so that nobody can log in
/// as MariaDB's `root`. The app's user owns the app's database; the server's
/// own upgrades do not log in.
const NO_PASSWORD: &str = "*0000000000000000000000000000000000000000";

/// How one engine's server is run.
pub(super) struct Server {
    /// The image's own user. Started as that user, the image needs no
    /// capability to change its own.
    pub user: &'static str,
    pub command: Vec<String>,
    /// Succeeds once the server answers over the network. While the image
    /// sets the database up, it only listens on its socket.
    pub ready: Vec<&'static str>,
    /// Where the socket goes, on a small tmpfs.
    pub run_dir: &'static str,
}

pub(super) fn environment(req: &RunDatabase) -> Vec<(&str, &str)> {
    match req.engine {
        DatabaseEngine::Postgres => vec![
            ("POSTGRES_USER", RunDatabase::USER),
            ("POSTGRES_DB", RunDatabase::USER),
            ("POSTGRES_PASSWORD", req.password.expose()),
            // For `initdb`: passwords over the network, never sent in clear.
            ("POSTGRES_INITDB_ARGS", "--auth-host=scram-sha-256"),
            ("PGDATA", PGDATA),
        ],
        DatabaseEngine::Mariadb => vec![
            ("MARIADB_USER", RunDatabase::USER),
            ("MARIADB_DATABASE", RunDatabase::USER),
            ("MARIADB_PASSWORD", req.password.expose()),
            ("MARIADB_ROOT_HOST", "localhost"),
            ("MARIADB_ROOT_PASSWORD_HASH", NO_PASSWORD),
            // System tables follow a new minor version.
            ("MARIADB_AUTO_UPGRADE", "1"),
        ],
    }
}

pub(super) fn server(req: &RunDatabase, size_mib: u64) -> Server {
    let own = |args: &[&str]| args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
    match req.engine {
        DatabaseEngine::Postgres => Server {
            user: "70:70",
            command: [
                own(&["postgres", "-c"]),
                // A quarter of the memory, as PostgreSQL recommends for its
                // own cache.
                vec![format!("shared_buffers={}MB", req.memory_mib / 4)],
                own(&["-c"]),
                // The log of changes may take 1 GiB by default. On a small
                // volume that alone would fill it, and a full volume stops
                // the server.
                vec![format!("max_wal_size={}MB", (size_mib / 4).clamp(64, 1024))],
                own(&["-c", "min_wal_size=32MB", "-c", "max_connections=50"]),
            ]
            .concat(),
            ready: vec![
                "pg_isready",
                "-q",
                "-h",
                "127.0.0.1",
                "-U",
                RunDatabase::USER,
            ],
            run_dir: "/run/postgresql",
        },
        DatabaseEngine::Mariadb => Server {
            user: "999:999",
            command: [
                own(&["mariadbd", "--datadir=/data/mariadb"]),
                vec![
                    format!("--innodb-buffer-pool-size={}M", req.memory_mib / 4),
                    // Takes this much of the volume from the start.
                    format!("--innodb-log-file-size={}M", (size_mib / 8).clamp(16, 96)),
                ],
                own(&[
                    "--max-connections=50",
                    "--performance-schema=OFF",
                    // Large sorts do not fit the container's /tmp.
                    "--tmpdir=/data",
                ]),
            ]
            .concat(),
            ready: vec![
                "healthcheck.sh",
                "--datadir=/data/mariadb",
                "--connect",
                "--innodb_initialized",
            ],
            run_dir: "/run/mysqld",
        },
    }
}

/// The program that dumps an engine's database, and what is run for it.
/// Both use the container's own socket.
pub(super) fn dump_command(engine: DatabaseEngine) -> (&'static str, Vec<&'static str>) {
    match engine {
        DatabaseEngine::Postgres => (
            "pg_dump",
            vec![
                "pg_dump",
                "--format=custom",
                "--no-password",
                "--username=app",
                "--dbname=app",
            ],
        ),
        // The shell only takes the password from the container's own
        // environment, so that it is in no list of processes.
        DatabaseEngine::Mariadb => (
            "mariadb-dump",
            vec![
                "sh",
                "-c",
                "MYSQL_PWD=\"$MARIADB_PASSWORD\" exec mariadb-dump --user=app \
                 --single-transaction --quick --routines --events --triggers \
                 --hex-blob --default-character-set=utf8mb4 app",
            ],
        ),
    }
}
