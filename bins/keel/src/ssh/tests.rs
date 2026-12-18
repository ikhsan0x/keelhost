// Tests: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::*;

/// `sshd -T` of a stock Ubuntu 24.04 server, trimmed.
const STOCK: &str = "port 22
usepam yes
logingracetime 120
maxauthtries 6
clientaliveinterval 0
clientalivecountmax 3
permitrootlogin without-password
pubkeyauthentication yes
passwordauthentication yes
kbdinteractiveauthentication no
x11forwarding yes
permitemptypasswords no
gatewayports no
allowtcpforwarding yes
allowagentforwarding yes
authenticationmethods any
maxstartups 10:30:100
permittunnel no
authorizedkeysfile .ssh/authorized_keys .ssh/authorized_keys2
";

const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGq8Zz2b3qJ0examplekeyexamplekeyexample kevin@laptop";

struct Fake {
    root: tempfile::TempDir,
    calls: RefCell<Vec<String>>,
    ticks: Cell<u64>,
    pid: Cell<u32>,
    boot: RefCell<String>,
    is_root: Cell<bool>,
    /// An option another file sets first, so the drop-in loses.
    shadow: RefCell<Option<(&'static str, &'static str)>>,
    sshd_t_fails: Cell<bool>,
    arm_fails: Cell<bool>,
}

impl Fake {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for d in [
            "ssh/sshd_config.d",
            "keelhost",
            "proc",
            "etc",
            "home/kevin/.ssh",
            "root/.ssh",
        ] {
            std::fs::create_dir_all(root.path().join(d)).unwrap();
        }
        let home = root.path().join("home/kevin");
        let roothome = root.path().join("root");
        std::fs::write(
            root.path().join("etc/passwd"),
            format!(
                "root:x:0:0:root:{}:/bin/bash\n\
                 daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\n\
                 kevin:x:1000:1000:Kevin:{}:/bin/bash\n\
                 keelhost:x:999:999::/var/lib/keelhost:/usr/sbin/nologin\n\
                 nobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\n",
                roothome.display(),
                home.display()
            ),
        )
        .unwrap();
        std::fs::write(
            root.path().join("etc/group"),
            "root:x:0:\nsudo:x:27:kevin\nkevin:x:1000:\n",
        )
        .unwrap();
        let fake = Self {
            root,
            calls: RefCell::new(Vec::new()),
            ticks: Cell::new(1_000),
            pid: Cell::new(400),
            boot: RefCell::new("boot-a".into()),
            is_root: Cell::new(true),
            shadow: RefCell::new(None),
            sshd_t_fails: Cell::new(false),
            arm_fails: Cell::new(false),
        };
        // init(1) <- sshd listener(100) <- sshd session(200, started at
        // tick 500) <- bash(300) <- keel(400).
        fake.proc(1, "systemd", 0, 1);
        fake.proc(100, "sshd", 1, 10);
        fake.proc(200, "sshd", 100, 500);
        fake.proc(300, "bash", 200, 501);
        fake.proc(400, "keel", 300, 502);
        fake
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.path().join(rel)
    }

    fn proc(&self, pid: u32, comm: &str, ppid: u32, start: u64) {
        let dir = self.path("proc").join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        // pid (comm) state ppid pgrp session tty tpgid flags minflt cminflt
        // majflt cmajflt utime stime cutime cstime priority nice threads
        // itrealvalue starttime ...
        std::fs::write(
            dir.join("stat"),
            format!("{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 {start} 0 0\n"),
        )
        .unwrap();
    }

    fn keys(&self, user_home: &str, content: &str) {
        std::fs::write(self.path(user_home).join(".ssh/authorized_keys"), content).unwrap();
    }

    fn log(&self, call: &str) {
        self.calls.borrow_mut().push(call.to_owned());
    }

    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }

    fn drop_in(&self) -> PathBuf {
        self.path("ssh/sshd_config.d").join(DROP_IN)
    }

    fn pending(&self) -> PathBuf {
        self.path("keelhost").join(PENDING)
    }
}

impl Host for Fake {
    fn ssh_dir(&self) -> PathBuf {
        self.path("ssh")
    }
    fn state_dir(&self) -> PathBuf {
        self.path("keelhost")
    }
    fn proc_dir(&self) -> PathBuf {
        self.path("proc")
    }
    fn etc_dir(&self) -> PathBuf {
        self.path("etc")
    }
    fn is_root(&self) -> bool {
        self.is_root.get()
    }
    fn sshd_test(&self) -> anyhow::Result<()> {
        self.log("sshd -t");
        if self.sshd_t_fails.get() {
            bail!("line 3: Bad configuration option");
        }
        Ok(())
    }
    fn sshd_effective(&self) -> anyhow::Result<String> {
        // First value wins: the shadowing file, then the drop-in, then the
        // stock defaults.
        let mut lines: Vec<String> = Vec::new();
        if let Some((k, v)) = *self.shadow.borrow() {
            lines.push(format!("{} {v}", k.to_ascii_lowercase()));
        }
        if let Ok(conf) = std::fs::read_to_string(self.drop_in()) {
            for l in conf.lines().filter(|l| !l.starts_with('#')) {
                let (k, v) = l.split_once(' ').unwrap();
                let v = if v == "prohibit-password" {
                    "without-password"
                } else {
                    v
                };
                lines.push(format!("{} {v}", k.to_ascii_lowercase()));
            }
        }
        lines.extend(STOCK.lines().map(str::to_owned));
        // sshd -T prints each option once: keep the first.
        let mut seen = std::collections::BTreeSet::new();
        Ok(lines
            .into_iter()
            .filter(|l| seen.insert(l.split(' ').next().unwrap().to_owned()))
            .collect::<Vec<_>>()
            .join("\n"))
    }
    fn arm_rollback(&self, after: Duration) -> anyhow::Result<()> {
        self.log(&format!("arm {}", after.as_secs()));
        if self.arm_fails.get() {
            bail!("systemd-run: no systemd");
        }
        Ok(())
    }
    fn disarm_rollback(&self) -> anyhow::Result<()> {
        self.log("disarm");
        Ok(())
    }
    fn reload_sshd(&self) -> anyhow::Result<()> {
        self.log("reload");
        Ok(())
    }
    fn now_ticks(&self) -> anyhow::Result<u64> {
        Ok(self.ticks.get())
    }
    fn boot_id(&self) -> anyhow::Result<String> {
        Ok(self.boot.borrow().clone())
    }
    fn pid(&self) -> u32 {
        self.pid.get()
    }
    fn out(&self, _line: &str) {}
}

fn opts(root_login: RootLogin) -> HardenOptions {
    HardenOptions {
        root_login,
        minutes: 10,
        dry_run: false,
    }
}

#[test]
fn the_drop_in_sets_every_option_once() {
    let text = render(RootLogin::No);
    assert!(text.contains("\nPasswordAuthentication no\n"));
    assert!(text.contains("\nPermitRootLogin no\n"));
    assert!(text.contains("\nAllowTcpForwarding local\n"));
    let keys: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.split(' ').next().unwrap())
        .collect();
    let unique: std::collections::BTreeSet<&&str> = keys.iter().collect();
    assert_eq!(keys.len(), unique.len());
    assert!(render(RootLogin::ProhibitPassword).contains("\nPermitRootLogin prohibit-password\n"));
}

#[test]
fn stock_settings_differ_and_hardened_ones_match() {
    let stock = mismatches(STOCK, RootLogin::No);
    let keys: Vec<&str> = stock.iter().map(|(k, _, _)| k.as_str()).collect();
    assert!(keys.contains(&"PasswordAuthentication"));
    assert!(keys.contains(&"PermitRootLogin"));
    assert!(!keys.contains(&"KbdInteractiveAuthentication"));
    let f = Fake::new();
    std::fs::write(f.drop_in(), render(RootLogin::ProhibitPassword)).unwrap();
    assert!(mismatches(&f.sshd_effective().unwrap(), RootLogin::ProhibitPassword).is_empty());
}

#[test]
fn keys_are_counted_with_options_and_comments() {
    let text = format!(
        "# my keys\n\n{KEY}\nfrom=\"10.0.0.0/8\",no-pty {KEY}\nssh-rsa short\nnot a key line\n"
    );
    assert_eq!(count_keys(&text), 2);
    assert_eq!(count_keys(""), 0);
}

#[test]
fn authorized_keys_patterns_expand() {
    let home = Path::new("/home/kevin");
    assert_eq!(
        key_files(
            ".ssh/authorized_keys /etc/ssh/keys/%u %h/k%%",
            home,
            "kevin"
        ),
        vec![
            PathBuf::from("/home/kevin/.ssh/authorized_keys"),
            PathBuf::from("/etc/ssh/keys/kevin"),
            PathBuf::from("/home/kevin/k%"),
        ]
    );
    assert!(key_files("none", home, "kevin").is_empty());
}

#[test]
fn accounts_list_login_users_with_sudo_and_keys() {
    let f = Fake::new();
    f.keys("home/kevin", KEY);
    let passwd = std::fs::read_to_string(f.path("etc/passwd")).unwrap();
    let group = std::fs::read_to_string(f.path("etc/group")).unwrap();
    let list = accounts(&passwd, &group, ".ssh/authorized_keys");
    let names: Vec<&str> = list.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["root", "kevin"]);
    assert_eq!(
        list[1],
        Account {
            name: "kevin".into(),
            uid: 1000,
            sudo: true,
            keys: 1
        }
    );
    assert_eq!(list[0].keys, 0);
}

#[test]
fn root_login_off_needs_another_admin_with_a_key() {
    let root_only = [Account {
        name: "root".into(),
        uid: 0,
        sudo: true,
        keys: 1,
    }];
    assert!(check_access(&root_only, RootLogin::No).is_err());
    assert!(check_access(&root_only, RootLogin::ProhibitPassword).is_ok());
    let no_sudo = [Account {
        name: "kevin".into(),
        uid: 1000,
        sudo: false,
        keys: 1,
    }];
    assert!(check_access(&no_sudo, RootLogin::No).is_err());
    assert!(check_access(&no_sudo, RootLogin::ProhibitPassword).is_err());
    assert!(check_access(&[], RootLogin::ProhibitPassword).is_err());
}

#[test]
fn stat_lines_with_odd_command_names_parse() {
    let s = parse_stat("42 (a) b (c)) S 7 42 42 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 12345 0").unwrap();
    assert_eq!(s.comm, "a) b (c)");
    assert_eq!(s.ppid, 7);
    assert_eq!(s.start_ticks, 12345);
    assert!(parse_stat("garbage").is_none());
}

#[test]
fn the_login_is_the_nearest_sshd_ancestor() {
    let f = Fake::new();
    assert_eq!(login_start(&f.path("proc"), 400), Some(500));
    f.proc(500, "sshd-session", 100, 900);
    f.proc(501, "sudo", 500, 901);
    assert_eq!(login_start(&f.path("proc"), 501), Some(900));
    // A console login has no sshd above it.
    f.proc(600, "login", 1, 50);
    f.proc(601, "bash", 600, 51);
    assert_eq!(login_start(&f.path("proc"), 601), None);
}

#[test]
fn harden_writes_checks_arms_then_reloads() {
    let f = Fake::new();
    f.keys("home/kevin", KEY);
    f.ticks.set(700);
    harden(&f, opts(RootLogin::No)).unwrap();
    assert_eq!(f.calls(), ["sshd -t", "disarm", "arm 600", "reload"]);
    assert_eq!(
        std::fs::read_to_string(f.drop_in()).unwrap(),
        render(RootLogin::No)
    );
    let pending = Pending::parse(&std::fs::read_to_string(f.pending()).unwrap()).unwrap();
    assert_eq!(
        pending,
        Pending {
            boot_id: "boot-a".into(),
            applied_ticks: 700,
            root_login: RootLogin::No
        }
    );
    let mode = std::fs::metadata(f.pending()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    // A second harden waits for confirm or rollback.
    assert!(harden(&f, opts(RootLogin::No)).is_err());
}

#[test]
fn harden_refuses_when_it_would_lock_the_owner_out() {
    let f = Fake::new();
    f.keys("root", KEY);
    let err = harden(&f, opts(RootLogin::No)).unwrap_err();
    assert!(err.to_string().contains("sudo"), "{err}");
    assert!(!f.drop_in().exists());
    assert!(f.calls().is_empty());
    harden(&f, opts(RootLogin::ProhibitPassword)).unwrap();
}

#[test]
fn a_dry_run_changes_nothing() {
    let f = Fake::new();
    f.keys("home/kevin", KEY);
    f.is_root.set(false);
    harden(
        &f,
        HardenOptions {
            dry_run: true,
            ..opts(RootLogin::No)
        },
    )
    .unwrap();
    assert!(!f.drop_in().exists());
    assert!(!f.pending().exists());
    assert!(f.calls().is_empty());
}

#[test]
fn a_setting_another_file_wins_undoes_the_change() {
    let f = Fake::new();
    f.keys("home/kevin", KEY);
    *f.shadow.borrow_mut() = Some(("PasswordAuthentication", "yes"));
    let err = harden(&f, opts(RootLogin::No)).unwrap_err();
    assert!(
        err.to_string().contains("PasswordAuthentication is yes"),
        "{err}"
    );
    assert!(!f.drop_in().exists());
    assert!(!f.pending().exists());
    assert!(!f.calls().contains(&"reload".to_owned()));
}

#[test]
fn a_refused_config_or_missing_timer_undoes_the_change() {
    let f = Fake::new();
    f.keys("home/kevin", KEY);
    f.sshd_t_fails.set(true);
    assert!(harden(&f, opts(RootLogin::No)).is_err());
    assert!(!f.drop_in().exists());

    let f = Fake::new();
    f.keys("home/kevin", KEY);
    f.arm_fails.set(true);
    let err = harden(&f, opts(RootLogin::No)).unwrap_err();
    assert!(format!("{err:#}").contains("rollback timer"), "{err:#}");
    assert!(!f.drop_in().exists());
    assert!(!f.pending().exists());
    assert!(!f.calls().contains(&"reload".to_owned()));
}

#[test]
fn confirm_needs_a_login_that_started_after_the_reload() {
    let f = Fake::new();
    f.keys("home/kevin", KEY);
    f.ticks.set(700);
    harden(&f, opts(RootLogin::No)).unwrap();

    // The session that ran harden started at tick 500.
    let err = confirm(&f).unwrap_err();
    assert!(err.to_string().contains("NEW SSH session"), "{err}");
    assert!(f.pending().exists());

    // Not from a console either.
    f.proc(600, "login", 1, 800);
    f.proc(601, "keel", 600, 801);
    f.pid.set(601);
    assert!(confirm(&f).is_err());

    // A login at tick 800, through sudo.
    f.proc(700, "sshd", 100, 800);
    f.proc(701, "bash", 700, 801);
    f.proc(702, "sudo", 701, 802);
    f.proc(703, "keel", 702, 803);
    f.pid.set(703);
    confirm(&f).unwrap();
    assert!(!f.pending().exists());
    assert!(f.drop_in().exists());
    assert_eq!(f.calls().last().unwrap(), "disarm");
    assert!(confirm(&f).is_err());
}

#[test]
fn confirm_after_a_restart_or_a_rollback_fails() {
    let f = Fake::new();
    f.keys("home/kevin", KEY);
    f.ticks.set(100);
    harden(&f, opts(RootLogin::No)).unwrap();
    *f.boot.borrow_mut() = "boot-b".into();
    assert!(confirm(&f).unwrap_err().to_string().contains("restarted"));
    *f.boot.borrow_mut() = "boot-a".into();

    // The timer fired between the checks: the drop-in is gone.
    std::fs::remove_file(f.drop_in()).unwrap();
    assert!(confirm(&f).unwrap_err().to_string().contains("rolled back"));
}

#[test]
fn rollback_removes_only_the_drop_in() {
    let f = Fake::new();
    f.keys("home/kevin", KEY);
    let other = f.path("ssh/sshd_config.d/50-cloud-init.conf");
    std::fs::write(&other, "PasswordAuthentication yes\n").unwrap();
    harden(&f, opts(RootLogin::ProhibitPassword)).unwrap();
    f.calls.borrow_mut().clear();
    rollback(&f).unwrap();
    assert!(!f.drop_in().exists());
    assert!(!f.pending().exists());
    assert!(other.exists());
    assert_eq!(f.calls(), ["disarm", "sshd -t", "reload"]);
    // Again: nothing to do, no reload.
    f.calls.borrow_mut().clear();
    rollback(&f).unwrap();
    assert_eq!(f.calls(), ["disarm"]);
}

#[test]
fn commands_parse_their_options() {
    let f = Fake::new();
    f.keys("root", KEY);
    assert!(run(&f, &["harden", "--minutes", "1"]).is_err());
    assert!(run(&f, &["harden", "--root-login", "yes"]).is_err());
    assert!(run(&f, &["harden", "--bogus"]).is_err());
    assert!(run(&f, &["nope"]).is_err());
    run(
        &f,
        &[
            "harden",
            "--root-login",
            "prohibit-password",
            "--minutes",
            "5",
        ],
    )
    .unwrap();
    assert!(f.calls().contains(&"arm 300".to_owned()));
    run(&f, &["status"]).unwrap();
    run(&f, &["rollback"]).unwrap();
}

#[test]
fn only_root_changes_anything() {
    let f = Fake::new();
    f.keys("home/kevin", KEY);
    f.is_root.set(false);
    assert!(harden(&f, opts(RootLogin::No)).is_err());
    assert!(confirm(&f).is_err());
    assert!(rollback(&f).is_err());
    assert!(f.calls().is_empty());
}
