//! The parts of the server that an update touches, so tests can replace
//! them.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, ensure};

use super::release::Version;

const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
const NFT: &str = "/usr/sbin/nft";
const DEFAULT_LISTEN: &str = "127.0.0.1:8470";
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) trait Host {
    /// `/`; the managed paths are under it.
    fn root(&self) -> &Path;
    /// Root-only: a compromised panel must not be able to change a release
    /// between its check and its installation.
    fn releases_dir(&self) -> PathBuf;
    /// Where the panel's databases are.
    fn state_dir(&self) -> PathBuf;
    fn free_bytes(&self, dir: &Path) -> anyhow::Result<u64>;
    /// What `/usr/lib/keelhost/keel version` says.
    fn installed_version(&self) -> Option<Version>;
    /// Copies a file, link or directory with its owner and mode.
    fn copy(&self, from: &Path, to: &Path) -> anyhow::Result<()>;
    fn systemctl(&self, args: &[&str]) -> anyhow::Result<()>;
    fn is_active(&self, unit: &str) -> bool;
    /// Whether systemd stopped trying to start it.
    fn has_failed(&self, unit: &str) -> bool;
    /// Takes the host firewall's rules and the SSH blocks out of the kernel;
    /// the saved rules stay. False if no rules were loaded.
    fn unload_firewall(&self) -> anyhow::Result<bool>;
    /// Runs the release's own installer with `--update`.
    fn run_installer(&self, release: &Path) -> anyhow::Result<()>;
    /// The version the running panel reports, if it answers.
    fn panel_version(&self) -> Option<String>;
    fn pause(&self, time: Duration);
    fn out(&self, line: &str);
}

/// The real server.
#[derive(Debug)]
pub(crate) struct System {
    pub(crate) releases: PathBuf,
    pub(crate) state: PathBuf,
}

impl System {
    pub(crate) fn new() -> Self {
        Self {
            releases: PathBuf::from("/var/lib/keelhost-releases"),
            state: std::env::var_os("KEELHOST_STATE_DIR")
                .map_or_else(|| PathBuf::from("/var/lib/keelhost"), PathBuf::from),
        }
    }

    /// Where the panel listens: the default, or what its unit sets.
    fn listen(&self) -> String {
        let out = command("/usr/bin/systemctl")
            .args(["show", "--property=Environment", "--value"])
            .arg("keelhost.service")
            .output();
        out.ok()
            .and_then(|o| listen_from(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or_else(|| DEFAULT_LISTEN.to_owned())
    }
}

/// `KEELHOST_LISTEN` in a unit's environment, as `systemctl show` prints it.
pub(super) fn listen_from(environment: &str) -> Option<String> {
    environment
        .split_whitespace()
        .filter_map(|word| word.strip_prefix("KEELHOST_LISTEN="))
        .next_back()
        .map(str::to_owned)
}

pub(super) fn command(program: &str) -> Command {
    let mut c = Command::new(program);
    c.env_clear().env("PATH", PATH).stdin(Stdio::null());
    c
}

/// Runs a command and turns a failure into an error with its last output.
pub(super) fn run(mut c: Command, what: &str) -> anyhow::Result<()> {
    let out = c.output().with_context(|| format!("running {what}"))?;
    ensure!(
        out.status.success(),
        "{what} failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

fn unit_is(question: &str, unit: &str) -> bool {
    command("/usr/bin/systemctl")
        .args([question, "--quiet", unit])
        .status()
        .is_ok_and(|s| s.success())
}

/// The version a `keel` binary reports.
pub(super) fn version_of(keel: &Path) -> Option<Version> {
    let out = command(keel.to_str()?).arg("version").output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    out.status
        .success()
        .then(|| text.trim().parse().ok())
        .flatten()
}

async fn healthz(listen: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Health {
        version: String,
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HEALTH_TIMEOUT)
        .build()
        .ok()?;
    let resp = client
        .get(format!("http://{listen}/api/healthz"))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Health>().await.ok().map(|h| h.version)
}

/// False if the kernel has no such nftables table.
fn remove_table(name: &str) -> anyhow::Result<bool> {
    let table = ["table", "inet", name];
    let mut list = command(NFT);
    list.arg("list").args(table);
    // Its output is only the rules.
    if !list.output().is_ok_and(|o| o.status.success()) {
        return Ok(false);
    }
    let mut delete = command(NFT);
    delete.arg("delete").args(table);
    run(delete, &format!("nft delete table inet {name}")).map(|()| true)
}

impl Host for System {
    fn root(&self) -> &Path {
        Path::new("/")
    }
    fn releases_dir(&self) -> PathBuf {
        self.releases.clone()
    }
    fn state_dir(&self) -> PathBuf {
        self.state.clone()
    }
    fn free_bytes(&self, dir: &Path) -> anyhow::Result<u64> {
        let s = rustix::fs::statvfs(dir)
            .with_context(|| format!("reading free space of {}", dir.display()))?;
        Ok(s.f_bavail.saturating_mul(s.f_frsize))
    }
    fn installed_version(&self) -> Option<Version> {
        version_of(Path::new("/usr/lib/keelhost/keel"))
    }
    fn copy(&self, from: &Path, to: &Path) -> anyhow::Result<()> {
        let mut c = command("/usr/bin/cp");
        c.args(["-a", "--"]).arg(from).arg(to);
        run(c, &format!("copying {}", from.display()))
    }
    fn systemctl(&self, args: &[&str]) -> anyhow::Result<()> {
        let mut c = command("/usr/bin/systemctl");
        c.args(args);
        run(c, &format!("systemctl {}", args.join(" ")))
    }
    fn is_active(&self, unit: &str) -> bool {
        unit_is("is-active", unit)
    }
    fn has_failed(&self, unit: &str) -> bool {
        unit_is("is-failed", unit)
    }
    fn unload_firewall(&self) -> anyhow::Result<bool> {
        // The blocks (ADR-0028) would end by themselves within a day.
        let _ = remove_table("keelhost_ssh");
        remove_table("keelhost")
    }
    fn run_installer(&self, release: &Path) -> anyhow::Result<()> {
        let status = command("/usr/bin/bash")
            .arg(release.join("packaging/installer/install.sh"))
            .args(["--update", "--yes", "--bundle"])
            .arg(release.join("bundle"))
            .env("HOME", "/root")
            .status()
            .context("running the installer")?;
        ensure!(status.success(), "the installer failed ({status})");
        Ok(())
    }
    fn panel_version(&self) -> Option<String> {
        let listen = self.listen();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?
            .block_on(healthz(&listen))
    }
    fn pause(&self, time: Duration) {
        std::thread::sleep(time);
    }
    fn out(&self, line: &str) {
        eprintln!("{line}");
    }
}
