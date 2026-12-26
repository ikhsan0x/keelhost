// Tests: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::apply::{Reason, apply, ensure_not_interrupted, previous, roll_back};
use super::host::{Host, listen_from};
use super::release::{Archive, RELEASE_KEYS, SIGNER, Version, find_archive, has_key};
use super::*;

fn v(s: &str) -> Version {
    s.parse().unwrap()
}

// ---- versions and checksums

#[test]
fn versions_are_three_plain_numbers_and_compare_as_numbers() {
    assert_eq!(v("0.10.2").to_string(), "0.10.2");
    assert!(v("0.10.0") > v("0.9.9"));
    assert!(v("1.0.0") > v("0.99.99"));
    for bad in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "1.2.x",
        "v1.2.3",
        "1.2.3-rc1",
        "01.2.3",
        "1.2.+3",
        "1. 2.3",
        "1.2.99999999999",
    ] {
        assert!(bad.parse::<Version>().is_err(), "{bad:?}");
    }
}

const HASH: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

#[test]
fn the_version_comes_from_the_signed_file_name() {
    let sums = format!(
        "{HASH}  keelhost-0.2.0-linux-amd64.spdx.json\n\
         {HASH}  keelhost-0.2.0-linux-amd64.tar.gz\n\
         {HASH} *keelhost-0.2.0-linux-arm64.tar.gz\n"
    );
    let a = find_archive(&sums, "amd64").unwrap();
    assert_eq!(a.version, v("0.2.0"));
    assert_eq!(a.name, "keelhost-0.2.0-linux-amd64.tar.gz");
    assert_eq!(a.sha256, HASH);
    assert_eq!(a.top_dir(), "keelhost-0.2.0");
    assert_eq!(find_archive(&sums, "arm64").unwrap().version, v("0.2.0"));
    assert!(find_archive(&sums, "riscv64").is_err());
}

#[test]
fn odd_checksum_files_are_refused() {
    let line = |hash: &str, name: &str| format!("{hash}  {name}\n");
    let good = line(HASH, "keelhost-0.2.0-linux-amd64.tar.gz");
    for bad in [
        // Two builds for one machine: which one counts?
        format!("{good}{}", line(HASH, "keelhost-0.3.0-linux-amd64.tar.gz")),
        line("abc", "keelhost-0.2.0-linux-amd64.tar.gz"),
        line(HASH, "keelhost-../../x-linux-amd64.tar.gz"),
        line(HASH, "keelhost-0.2.0/../x-linux-amd64.tar.gz"),
        line(HASH, "other-0.2.0-linux-amd64.tar.gz"),
        String::new(),
    ] {
        assert!(find_archive(&bad, "amd64").is_err(), "{bad:?}");
    }
}

#[test]
fn an_older_or_equal_version_is_refused() {
    assert!(check_newer(v("0.2.0"), v("0.1.9")).is_ok());
    let err = check_newer(v("0.1.0"), v("0.2.0")).unwrap_err().to_string();
    assert!(err.contains("keel update rollback"), "{err}");
    assert!(check_newer(v("0.2.0"), v("0.2.0")).is_err());
}

#[test]
fn options() {
    assert_eq!(parse(&[]).unwrap(), Options::default());
    let o = parse(&["--check", "--version", "v1.2.3", "--from", "/x"]).unwrap();
    assert!(o.check);
    assert_eq!(o.version, Some(v("1.2.3")));
    assert_eq!(o.from, Some(PathBuf::from("/x")));
    for bad in [
        &["--version"][..],
        &["--version", "x"],
        &["--from"],
        &["now"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn the_panels_address_comes_from_its_unit() {
    assert_eq!(
        listen_from("KEELHOST_LISTEN=127.0.0.1:8470 A=b KEELHOST_LISTEN=127.0.0.1:9000\n"),
        Some("127.0.0.1:9000".into())
    );
    assert_eq!(listen_from("\n"), None);
}

#[test]
fn the_built_in_key_file_is_well_formed() {
    for line in RELEASE_KEYS.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(words[0], SIGNER, "{line}");
        assert_eq!(words[1], format!("namespaces=\"{SIGNER}\""), "{line}");
        assert_eq!(words[2], "ssh-ed25519", "{line}");
    }
}

// ---- signatures, with real keys and the real ssh-keygen

struct Signer {
    dir: tempfile::TempDir,
}

impl Signer {
    /// `None` when this machine has no ssh-keygen.
    fn new() -> Option<Self> {
        if !Path::new(SSH_KEYGEN).exists() {
            // CI has it; a silent pass there would hide a broken check.
            assert!(std::env::var_os("CI").is_none(), "{SSH_KEYGEN} is missing");
            eprintln!("skipped: {SSH_KEYGEN} is missing");
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        let ok = Command::new(SSH_KEYGEN)
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(dir.path().join("key"))
            .status()
            .unwrap();
        assert!(ok.success());
        Some(Self { dir })
    }

    fn allowed(&self) -> String {
        let public = std::fs::read_to_string(self.dir.path().join("key.pub")).unwrap();
        format!("# comment\n{SIGNER} namespaces=\"{SIGNER}\" {public}")
    }

    fn sign(&self, data: &[u8], namespace: &str) -> Vec<u8> {
        let file = self.dir.path().join("data");
        let sig = self.dir.path().join("data.sig");
        let _ = std::fs::remove_file(&sig);
        std::fs::write(&file, data).unwrap();
        let ok = Command::new(SSH_KEYGEN)
            .args(["-q", "-Y", "sign", "-n", namespace, "-f"])
            .arg(self.dir.path().join("key"))
            .arg(&file)
            .status()
            .unwrap();
        assert!(ok.success());
        std::fs::read(&sig).unwrap()
    }
}

fn verify(keys: &str, sums: &[u8], sig: &[u8]) -> anyhow::Result<()> {
    let scratch = tempfile::tempdir().unwrap();
    let result = release::verify_signature(Path::new(SSH_KEYGEN), keys, sums, sig, scratch.path());
    assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 0);
    result
}

#[test]
fn only_a_signature_by_a_listed_key_over_the_same_bytes_counts() {
    let (Some(ours), Some(theirs)) = (Signer::new(), Signer::new()) else {
        return;
    };
    let sums = b"some checksums\n";
    let sig = ours.sign(sums, SIGNER);
    verify(&ours.allowed(), sums, &sig).unwrap();
    // Changing the key: a release may be signed by either.
    verify(
        &format!("{}{}", theirs.allowed(), ours.allowed()),
        sums,
        &sig,
    )
    .unwrap();

    assert!(verify(&theirs.allowed(), sums, &sig).is_err());
    assert!(verify(&ours.allowed(), b"other checksums\n", &sig).is_err());
    assert!(verify(&ours.allowed(), sums, b"").is_err());
    assert!(verify(&ours.allowed(), sums, b"garbage").is_err());
    // The same key, used for something else (a commit, a login).
    let git = ours.sign(sums, "git");
    assert!(verify(&ours.allowed(), sums, &git).is_err());
}

#[test]
fn only_leftovers_of_updates_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    let kept = Scratch::new(dir.path()).unwrap();
    std::fs::write(kept.path().join("file"), "x").unwrap();
    std::fs::create_dir(dir.path().join("previous")).unwrap();
    std::mem::forget(kept);
    drop(Scratch::new(dir.path()).unwrap());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    release::remove_stale(dir.path()).unwrap();
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].file_name(), "previous");
}

#[test]
fn a_keel_without_a_key_installs_nothing() {
    assert!(!has_key("# only a comment\n\n"));
    let err = verify("# only a comment\n", b"x", b"y").unwrap_err();
    assert!(err.to_string().contains("without a release key"), "{err}");
}

// ---- downloads

/// Builds a release archive with `keel` as given, and its two companions.
fn make_release(dir: &Path, version: &str, signer: &Signer) -> Archive {
    let top = format!("keelhost-{version}");
    let tree = dir.join("tree").join(&top);
    std::fs::create_dir_all(tree.join("bundle")).unwrap();
    std::fs::write(tree.join("bundle/keel"), version).unwrap();
    let name = format!("{top}-linux-{}.tar.gz", release::arch());
    let ok = Command::new("tar")
        .arg("-czf")
        .arg(dir.join(&name))
        .arg("-C")
        .arg(dir.join("tree"))
        .arg(&top)
        .status()
        .unwrap();
    assert!(ok.success());
    let sha256 = {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(
            std::fs::read(dir.join(&name)).unwrap(),
        ))
    };
    let sums = format!("{sha256}  {name}\n");
    std::fs::write(dir.join("SHA256SUMS"), &sums).unwrap();
    std::fs::write(
        dir.join("SHA256SUMS.sig"),
        signer.sign(sums.as_bytes(), SIGNER),
    )
    .unwrap();
    Archive {
        version: v(version),
        name,
        sha256,
    }
}

async fn serve(server: &MockServer, url: &str, body: Vec<u8>) {
    Mock::given(method("GET"))
        .and(path(url))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body))
        .mount(server)
        .await;
}

#[test]
fn a_release_is_fetched_checked_and_unpacked_from_the_web() {
    let Some(signer) = Signer::new() else { return };
    crate::block_on(async {
        let files = tempfile::tempdir().unwrap();
        let made = make_release(files.path(), "0.2.0", &signer);
        let server = MockServer::start().await;
        let read = |name: &str| std::fs::read(files.path().join(name)).unwrap();
        for at in ["latest/download", "download/v0.2.0"] {
            serve(&server, &format!("/r/{at}/SHA256SUMS"), read("SHA256SUMS")).await;
            serve(
                &server,
                &format!("/r/{at}/SHA256SUMS.sig"),
                read("SHA256SUMS.sig"),
            )
            .await;
        }
        serve(
            &server,
            &format!("/r/download/v0.2.0/{}", made.name),
            read(&made.name),
        )
        .await;

        let source = Source::web(&format!("{}/r/", server.uri()), false).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let keys = signer.allowed();
        for version in [None, Some(v("0.2.0"))] {
            let archive = signed_archive(&source, version, &keys, scratch.path())
                .await
                .unwrap();
            assert_eq!(archive, made);
        }
        let dir = unpack(&source, &made, scratch.path()).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("bundle/keel")).unwrap(),
            "0.2.0"
        );
        assert!(!scratch.path().join("release.tar.gz").exists());

        let missing = signed_archive(&source, Some(v("0.3.0")), &keys, scratch.path()).await;
        assert!(missing.unwrap_err().to_string().contains("does not exist"));
        // The real client never talks plain HTTP.
        let https = Source::web(&server.uri(), true).unwrap();
        assert!(https.sums(None).await.is_err());
        anyhow::Ok(())
    })
    .unwrap();
}

#[test]
fn a_changed_or_renamed_release_is_refused() {
    let Some(signer) = Signer::new() else { return };
    crate::block_on(async {
        let files = tempfile::tempdir().unwrap();
        let made = make_release(files.path(), "0.2.0", &signer);
        let source = Source::Directory(files.path().to_path_buf());
        let scratch = tempfile::tempdir().unwrap();
        let keys = signer.allowed();

        // Asked for 0.3.0, served an old but validly signed 0.2.0.
        let err = signed_archive(&source, Some(v("0.3.0")), &keys, scratch.path())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("asked for 0.3.0"), "{err}");

        // One more byte in the archive.
        let mut bytes = std::fs::read(files.path().join(&made.name)).unwrap();
        bytes.push(0);
        std::fs::write(files.path().join(&made.name), bytes).unwrap();
        let err = unpack(&source, &made, scratch.path()).await.unwrap_err();
        assert!(err.to_string().contains("signed checksum"), "{err}");
        assert!(!scratch.path().join("keelhost-0.2.0").exists());

        // A different version in the checksums.
        let sums = std::fs::read_to_string(files.path().join("SHA256SUMS")).unwrap();
        std::fs::write(
            files.path().join("SHA256SUMS"),
            sums.replace("0.2.0", "9.9.9"),
        )
        .unwrap();
        assert!(
            signed_archive(&source, None, &keys, scratch.path())
                .await
                .is_err()
        );
        anyhow::Ok(())
    })
    .unwrap();
}

// ---- installing and going back

const OLD_DB: &str = "0001_init";
type Installer = Box<dyn Fn(&Fake) -> anyhow::Result<()>>;

/// A server in a temporary directory. `install` is what the new release's
/// installer does.
struct Fake {
    root: tempfile::TempDir,
    calls: RefCell<Vec<String>>,
    lines: RefCell<Vec<String>>,
    installed: RefCell<Option<Version>>,
    panel: RefCell<Option<String>>,
    down: RefCell<Vec<&'static str>>,
    failed: Cell<bool>,
    install: Installer,
    pauses: Cell<u32>,
    free: Cell<u64>,
    /// Whether the host firewall's rules are loaded.
    firewall: Cell<bool>,
}

impl Fake {
    /// Version 0.1.0 with a panel, a Caddy and one database migration.
    fn new(install: impl Fn(&Fake) -> anyhow::Result<()> + 'static) -> Self {
        let fake = Self {
            root: tempfile::tempdir().unwrap(),
            calls: RefCell::default(),
            lines: RefCell::default(),
            installed: RefCell::new(Some(v("0.1.0"))),
            panel: RefCell::new(Some("0.1.0".into())),
            down: RefCell::default(),
            failed: Cell::new(false),
            install: Box::new(install),
            pauses: Cell::new(0),
            free: Cell::new(u64::MAX),
            firewall: Cell::new(false),
        };
        for (path, content) in [
            ("usr/lib/keelhost/keelhost", "panel 0.1.0"),
            ("usr/lib/keelhost/gone-in-new", "old only"),
            ("usr/share/keelhost/web/200.html", "ui 0.1.0"),
            ("usr/bin/caddy", "caddy 1"),
            ("etc/docker/daemon.json", "{}"),
            ("etc/systemd/system/keelhost.service", "unit 0.1.0"),
        ] {
            fake.write(path, content);
        }
        std::fs::create_dir_all(fake.releases_dir()).unwrap();
        std::fs::create_dir_all(fake.state_dir()).unwrap();
        for db in ["state.db", "metrics.db"] {
            fake.migrate(db, OLD_DB);
        }
        let release = fake.release();
        std::fs::create_dir_all(release.join("packaging/installer")).unwrap();
        std::fs::write(
            release.join("packaging/installer/managed-paths"),
            "# list\n/usr/lib/keelhost\n/usr/share/keelhost/web\n/usr/bin/caddy\n\
             /etc/docker/daemon.json\n/etc/systemd/system/keelhost.service\n\
             /etc/systemd/system/keelhost-new.service\n/etc/new/keelhost.conf\n\
             /etc/systemd/system/keelhost-hostfw.service\n",
        )
        .unwrap();
        fake
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.path().join(path)
    }
    fn release(&self) -> PathBuf {
        self.at("release")
    }
    fn write(&self, path: &str, content: &str) {
        let p = self.at(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.at(path)).unwrap()
    }
    fn migrate(&self, db: &str, name: &str) {
        let conn = rusqlite::Connection::open(self.state_dir().join(db)).unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS schema_migrations (name TEXT PRIMARY KEY);
             INSERT INTO schema_migrations VALUES ('{name}');"
        ))
        .unwrap();
    }
    fn migrations(&self, db: &str) -> Vec<String> {
        kh_store::applied_migrations(&self.state_dir().join(db)).unwrap()
    }

    /// What a good installer of 0.2.0 leaves.
    fn become_new(&self) {
        std::fs::remove_file(self.at("usr/lib/keelhost/gone-in-new")).unwrap();
        self.write("usr/lib/keelhost/keelhost", "panel 0.2.0");
        self.write("usr/lib/keelhost/added", "new only");
        self.write("usr/share/keelhost/web/200.html", "ui 0.2.0");
        self.write("usr/share/keelhost/web/new.js", "new only");
        self.write("usr/bin/caddy", "caddy 2");
        self.write("etc/systemd/system/keelhost-new.service", "new unit");
        self.write("etc/new/keelhost.conf", "new conf");
        *self.installed.borrow_mut() = Some(v("0.2.0"));
        *self.panel.borrow_mut() = Some("0.2.0".into());
    }

    fn assert_old_files(&self) {
        assert_eq!(self.read("usr/lib/keelhost/keelhost"), "panel 0.1.0");
        assert_eq!(self.read("usr/lib/keelhost/gone-in-new"), "old only");
        assert_eq!(self.read("usr/share/keelhost/web/200.html"), "ui 0.1.0");
        assert_eq!(self.read("usr/bin/caddy"), "caddy 1");
        for new in [
            "usr/lib/keelhost/added",
            "usr/share/keelhost/web/new.js",
            "etc/systemd/system/keelhost-new.service",
            "etc/new/keelhost.conf",
        ] {
            assert!(!self.at(new).exists(), "{new} is still there");
        }
    }

    fn called(&self, call: &str) -> bool {
        self.calls.borrow().iter().any(|c| c == call)
    }
}

impl Host for Fake {
    fn root(&self) -> &Path {
        self.root.path()
    }
    fn releases_dir(&self) -> PathBuf {
        self.at("var/lib/keelhost-releases")
    }
    fn state_dir(&self) -> PathBuf {
        self.at("var/lib/keelhost")
    }
    fn free_bytes(&self, _: &Path) -> anyhow::Result<u64> {
        Ok(self.free.get())
    }
    fn installed_version(&self) -> Option<Version> {
        *self.installed.borrow()
    }
    fn copy(&self, from: &Path, to: &Path) -> anyhow::Result<()> {
        let status = Command::new("cp").arg("-a").arg(from).arg(to).status()?;
        anyhow::ensure!(status.success());
        Ok(())
    }
    fn systemctl(&self, args: &[&str]) -> anyhow::Result<()> {
        // The old panel answers again once its files are back.
        if args == ["restart", "keelhost.service"]
            && self.read("usr/lib/keelhost/keelhost") == "panel 0.1.0"
        {
            *self.panel.borrow_mut() = Some("0.1.0".into());
            self.down.borrow_mut().clear();
            self.failed.set(false);
        }
        self.calls.borrow_mut().push(args.join(" "));
        Ok(())
    }
    fn is_active(&self, unit: &str) -> bool {
        !self.down.borrow().contains(&unit)
    }
    fn has_failed(&self, unit: &str) -> bool {
        unit == "keelhost.service" && self.failed.get()
    }
    fn unload_firewall(&self) -> anyhow::Result<bool> {
        self.calls.borrow_mut().push("unload firewall".into());
        Ok(self.firewall.replace(false))
    }
    fn run_installer(&self, release: &Path) -> anyhow::Result<()> {
        assert_eq!(release, self.release());
        assert!(self.releases_dir().join("update.pending").exists());
        self.calls.borrow_mut().push("installer".into());
        (self.install)(self)
    }
    fn panel_version(&self) -> Option<String> {
        self.panel.borrow().clone()
    }
    fn pause(&self, _: Duration) {
        self.pauses.set(self.pauses.get() + 1);
    }
    fn out(&self, line: &str) {
        self.lines.borrow_mut().push(line.to_owned());
    }
}

#[test]
fn an_update_installs_and_keeps_the_old_version_aside() {
    let fake = Fake::new(|f| {
        f.become_new();
        Ok(())
    });
    apply(&fake, &fake.release(), v("0.2.0")).unwrap();
    assert_eq!(fake.read("usr/lib/keelhost/keelhost"), "panel 0.2.0");
    assert_eq!(previous(&fake).unwrap(), "0.1.0");
    ensure_not_interrupted(&fake).unwrap();
    // The databases were copied with the panel stopped.
    let calls = fake.calls.borrow();
    assert_eq!(calls[0], "stop keelhost.service keelhost-helper.service");
    assert_eq!(calls[1], "installer");
    assert!(
        fake.at("var/lib/keelhost-releases/previous/state/state.db")
            .exists()
    );
}

#[test]
fn a_failed_installer_puts_files_and_databases_back() {
    let fake = Fake::new(|f| {
        f.become_new();
        f.migrate("state.db", "0002_new");
        f.migrate("metrics.db", "0002_new");
        anyhow::bail!("disk full")
    });
    let err = format!(
        "{:#}",
        apply(&fake, &fake.release(), v("0.2.0")).unwrap_err()
    );
    assert!(err.contains("0.1.0 is running again"), "{err}");
    assert!(err.contains("disk full"), "{err}");
    fake.assert_old_files();
    assert_eq!(fake.migrations("state.db"), [OLD_DB]);
    assert_eq!(fake.migrations("metrics.db"), [OLD_DB]);
    // The newer database is kept, not thrown away.
    let kept = std::fs::read_dir(fake.state_dir())
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("state.db.before-rollback-")
        })
        .count();
    assert_eq!(kept, 1);
    assert!(fake.called("disable --now keelhost-new.service"));
    assert!(fake.called("restart caddy.service"));
    assert!(
        !fake.called("restart docker.service"),
        "its config is the same"
    );
    ensure_not_interrupted(&fake).unwrap();
    assert!(previous(&fake).is_err(), "nothing left to go back to");
}

/// The unit of the host firewall leaves its rules loaded when it stops.
/// A version from before the firewall could not remove them.
#[test]
fn going_back_to_a_version_without_the_firewall_opens_the_ports_again() {
    const UNIT: &str = "etc/systemd/system/keelhost-hostfw.service";
    let updated = |had_it: bool| {
        let fake = Fake::new(|f| {
            f.become_new();
            f.write(UNIT, "firewall");
            Ok(())
        });
        if had_it {
            fake.write(UNIT, "firewall");
        }
        apply(&fake, &fake.release(), v("0.2.0")).unwrap();
        fake.firewall.set(true);
        roll_back(&fake, Reason::Asked).unwrap();
        fake
    };
    let fake = updated(false);
    assert!(!fake.firewall.get());
    let calls = fake.calls.borrow();
    let at = |what: &str| calls.iter().position(|c| c == what).unwrap();
    // Not while the helper runs: it would load the rules again.
    assert!(at("unload firewall") > at("stop keelhost.service keelhost-helper.service"));
    assert!(
        fake.lines
            .borrow()
            .iter()
            .any(|l| l.contains("firewall is off"))
    );

    let fake = updated(true);
    assert!(fake.firewall.get(), "the old version looks after it");
}

#[test]
fn a_panel_that_does_not_come_up_goes_back() {
    for broken in [
        // Never answers.
        (|f: &Fake| *f.panel.borrow_mut() = None) as fn(&Fake),
        // The old process is still there.
        |f| *f.panel.borrow_mut() = Some("0.1.0".into()),
        // The panel answers, but the helper keeps crashing.
        |f| f.down.borrow_mut().push("keelhost-helper.service"),
    ] {
        let fake = Fake::new(move |f| {
            f.become_new();
            broken(f);
            Ok(())
        });
        apply(&fake, &fake.release(), v("0.2.0")).unwrap_err();
        fake.assert_old_files();
        assert!(fake.pauses.get() >= 90, "it waited first");
        assert_eq!(fake.panel_version().as_deref(), Some("0.1.0"));
    }
}

#[test]
fn a_panel_that_systemd_gave_up_on_goes_back_at_once() {
    let fake = Fake::new(|f| {
        f.become_new();
        *f.panel.borrow_mut() = None;
        f.failed.set(true);
        Ok(())
    });
    let err = apply(&fake, &fake.release(), v("0.2.0")).unwrap_err();
    assert!(format!("{err:#}").contains("does not start"), "{err:#}");
    fake.assert_old_files();
    assert!(fake.pauses.get() < 5, "it did not wait 90 times");
    // Without this, systemd refuses to start the old panel so soon.
    let calls = fake.calls.borrow();
    let at = |what: &str| calls.iter().position(|c| c.starts_with(what)).unwrap();
    assert!(at("reset-failed") < at("restart keelhost.service"));
}

#[test]
fn a_service_that_was_off_before_does_not_fail_the_update() {
    let fake = Fake::new(|f| {
        f.become_new();
        Ok(())
    });
    fake.down.borrow_mut().push("caddy.service");
    apply(&fake, &fake.release(), v("0.2.0")).unwrap();
}

#[test]
fn nothing_changes_when_the_old_version_cannot_be_saved() {
    let fake = Fake::new(|_| panic!("the installer must not run"));
    fake.free.set(1024);
    let err = apply(&fake, &fake.release(), v("0.2.0")).unwrap_err();
    assert!(format!("{err:#}").contains("must be free"), "{err:#}");
    fake.assert_old_files();
    assert!(fake.called("start keelhost-helper.service keelhost.service"));
    ensure_not_interrupted(&fake).unwrap();
}

#[test]
fn apply_refuses_a_downgrade_itself() {
    let fake = Fake::new(|_| panic!("the installer must not run"));
    *fake.installed.borrow_mut() = Some(v("0.2.0"));
    for old in ["0.1.0", "0.2.0"] {
        assert!(apply(&fake, &fake.release(), v(old)).is_err());
    }
    assert!(fake.calls.borrow().is_empty());
}

#[test]
fn a_rollback_keeps_todays_database_when_its_structure_is_the_same() {
    let fake = Fake::new(|f| {
        f.become_new();
        Ok(())
    });
    apply(&fake, &fake.release(), v("0.2.0")).unwrap();
    let conn = rusqlite::Connection::open(fake.state_dir().join("state.db")).unwrap();
    conn.execute_batch("CREATE TABLE made_after_the_update (x);")
        .unwrap();
    drop(conn);
    roll_back(&fake, Reason::Asked).unwrap();
    fake.assert_old_files();
    let conn = rusqlite::Connection::open(fake.state_dir().join("state.db")).unwrap();
    conn.execute_batch("SELECT * FROM made_after_the_update")
        .unwrap();
}

#[test]
fn a_rollback_restores_the_database_after_a_migration() {
    let fake = Fake::new(|f| {
        f.become_new();
        f.migrate("state.db", "0002_new");
        Ok(())
    });
    apply(&fake, &fake.release(), v("0.2.0")).unwrap();
    assert_eq!(fake.migrations("state.db"), [OLD_DB, "0002_new"]);
    roll_back(&fake, Reason::Asked).unwrap();
    assert_eq!(fake.migrations("state.db"), [OLD_DB]);
    assert!(roll_back(&fake, Reason::Asked).is_err(), "only once");
}

#[test]
fn an_interrupted_update_blocks_the_next_one_until_it_is_undone() {
    let fake = Fake::new(|f| {
        f.become_new();
        Ok(())
    });
    apply(&fake, &fake.release(), v("0.2.0")).unwrap();
    // As if the server lost power while the installer ran.
    std::fs::write(fake.releases_dir().join("update.pending"), "0.2.0").unwrap();
    let err = apply(&fake, &fake.release(), v("0.3.0")).unwrap_err();
    assert!(err.to_string().contains("rollback"), "{err}");
    roll_back(&fake, Reason::Asked).unwrap();
    fake.assert_old_files();
    ensure_not_interrupted(&fake).unwrap();
}

/// Root must not follow what a compromised panel leaves in its directory.
#[test]
fn links_in_the_panels_directory_are_never_followed() {
    for name in ["state.db", "state.db-wal", "metrics.db-shm"] {
        let fake = Fake::new(|_| panic!("the installer must not run"));
        let target = fake.at("root-only");
        std::fs::write(&target, "secret").unwrap();
        let link = fake.state_dir().join(name);
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let err = apply(&fake, &fake.release(), v("0.2.0")).unwrap_err();
        assert!(format!("{err:#}").contains("not a plain file"), "{err:#}");
        assert_eq!(fake.read("root-only"), "secret");
        fake.assert_old_files();
        ensure_not_interrupted(&fake).unwrap();
    }
}

#[test]
fn a_rollback_replaces_a_link_instead_of_writing_through_it() {
    let fake = Fake::new(|f| {
        f.become_new();
        Ok(())
    });
    apply(&fake, &fake.release(), v("0.2.0")).unwrap();
    fake.write("root-only", "secret");
    for name in ["state.db", ".state.db.keel-rollback"] {
        let link = fake.state_dir().join(name);
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(fake.at("root-only"), &link).unwrap();
    }
    roll_back(&fake, Reason::Asked).unwrap();
    assert_eq!(fake.read("root-only"), "secret");
    let db = std::fs::symlink_metadata(fake.state_dir().join("state.db")).unwrap();
    assert!(db.is_file());
    assert_eq!(fake.migrations("state.db"), [OLD_DB]);
}

#[test]
fn managed_paths_must_be_plain_and_absolute() {
    for bad in [
        "",
        "# only a comment\n",
        "usr/lib\n",
        "/\n",
        "/usr\n",
        "/usr/../etc\n",
        "/a//b\n",
    ] {
        let fake = Fake::new(|_| panic!("the installer must not run"));
        std::fs::write(
            fake.release().join("packaging/installer/managed-paths"),
            bad,
        )
        .unwrap();
        assert!(
            apply(&fake, &fake.release(), v("0.2.0")).is_err(),
            "{bad:?}"
        );
        assert!(fake.calls.borrow().is_empty());
    }
}
