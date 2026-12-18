//! `keel ssh`: key-only SSH with an automatic rollback (ADR-0013).
//!
//! `harden` writes one drop-in file, `sshd_config.d/10-keelhost.conf`,
//! checks it with `sshd -t` and `sshd -T`, arms a systemd timer that undoes
//! it, and reloads sshd. Sessions that are already open stay open. The
//! change is kept only when `keel ssh confirm` runs as root from an SSH login
//! that started after the reload: that login proves a key still gets in
//! under the new rules (and, with root login off, that the account can use
//! sudo). Otherwise the timer runs `keel ssh rollback`, which removes the
//! drop-in and reloads sshd again.
//!
//! Nothing here touches `sshd_config` itself or any other drop-in.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, bail, ensure};

/// Name of the drop-in. sshd keeps the first value it reads for most
/// options and reads `sshd_config.d/*.conf` in order, so `10-` comes
/// before the usual `50-cloud-init.conf`.
pub(crate) const DROP_IN: &str = "10-keelhost.conf";
/// The transient systemd unit that rolls the change back.
pub(crate) const ROLLBACK_UNIT: &str = "keelhost-ssh-rollback";
const PENDING: &str = "ssh-harden.pending";
const DEFAULT_MINUTES: u64 = 10;
const MINUTES: std::ops::RangeInclusive<u64> = 2..=60;

/// `PermitRootLogin` after hardening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RootLogin {
    /// Nobody logs in as root; admins use their own account and sudo.
    No,
    /// Root may log in with a key, never with a password. For servers whose
    /// provider only gives a root account.
    ProhibitPassword,
}

impl RootLogin {
    fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "no" => Ok(Self::No),
            "prohibit-password" => Ok(Self::ProhibitPassword),
            _ => bail!("--root-login takes no or prohibit-password"),
        }
    }

    fn config(self) -> &'static str {
        match self {
            Self::No => "no",
            Self::ProhibitPassword => "prohibit-password",
        }
    }

    /// How `sshd -T` prints it.
    fn effective(self) -> &'static str {
        match self {
            Self::No => "no",
            Self::ProhibitPassword => "without-password",
        }
    }
}

/// The settings, as `(option, value in the drop-in, value from sshd -T)`.
fn settings(root: RootLogin) -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("PubkeyAuthentication", "yes", "yes"),
        ("PasswordAuthentication", "no", "no"),
        ("KbdInteractiveAuthentication", "no", "no"),
        ("PermitEmptyPasswords", "no", "no"),
        ("AuthenticationMethods", "publickey", "publickey"),
        ("PermitRootLogin", root.config(), root.effective()),
        ("MaxAuthTries", "3", "3"),
        ("LoginGraceTime", "30", "30"),
        ("MaxStartups", "10:30:60", "10:30:60"),
        ("X11Forwarding", "no", "no"),
        ("AllowAgentForwarding", "no", "no"),
        // The panel is reached with `ssh -L`, so local forwarding stays.
        ("AllowTcpForwarding", "local", "local"),
        ("GatewayPorts", "no", "no"),
        ("PermitTunnel", "no", "no"),
        ("ClientAliveInterval", "300", "300"),
        ("ClientAliveCountMax", "2", "2"),
    ]
}

/// The drop-in file's contents.
pub(crate) fn render(root: RootLogin) -> String {
    let mut out = String::from(
        "# Written by `keel ssh harden` (Keelhost). Remove it with `keel ssh rollback`.\n\
         # sshd uses the first value it reads, so this file sorts before the others.\n",
    );
    for (key, value, _) in settings(root) {
        out.push_str(key);
        out.push(' ');
        out.push_str(value);
        out.push('\n');
    }
    out
}

/// Options whose effective value (`sshd -T`) is not what the drop-in says,
/// as `(option, wanted, actual)`. A non-empty answer means another file
/// set them first.
pub(crate) fn mismatches(effective: &str, root: RootLogin) -> Vec<(String, String, String)> {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for line in effective.lines() {
        if let Some((key, value)) = line.split_once(' ') {
            seen.entry(key.to_ascii_lowercase())
                .or_insert_with(|| value.trim().to_owned());
        }
    }
    settings(root)
        .into_iter()
        .filter_map(|(key, _, want)| {
            let have = seen
                .get(&key.to_ascii_lowercase())
                .cloned()
                .unwrap_or_default();
            (!have.eq_ignore_ascii_case(want)).then(|| (key.to_owned(), want.to_owned(), have))
        })
        .collect()
}

/// An account that could log in after hardening.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Account {
    pub(crate) name: String,
    pub(crate) uid: u32,
    pub(crate) sudo: bool,
    pub(crate) keys: usize,
}

/// Groups whose members may use sudo on Debian and Ubuntu (and `wheel`).
const SUDO_GROUPS: [&str; 3] = ["sudo", "admin", "wheel"];
/// Login shells that do not log in.
const NO_SHELL: [&str; 4] = [
    "/usr/sbin/nologin",
    "/sbin/nologin",
    "/bin/false",
    "/usr/bin/false",
];
const KEY_TYPES: [&str; 8] = [
    "ssh-ed25519",
    "ssh-rsa",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
    "ssh-dss",
];

/// Counts the public keys in an `authorized_keys` file. A line counts when
/// one of its words is a key type followed by more data (options such as
/// `from="..."` may come first).
pub(crate) fn count_keys(content: &str) -> usize {
    content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter(|l| {
            let words: Vec<&str> = l.split_whitespace().collect();
            words
                .windows(2)
                .any(|w| KEY_TYPES.contains(&w[0]) && w[1].len() > 16)
        })
        .count()
}

/// Expands `AuthorizedKeysFile` patterns (`%h`, `%u`, `%%`, relative to the
/// home directory) for one account.
pub(crate) fn key_files(patterns: &str, home: &Path, user: &str) -> Vec<PathBuf> {
    patterns
        .split_whitespace()
        .filter(|p| *p != "none")
        .map(|p| {
            let mut out = String::new();
            let mut chars = p.chars();
            while let Some(c) = chars.next() {
                if c != '%' {
                    out.push(c);
                    continue;
                }
                match chars.next() {
                    Some('h') => out.push_str(&home.to_string_lossy()),
                    Some('u') => out.push_str(user),
                    Some('%') => out.push('%'),
                    Some(other) => {
                        out.push('%');
                        out.push(other);
                    }
                    None => out.push('%'),
                }
            }
            let path = PathBuf::from(out);
            if path.is_absolute() {
                path
            } else {
                home.join(path)
            }
        })
        .collect()
}

/// Accounts with a login shell, root included, with their sudo groups and
/// key counts. `authorized_keys` is the `authorizedkeysfile` value of
/// `sshd -T`.
pub(crate) fn accounts(passwd: &str, group: &str, authorized_keys: &str) -> Vec<Account> {
    let mut sudoers: BTreeSet<&str> = BTreeSet::new();
    let mut sudo_gids: BTreeSet<&str> = BTreeSet::new();
    for line in group.lines() {
        let f: Vec<&str> = line.split(':').collect();
        if f.len() >= 4 && SUDO_GROUPS.contains(&f[0]) {
            sudo_gids.insert(f[2]);
            sudoers.extend(f[3].split(',').filter(|m| !m.is_empty()));
        }
    }
    let mut out = Vec::new();
    for line in passwd.lines() {
        let f: Vec<&str> = line.split(':').collect();
        if f.len() < 7 {
            continue;
        }
        let (name, uid, gid, home, shell) = (f[0], f[2], f[3], f[5], f[6]);
        let Ok(uid) = uid.parse::<u32>() else {
            continue;
        };
        if (uid != 0 && uid < 1000) || uid == 65534 || NO_SHELL.contains(&shell) {
            continue;
        }
        let keys = key_files(authorized_keys, Path::new(home), name)
            .iter()
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .map(|c| count_keys(&c))
            .sum();
        out.push(Account {
            name: name.to_owned(),
            uid,
            sudo: uid == 0 || sudoers.contains(name) || sudo_gids.contains(gid),
            keys,
        });
    }
    out
}

/// Refuses hardening that would leave nobody able to log in as an admin.
pub(crate) fn check_access(accounts: &[Account], root: RootLogin) -> anyhow::Result<()> {
    let admins: Vec<&Account> = accounts
        .iter()
        .filter(|a| a.uid != 0 && a.sudo && a.keys > 0)
        .collect();
    let root_keys = accounts.iter().any(|a| a.uid == 0 && a.keys > 0);
    match root {
        RootLogin::No => ensure!(
            !admins.is_empty(),
            "no account other than root can log in with a key and use sudo. Create one \
             (adduser NAME; usermod -aG sudo NAME; copy your public key to \
             ~NAME/.ssh/authorized_keys), or keep root logins with \
             --root-login prohibit-password"
        ),
        RootLogin::ProhibitPassword => ensure!(
            root_keys || !admins.is_empty(),
            "no account has an SSH key in authorized_keys; add your public key first"
        ),
    }
    Ok(())
}

/// One line of `/proc/<pid>/stat`: the command name, parent and start time
/// (clock ticks after boot).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcStat {
    pub(crate) comm: String,
    pub(crate) ppid: u32,
    pub(crate) start_ticks: u64,
}

pub(crate) fn parse_stat(line: &str) -> Option<ProcStat> {
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    let comm = line.get(open + 1..close)?.to_owned();
    // Fields after the command start at field 3 (state); ppid is field 4,
    // starttime field 22.
    let rest: Vec<&str> = line.get(close + 1..)?.split_whitespace().collect();
    Some(ProcStat {
        comm,
        ppid: rest.get(1)?.parse().ok()?,
        start_ticks: rest.get(19)?.parse().ok()?,
    })
}

/// The start time of the SSH login that this process runs in: the nearest
/// ancestor named `sshd` or `sshd-session`. None outside an SSH login.
pub(crate) fn login_start(proc_dir: &Path, pid: u32) -> Option<u64> {
    let mut pid = pid;
    for _ in 0..64 {
        let stat = std::fs::read_to_string(proc_dir.join(pid.to_string()).join("stat")).ok()?;
        let stat = parse_stat(&stat)?;
        if stat.comm == "sshd" || stat.comm == "sshd-session" {
            return Some(stat.start_ticks);
        }
        if stat.ppid <= 1 {
            return None;
        }
        pid = stat.ppid;
    }
    None
}

/// What `harden` leaves for `confirm`: the boot and the moment of the
/// reload, in clock ticks after boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pending {
    pub(crate) boot_id: String,
    pub(crate) applied_ticks: u64,
    pub(crate) root_login: RootLogin,
}

impl Pending {
    fn render(&self) -> String {
        format!(
            "boot_id={}\napplied_ticks={}\nroot_login={}\n",
            self.boot_id,
            self.applied_ticks,
            self.root_login.config()
        )
    }

    fn parse(s: &str) -> anyhow::Result<Self> {
        let mut map = BTreeMap::new();
        for line in s.lines() {
            if let Some((k, v)) = line.split_once('=') {
                map.insert(k.trim(), v.trim());
            }
        }
        let get = |k: &str| map.get(k).copied().context("damaged pending file");
        Ok(Self {
            boot_id: get("boot_id")?.to_owned(),
            applied_ticks: get("applied_ticks")?
                .parse()
                .context("damaged pending file")?,
            root_login: RootLogin::parse(get("root_login")?)?,
        })
    }
}

/// The parts of the host `keel ssh` uses, so tests can replace them.
pub(crate) trait Host {
    /// Directory holding `sshd_config.d`.
    fn ssh_dir(&self) -> PathBuf;
    /// Where the pending file lives (`/etc/keelhost`).
    fn state_dir(&self) -> PathBuf;
    fn proc_dir(&self) -> PathBuf;
    fn etc_dir(&self) -> PathBuf;
    fn is_root(&self) -> bool;
    /// `sshd -t`: Ok or sshd's error text.
    fn sshd_test(&self) -> anyhow::Result<()>;
    /// `sshd -T`.
    fn sshd_effective(&self) -> anyhow::Result<String>;
    /// Arms the rollback timer.
    fn arm_rollback(&self, after: Duration) -> anyhow::Result<()>;
    /// Stops the rollback timer if it is armed.
    fn disarm_rollback(&self) -> anyhow::Result<()>;
    /// Makes a running sshd read its configuration again.
    fn reload_sshd(&self) -> anyhow::Result<()>;
    /// Clock ticks since boot, now.
    fn now_ticks(&self) -> anyhow::Result<u64>;
    fn boot_id(&self) -> anyhow::Result<String>;
    fn pid(&self) -> u32;
    fn out(&self, line: &str);
}

/// The real host.
#[derive(Debug)]
pub(crate) struct System {
    sshd: PathBuf,
    systemctl: PathBuf,
    systemd_run: PathBuf,
    keel: PathBuf,
    state: PathBuf,
}

impl System {
    pub(crate) fn new() -> anyhow::Result<Self> {
        Ok(Self {
            sshd: PathBuf::from("/usr/sbin/sshd"),
            systemctl: PathBuf::from("/usr/bin/systemctl"),
            systemd_run: PathBuf::from("/usr/bin/systemd-run"),
            keel: std::env::current_exe().context("finding the keel binary")?,
            state: std::env::var_os("KEELHOST_ETC_DIR")
                .map_or_else(|| PathBuf::from("/etc/keelhost"), PathBuf::from),
        })
    }

    fn command(program: &Path) -> Command {
        let mut c = Command::new(program);
        c.env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .stdin(std::process::Stdio::null());
        c
    }

    fn run(mut c: Command, what: &str) -> anyhow::Result<String> {
        let out = c.output().with_context(|| format!("running {what}"))?;
        if !out.status.success() {
            bail!(
                "{what} failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl Host for System {
    fn ssh_dir(&self) -> PathBuf {
        PathBuf::from("/etc/ssh")
    }
    fn state_dir(&self) -> PathBuf {
        self.state.clone()
    }
    fn proc_dir(&self) -> PathBuf {
        PathBuf::from("/proc")
    }
    fn etc_dir(&self) -> PathBuf {
        PathBuf::from("/etc")
    }
    fn is_root(&self) -> bool {
        std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0)
    }
    fn sshd_test(&self) -> anyhow::Result<()> {
        let mut c = Self::command(&self.sshd);
        c.arg("-t");
        Self::run(c, "sshd -t").map(|_| ())
    }
    fn sshd_effective(&self) -> anyhow::Result<String> {
        let mut c = Self::command(&self.sshd);
        c.arg("-T");
        Self::run(c, "sshd -T")
    }
    fn arm_rollback(&self, after: Duration) -> anyhow::Result<()> {
        let mut c = Self::command(&self.systemd_run);
        c.arg(format!("--unit={ROLLBACK_UNIT}"))
            .arg(format!("--on-active={}s", after.as_secs()))
            .arg("--timer-property=AccuracySec=1s")
            .arg("--description=Undo keel ssh harden unless confirmed")
            .arg(&self.keel)
            .args(["ssh", "rollback"]);
        Self::run(c, "systemd-run").map(|_| ())
    }
    fn disarm_rollback(&self) -> anyhow::Result<()> {
        // Absent or already stopped is fine. reset-failed clears a failed
        // run, which would otherwise keep the name taken for systemd-run.
        let timer = format!("{ROLLBACK_UNIT}.timer");
        let service = format!("{ROLLBACK_UNIT}.service");
        for verb in ["stop", "reset-failed"] {
            let mut c = Self::command(&self.systemctl);
            c.args([verb, &timer]);
            if verb == "reset-failed" {
                c.arg(&service);
            }
            let _ = c.output();
        }
        Ok(())
    }
    fn reload_sshd(&self) -> anyhow::Result<()> {
        // Reloads a running sshd; with socket activation (Ubuntu 24.04) an
        // idle sshd reads the new file when it next starts.
        let mut c = Self::command(&self.systemctl);
        c.args(["try-reload-or-restart", "ssh.service"]);
        Self::run(c, "systemctl try-reload-or-restart ssh.service").map(|_| ())
    }
    fn now_ticks(&self) -> anyhow::Result<u64> {
        let uptime = std::fs::read_to_string("/proc/uptime").context("reading /proc/uptime")?;
        let secs: f64 = uptime
            .split_whitespace()
            .next()
            .and_then(|s| s.parse().ok())
            .context("parsing /proc/uptime")?;
        let hz = rustix::param::clock_ticks_per_second();
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "uptime is positive and far below 2^52 ticks"
        )]
        Ok((secs * hz as f64) as u64)
    }
    fn boot_id(&self) -> anyhow::Result<String> {
        Ok(std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .context("reading the boot id")?
            .trim()
            .to_owned())
    }
    fn pid(&self) -> u32 {
        std::process::id()
    }
    fn out(&self, line: &str) {
        eprintln!("{line}");
    }
}

fn drop_in(host: &impl Host) -> PathBuf {
    host.ssh_dir().join("sshd_config.d").join(DROP_IN)
}

fn pending_path(host: &impl Host) -> PathBuf {
    host.state_dir().join(PENDING)
}

fn read_pending(host: &impl Host) -> anyhow::Result<Option<Pending>> {
    match std::fs::read_to_string(pending_path(host)) {
        Ok(s) => Pending::parse(&s).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("reading the pending file"),
    }
}

/// Writes `content` to `path` through a temporary file in the same
/// directory, with `mode`.
fn write_file(path: &Path, content: &str, mode: u32) -> anyhow::Result<()> {
    use std::io::Write;
    let dir = path.parent().context("file without a directory")?;
    let tmp = dir.join(format!(
        ".{}.tmp",
        path.file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    f.write_all(content.as_bytes())?;
    f.sync_all()?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn remove_if_present(path: &Path) -> anyhow::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
    }
}

fn effective_value<'a>(effective: &'a str, key: &str) -> Option<&'a str> {
    effective.lines().find_map(|l| {
        l.split_once(' ')
            .filter(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.trim())
    })
}

fn load_accounts(host: &impl Host, effective: &str) -> anyhow::Result<Vec<Account>> {
    let read = |name: &str| {
        let p = host.etc_dir().join(name);
        std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))
    };
    let patterns = effective_value(effective, "authorizedkeysfile")
        .unwrap_or(".ssh/authorized_keys .ssh/authorized_keys2");
    Ok(accounts(&read("passwd")?, &read("group")?, patterns))
}

fn describe(host: &impl Host, accounts: &[Account]) {
    for a in accounts.iter().filter(|a| a.keys > 0 || a.sudo) {
        host.out(&format!(
            "  {}{}: {} key(s){}",
            a.name,
            if a.uid == 0 { " (root)" } else { "" },
            a.keys,
            if a.uid != 0 && a.sudo { ", sudo" } else { "" }
        ));
    }
}

/// Options for `harden`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HardenOptions {
    pub(crate) root_login: RootLogin,
    pub(crate) minutes: u64,
    pub(crate) dry_run: bool,
}

pub(crate) fn harden(host: &impl Host, opts: HardenOptions) -> anyhow::Result<()> {
    ensure!(
        MINUTES.contains(&opts.minutes),
        "--minutes must be between {} and {}",
        MINUTES.start(),
        MINUTES.end()
    );
    ensure!(
        opts.dry_run || host.is_root(),
        "run this as root (sudo keel ssh harden)"
    );
    if let Some(p) = read_pending(host)? {
        bail!(
            "an SSH change made with root login {} is waiting: run `keel ssh confirm` from a new \
             SSH login, or `keel ssh rollback`",
            p.root_login.config()
        );
    }
    let before = host.sshd_effective()?;
    let accounts = load_accounts(host, &before)?;
    host.out("Accounts that can log in with a key:");
    describe(host, &accounts);
    check_access(&accounts, opts.root_login)?;

    let path = drop_in(host);
    let content = render(opts.root_login);
    if opts.dry_run {
        host.out(&format!("Would write {}:", path.display()));
        for line in content.lines() {
            host.out(&format!("  {line}"));
        }
        let now = mismatches(&before, opts.root_login);
        if now.is_empty() {
            host.out("sshd already runs with these settings.");
        } else {
            host.out("This changes:");
            for (key, want, have) in now {
                host.out(&format!("  {key}: {have} -> {want}"));
            }
        }
        return Ok(());
    }

    let dir = path.parent().context("drop-in without a directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    write_file(&path, &content, 0o644)?;
    // From here on, any failure removes the drop-in again.
    let undo = |why: anyhow::Error| -> anyhow::Error {
        let _ = remove_if_present(&path);
        why
    };
    host.sshd_test()
        .map_err(|e| undo(e.context("sshd refused the new settings; nothing was changed")))?;
    let after = host.sshd_effective().map_err(undo)?;
    let wrong = mismatches(&after, opts.root_login);
    if !wrong.is_empty() {
        let list: Vec<String> = wrong
            .iter()
            .map(|(k, want, have)| format!("{k} is {have}, not {want}"))
            .collect();
        return Err(undo(anyhow::anyhow!(
            "another sshd configuration file sets these first: {}. Nothing was changed; \
             remove those lines from sshd_config or the other drop-in and try again",
            list.join("; ")
        )));
    }

    let state = host.state_dir();
    std::fs::create_dir_all(&state).map_err(|e| undo(e.into()))?;
    let pending = Pending {
        boot_id: host.boot_id().map_err(undo)?,
        applied_ticks: 0,
        root_login: opts.root_login,
    };
    let after_secs = Duration::from_secs(opts.minutes * 60);
    host.disarm_rollback().map_err(undo)?;
    host.arm_rollback(after_secs)
        .map_err(|e| undo(e.context("could not arm the rollback timer; nothing was changed")))?;
    let fail = |e: anyhow::Error| -> anyhow::Error {
        let _ = host.disarm_rollback();
        let _ = remove_if_present(&pending_path(host));
        let _ = remove_if_present(&path);
        let _ = host.reload_sshd();
        e
    };
    // The reload time is taken just before the reload: a login that starts
    // later was checked against the new settings.
    let pending = Pending {
        applied_ticks: host.now_ticks().map_err(fail)?,
        ..pending
    };
    write_file(&pending_path(host), &pending.render(), 0o600).map_err(fail)?;
    host.reload_sshd().map_err(fail)?;

    host.out(&format!(
        "SSH now accepts keys only (root login: {}).",
        opts.root_login.config()
    ));
    host.out(&format!(
        "Keep this session open. Open a NEW SSH session{} and run `sudo keel ssh confirm` \
         within {} minutes, or the change is undone.",
        if opts.root_login == RootLogin::No {
            " as your own account"
        } else {
            ""
        },
        opts.minutes
    ));
    Ok(())
}

pub(crate) fn confirm(host: &impl Host) -> anyhow::Result<()> {
    ensure!(host.is_root(), "run this as root (sudo keel ssh confirm)");
    let Some(pending) = read_pending(host)? else {
        bail!("no SSH change is waiting for confirmation");
    };
    ensure!(
        host.boot_id()? == pending.boot_id,
        "the server restarted since `keel ssh harden`; run `keel ssh rollback` and harden again"
    );
    let Some(started) = login_start(&host.proc_dir(), host.pid()) else {
        bail!("run this from an SSH login, not a console");
    };
    ensure!(
        started > pending.applied_ticks,
        "this SSH login started before the change. Open a NEW SSH session and run \
         `sudo keel ssh confirm` there; that proves you can still get in"
    );
    host.disarm_rollback()?;
    // The timer may have fired in between.
    ensure!(
        drop_in(host).exists() && pending_path(host).exists(),
        "the change was already rolled back; run `keel ssh harden` again"
    );
    let effective = host.sshd_effective()?;
    let wrong = mismatches(&effective, pending.root_login);
    if !wrong.is_empty() {
        rollback(host)?;
        bail!(
            "sshd no longer runs with the hardened settings ({} differ); the change was rolled back",
            wrong.len()
        );
    }
    remove_if_present(&pending_path(host))?;
    host.out("Confirmed. SSH stays key-only; the rollback timer is off.");
    Ok(())
}

pub(crate) fn rollback(host: &impl Host) -> anyhow::Result<()> {
    ensure!(host.is_root(), "run this as root (sudo keel ssh rollback)");
    host.disarm_rollback()?;
    let removed = remove_if_present(&drop_in(host))?;
    remove_if_present(&pending_path(host))?;
    if removed {
        host.sshd_test()
            .context("sshd refuses its configuration even without the Keelhost drop-in")?;
        host.reload_sshd()?;
        host.out("Removed the Keelhost SSH settings and reloaded sshd.");
    } else {
        host.out("No Keelhost SSH settings were in place.");
    }
    Ok(())
}

pub(crate) fn status(host: &impl Host) -> anyhow::Result<()> {
    let effective = host.sshd_effective()?;
    let pending = read_pending(host)?;
    let wrong = mismatches(&effective, RootLogin::No);
    let root = effective_value(&effective, "permitrootlogin").unwrap_or("?");
    let hardened = drop_in(host).exists();
    host.out(&format!(
        "Keelhost SSH settings: {}",
        match (hardened, &pending) {
            (true, Some(_)) => "applied, waiting for `keel ssh confirm`",
            (true, None) => "applied and confirmed",
            (false, _) => "not applied",
        }
    ));
    host.out(&format!(
        "Password logins: {}",
        effective_value(&effective, "passwordauthentication").unwrap_or("?")
    ));
    host.out(&format!("Root login: {root}"));
    let other: Vec<&(String, String, String)> = wrong
        .iter()
        .filter(|(k, _, _)| k != "PermitRootLogin")
        .collect();
    if !other.is_empty() {
        host.out("Differs from the hardened settings:");
        for (k, want, have) in other {
            host.out(&format!("  {k}: {have} (hardened: {want})"));
        }
    }
    if host.is_root() {
        host.out("Accounts that can log in with a key:");
        describe(host, &load_accounts(host, &effective)?);
    }
    Ok(())
}

/// `keel ssh <words>`.
pub(crate) fn run(host: &impl Host, words: &[&str]) -> anyhow::Result<()> {
    match words {
        ["status"] => status(host),
        ["harden", rest @ ..] => {
            let mut opts = HardenOptions {
                root_login: RootLogin::No,
                minutes: DEFAULT_MINUTES,
                dry_run: false,
            };
            let mut it = rest.iter();
            while let Some(word) = it.next() {
                match *word {
                    "--dry-run" => opts.dry_run = true,
                    "--root-login" => {
                        opts.root_login =
                            RootLogin::parse(it.next().context("--root-login needs a value")?)?;
                    }
                    "--minutes" => {
                        opts.minutes = it
                            .next()
                            .context("--minutes needs a value")?
                            .parse()
                            .context("--minutes takes a whole number")?;
                    }
                    other => bail!("unknown option for keel ssh harden: {other}"),
                }
            }
            harden(host, opts)
        }
        ["confirm"] => confirm(host),
        ["rollback"] => rollback(host),
        _ => bail!(
            "usage: keel ssh status|harden [--root-login no|prohibit-password] [--minutes N] [--dry-run]|confirm|rollback"
        ),
    }
}

#[cfg(test)]
mod tests;
