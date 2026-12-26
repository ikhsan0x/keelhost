//! An app's database server (ADR-0019, ADR-0027): one container on the
//! app's own network with the same hardening as an app, its data in a volume
//! of its own, no port on the host. The user, paths and options are fixed in
//! [`engine`].

mod engine;

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use kh_protocol::{
    AppName, ContainerState, DatabaseEngine, EnvName, EnvValue, EnvVar, Limits, LogLine, MountPath,
    RunDatabase,
};
use serde_json::{Value, json};

use crate::container::{self, Spec};
use crate::docker::{DockerApi, DockerError, check_managed, error_message, parse_status};
use crate::http1::{self, HttpError};
use crate::invariants::database_name;

/// Marks the container as a database; the value is the engine.
pub const DATABASE_LABEL: &str = "keelhost.database";

/// Where the volume is mounted. The server's directory is one level below:
/// it must belong to the server's user, and the mount point does not. Each
/// engine has its own there, so one never finds the files of another.
const MOUNT: &str = "/data";

const CPU_MILLIS: u32 = 1000;
const PIDS: u32 = 256;

/// Time for a clean shutdown (a checkpoint) before Docker kills it.
const STOP_GRACE: Duration = Duration::from_secs(30);

/// A dump can be silent for long while the server sorts or reads.
const DUMP_SILENCE: Duration = Duration::from_secs(5 * 60);
/// The longest a dump may take.
const DUMP_LIMIT: Duration = Duration::from_secs(60 * 60);
/// Kept of what the dump command says on standard error.
const MAX_STDERR: usize = 4 * 1024;

/// The volume a database runs on.
#[derive(Debug, Clone, Copy)]
pub struct Storage<'a> {
    /// The host directory of the volume.
    pub source: &'a str,
    pub size_mib: u64,
}

/// How a database or a Redis is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: ContainerState,
    /// It answers connections.
    pub ready: bool,
    pub oom_killed: bool,
    /// The last lines it wrote, unless it is ready.
    pub lines: Vec<LogLine>,
}

/// Fixed names with values the helper knows, as a container's environment.
pub(crate) fn environment(pairs: &[(&str, &str)]) -> Result<Vec<EnvVar>, DockerError> {
    let var = |&(name, value): &(&str, &str)| {
        Ok(EnvVar {
            name: EnvName::parse(name)?,
            value: EnvValue::parse(value)?,
        })
    };
    let vars: Result<_, String> = pairs.iter().map(var).collect();
    vars.map_err(DockerError::VerifyFailed)
}

/// The parts it shares with app containers, handed to `f`.
fn with_spec<T>(
    req: &RunDatabase,
    storage: Storage<'_>,
    f: impl FnOnce(&Spec<'_>) -> T,
) -> Result<T, DockerError> {
    let env = environment(&engine::environment(req))?;
    let mount = MountPath::parse(MOUNT).map_err(DockerError::VerifyFailed)?;
    Ok(f(&Spec {
        app: &req.app,
        image: &req.image,
        limits: Limits {
            memory_mib: req.memory_mib,
            cpu_millis: CPU_MILLIS,
            pids: PIDS,
        },
        env: &env,
        volume: Some((storage.source, &mount)),
    }))
}

pub fn container_config(req: &RunDatabase, storage: Storage<'_>) -> Result<Value, DockerError> {
    let mut c = with_spec(req, storage, |spec| spec.config())?;
    let server = engine::server(req, storage.size_mib);
    c["User"] = json!(server.user);
    c["Labels"][DATABASE_LABEL] = json!(req.engine.as_str());
    c["Cmd"] = json!(server.command);
    c["Healthcheck"] = health_check(&server.ready);
    c["HostConfig"]["Tmpfs"][server.run_dir] = json!("rw,noexec,nosuid,nodev,size=1m,mode=1777");
    keep_running(&mut c, RunDatabase::HOST);
    Ok(c)
}

/// Docker's health check: `command` succeeds once the server answers.
pub(crate) fn health_check(command: &[&str]) -> Value {
    let test: Vec<&str> = std::iter::once("CMD")
        .chain(command.iter().copied())
        .collect();
    json!({
        "Test": test,
        "Interval": 10_000_000_000_u64,
        "Timeout": 5_000_000_000_u64,
        "Retries": 3,
        "StartPeriod": 60_000_000_000_u64,
        "StartInterval": 1_000_000_000_u64,
    })
}

/// Has Docker start the container again, and gives it the name the app
/// finds it by.
pub(crate) fn keep_running(config: &mut Value, alias: &str) {
    let hc = &mut config["HostConfig"];
    hc["RestartPolicy"] = json!({ "Name": "unless-stopped" });
    let network = hc["NetworkMode"].as_str().unwrap_or_default().to_owned();
    config["NetworkingConfig"]["EndpointsConfig"][network] = json!({ "Aliases": [alias] });
}

pub fn verify_container(
    info: &Value,
    req: &RunDatabase,
    storage: Storage<'_>,
) -> Result<(), DockerError> {
    with_spec(req, storage, |spec| spec.verify(info))??;
    if !container::port_bindings(info).is_empty() {
        return Err(DockerError::VerifyFailed(
            "a database publishes a port".into(),
        ));
    }
    Ok(())
}

/// Whether Docker's health check passes.
pub(crate) fn is_ready(info: &Value) -> bool {
    info.pointer("/State/Health/Status").and_then(Value::as_str) == Some("healthy")
}

impl DockerApi {
    fn database(&self, app: &AppName) -> Result<Option<(String, Value)>, DockerError> {
        self.server_container(app, database_name(app))
    }

    /// The container `name`, which must be this app's.
    pub(crate) fn server_container(
        &self,
        app: &AppName,
        name: String,
    ) -> Result<Option<(String, Value)>, DockerError> {
        let Some(info) = self.get_optional(&format!("/containers/{name}/json"))? else {
            return Ok(None);
        };
        check_managed(info.get("Config").unwrap_or(&Value::Null), app, &name)?;
        Ok(Some((name, info)))
    }

    /// Replaces the app's database container.
    pub fn run_database(
        &self,
        req: &RunDatabase,
        storage: Storage<'_>,
    ) -> Result<(String, String), DockerError> {
        // Built first: a mistake in it must not cost the running one.
        let config = container_config(req, storage)?;
        self.remove_database(&req.app)?;
        let name = database_name(&req.app);
        let id =
            self.create_and_start(&name, &config, |info| verify_container(info, req, storage))?;
        Ok((name, id))
    }

    /// Shuts the database down cleanly and removes its container. The
    /// volume stays. Returns whether there was one.
    pub fn remove_database(&self, app: &AppName) -> Result<bool, DockerError> {
        let Some((name, _)) = self.database(app)? else {
            return Ok(false);
        };
        let grace = STOP_GRACE.as_secs();
        let stop = format!("/containers/{name}/stop?t={grace}");
        // One that does not stop is killed: the data survives a crash.
        let _ = self.change(&stop, self.timeout() + STOP_GRACE);
        self.delete_container(&name, true)
    }

    pub fn database_status(&self, app: &AppName) -> Result<Status, DockerError> {
        self.server_status(self.database(app)?)
    }

    /// How a server is doing, with its last lines unless it is ready.
    pub(crate) fn server_status(
        &self,
        found: Option<(String, Value)>,
    ) -> Result<Status, DockerError> {
        let Some((name, info)) = found else {
            return Ok(Status {
                state: ContainerState::Missing,
                ready: false,
                oom_killed: false,
                lines: Vec::new(),
            });
        };
        let (state, _, oom_killed) = parse_status(&info);
        let ready = state == ContainerState::Running && is_ready(&info);
        let lines = if ready {
            Vec::new()
        } else {
            self.container_logs(&name, &info, 5)?.0
        };
        Ok(Status {
            state,
            ready,
            oom_killed,
            lines,
        })
    }

    /// Runs the engine's dump program in the database's container and
    /// copies what it writes to `out`.
    pub fn dump_database(&self, app: &AppName, out: &mut dyn Write) -> Result<(), DockerError> {
        let (name, info) = self
            .database(app)?
            .filter(|(_, info)| is_ready(info))
            .ok_or_else(|| DockerError::Conflict("the database is not running".into()))?;
        let engine = info
            .get("Config")
            .and_then(|c| c.pointer(&format!("/Labels/{DATABASE_LABEL}")))
            .and_then(Value::as_str)
            .and_then(DatabaseEngine::parse)
            .ok_or_else(|| DockerError::NotManaged(name.clone()))?;
        let (program, command) = engine::dump_command(engine);
        let exec = json!({ "AttachStdout": true, "AttachStderr": true, "Cmd": command });
        let created = self.call("POST", &format!("/containers/{name}/exec"), Some(&exec))?;
        let id = created
            .get("Id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| DockerError::BadJson("exec response has no Id".into()))?;
        let start = json!({ "Detach": false, "Tty": false });
        let (status, mut stream) =
            self.open_stream(&format!("/exec/{id}/start"), &start, DUMP_SILENCE)?;
        if !(200..300).contains(&status) {
            let mut body = Vec::new();
            let _ = stream.take(MAX_STDERR as u64).read_to_end(&mut body);
            return Err(DockerError::Status {
                status,
                message: error_message(&body),
            });
        }
        let stderr = split_output(&mut stream, out, Instant::now() + DUMP_LIMIT)?;
        match self.exit_code(id)? {
            Some(0) => Ok(()),
            code => {
                let code = code.map_or_else(|| "no exit code".into(), |c| format!("code {c}"));
                Err(DockerError::Conflict(format!(
                    "{program} failed ({code}): {stderr}"
                )))
            }
        }
    }

    /// The exit code of an exec whose output has ended. Docker may need a
    /// moment to notice.
    fn exit_code(&self, id: &str) -> Result<Option<i64>, DockerError> {
        for _ in 0..50 {
            let info = self.call("GET", &format!("/exec/{id}/json"), None)?;
            if info.get("Running").and_then(Value::as_bool) != Some(true) {
                return Ok(info.get("ExitCode").and_then(Value::as_i64));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(None)
    }
}

/// Takes Docker's combined stream apart: standard output goes to `out`,
/// the start of standard error is returned as text. Each frame has an
/// 8-byte header: the stream's number and, in the last four, its length.
pub fn split_output(
    stream: &mut dyn Read,
    out: &mut dyn Write,
    deadline: Instant,
) -> Result<String, DockerError> {
    let io = |e: std::io::Error| DockerError::Http(HttpError::Io(e));
    let cut = || DockerError::Http(HttpError::InvalidResponse("the output broke off"));
    let mut errors = Vec::new();
    loop {
        if Instant::now() > deadline {
            return Err(DockerError::Conflict("the dump took too long".into()));
        }
        let mut header = [0u8; 8];
        // The stream ends between two frames, never inside one.
        if stream.read(&mut header[..1]).map_err(io)? == 0 {
            break;
        }
        stream.read_exact(&mut header[1..]).map_err(|_| cut())?;
        let [kind, 0, 0, 0, a, b, c, d] = header else {
            return Err(DockerError::Http(HttpError::InvalidResponse(
                "unexpected frame in the output",
            )));
        };
        let len = u64::from(u32::from_be_bytes([a, b, c, d]));
        let mut frame = (&mut *stream).take(len);
        let copied = match kind {
            1 => std::io::copy(&mut frame, out)
                .map_err(|e| DockerError::Conflict(format!("writing the dump: {e}")))?,
            _ => {
                let room = MAX_STDERR.saturating_sub(errors.len()) as u64;
                let kept = (&mut frame)
                    .take(room)
                    .read_to_end(&mut errors)
                    .map_err(io)?;
                kept as u64 + std::io::copy(&mut frame, &mut std::io::sink()).map_err(io)?
            }
        };
        if copied != len {
            return Err(cut());
        }
    }
    let text = String::from_utf8_lossy(&errors);
    Ok(text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned())
}

impl DockerApi {
    fn open_stream(
        &self,
        path: &str,
        body: &Value,
        silence: Duration,
    ) -> Result<(u16, impl Read + use<>), DockerError> {
        Ok(http1::open_stream(
            self.socket(),
            &format!("/{}{path}", crate::docker::API_VERSION),
            body.to_string().as_bytes(),
            silence,
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kh_protocol::{DbPassword, ImageRef};

    const STORAGE: Storage<'_> = Storage {
        source: "/var/lib/keelhost-volumes/mnt/blog.db/data",
        size_mib: 1024,
    };

    fn request() -> RunDatabase {
        request_for(DatabaseEngine::Postgres)
    }

    fn request_for(engine: DatabaseEngine) -> RunDatabase {
        let image = format!("{}@sha256:{}", engine.as_str(), "1".repeat(64));
        RunDatabase {
            app: AppName::parse("blog").unwrap(),
            engine,
            image: ImageRef::parse(&image).unwrap(),
            password: DbPassword::parse(&"ab".repeat(16)).unwrap(),
            memory_mib: 256,
        }
    }

    #[test]
    fn a_database_is_hardened_and_has_no_port() {
        let c = container_config(&request(), STORAGE).unwrap();
        assert_eq!(c["User"], "70:70");
        assert_eq!(c["Labels"]["keelhost.database"], "postgres");
        assert_eq!(c["Labels"]["keelhost.deployment"], Value::Null);
        assert_eq!(c["Entrypoint"], Value::Null);
        assert_eq!(c["Cmd"][2], "shared_buffers=64MB");
        assert_eq!(c["Cmd"][4], "max_wal_size=256MB");
        let hc = &c["HostConfig"];
        assert_eq!(hc["PortBindings"], json!({}));
        assert_eq!(hc["CapDrop"], json!(["ALL"]));
        assert_eq!(hc["CapAdd"], json!([]));
        assert_eq!(hc["ReadonlyRootfs"], json!(true));
        assert_eq!(hc["Mounts"][0]["Source"], STORAGE.source);
        assert_eq!(hc["RestartPolicy"], json!({"Name": "unless-stopped"}));
        assert_eq!(
            c["NetworkingConfig"]["EndpointsConfig"]["kh-net-blog"],
            json!({"Aliases": ["db"]})
        );
        assert!(verify_container(&c, &request(), STORAGE).is_ok());
        for (key, value) in [
            ("PortBindings", json!({"5432/tcp": [{"HostPort": "5432"}]})),
            ("ReadonlyRootfs", json!(false)),
            ("NetworkMode", json!("bridge")),
            ("Mounts", json!([])),
        ] {
            let mut weak = c.clone();
            weak["HostConfig"][key] = value;
            assert!(
                verify_container(&weak, &request(), STORAGE).is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn mariadb_is_hardened_the_same_way() {
        let req = request_for(DatabaseEngine::Mariadb);
        let c = container_config(&req, STORAGE).unwrap();
        assert_eq!(c["User"], "999:999");
        assert_eq!(c["Labels"]["keelhost.database"], "mariadb");
        assert_eq!(c["Cmd"][0], "mariadbd");
        assert_eq!(c["Cmd"][2], "--innodb-buffer-pool-size=64M");
        assert_eq!(c["Cmd"][3], "--innodb-log-file-size=96M");
        let env = c["Env"].to_string();
        // Nobody knows a password for its root account, and the image does
        // not make one up, which it would print.
        assert!(env.contains("MARIADB_ROOT_PASSWORD_HASH=*000"), "{env}");
        assert!(!env.contains("RANDOM") && !env.contains("ALLOW_EMPTY"));
        let hc = &c["HostConfig"];
        assert_eq!(hc["PortBindings"], json!({}));
        assert_eq!(hc["CapDrop"], json!(["ALL"]));
        assert_eq!(hc["ReadonlyRootfs"], json!(true));
        assert!(hc["Tmpfs"]["/run/mysqld"].is_string());
        assert_eq!(
            c["NetworkingConfig"]["EndpointsConfig"]["kh-net-blog"],
            json!({"Aliases": ["db"]})
        );
        assert!(verify_container(&c, &req, STORAGE).is_ok());
    }

    #[test]
    fn dump_commands_are_fixed_and_hold_no_password() {
        for engine in DatabaseEngine::ALL {
            let (program, command) = engine::dump_command(engine);
            assert!(command.iter().any(|c| c.contains(program)));
            let c = container_config(&request_for(engine), STORAGE).unwrap();
            for part in command.iter().chain([&c["Cmd"].to_string().as_str()]) {
                assert!(!part.contains(&"ab".repeat(16)), "{part}");
            }
        }
    }

    fn frame(kind: u8, data: &[u8]) -> Vec<u8> {
        let mut f = vec![kind, 0, 0, 0];
        f.extend(u32::try_from(data.len()).unwrap().to_be_bytes());
        f.extend(data);
        f
    }

    fn split(raw: &[u8]) -> Result<(Vec<u8>, String), DockerError> {
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let errors = split_output(&mut &raw[..], &mut out, deadline)?;
        Ok((out, errors))
    }

    #[test]
    fn output_and_errors_are_taken_apart() {
        let raw = [
            frame(1, b"PGDMP\0"),
            frame(2, b"warning:\n\x1b"),
            frame(1, b""),
            frame(1, b"end"),
        ]
        .concat();
        assert_eq!(
            split(&raw).unwrap(),
            (b"PGDMP\0end".to_vec(), "warning:".to_owned())
        );
        // Cut off in a header or in the data: not a dump.
        assert!(split(&raw[..raw.len() - 1]).is_err());
        assert!(split(&raw[..3]).is_err());
        assert!(split(b"HTTP/1.1 500").is_err());
        let (_, errors) = split(&frame(2, &vec![b'x'; 10_000])).unwrap();
        assert_eq!(errors.len(), MAX_STDERR);
    }

    #[test]
    fn a_dump_that_takes_too_long_is_given_up() {
        let raw = frame(1, b"x");
        let past = Instant::now() - Duration::from_secs(1);
        assert!(split_output(&mut &raw[..], &mut Vec::new(), past).is_err());
    }

    #[test]
    fn ready_means_healthy() {
        let with = |s: &str| json!({"State": {"Health": {"Status": s}}});
        assert!(is_ready(&with("healthy")));
        assert!(!is_ready(&with("starting")));
        assert!(!is_ready(&json!({"State": {"Status": "running"}})));
    }
}
