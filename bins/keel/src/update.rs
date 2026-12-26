//! `keel update`: installs a newer signed release, and goes back to the
//! old one by itself when the new one does not come up (ADR-0024).
//!
//! This `keel` finds the release, checks its signature and checksum,
//! refuses anything that is not newer, and unpacks it into a directory
//! only root can enter. The release's own `keel` does the rest
//! ([`apply`]), in a systemd unit of its own, so a dropped SSH connection
//! cannot stop it halfway.
//!
//! Between versions, these stay the same, because an older `keel` relies
//! on them: the names of the three release files, the archive's layout
//! (`keelhost-<version>/bundle/keel`), `keel version` and
//! `keel update apply DIR`.

mod apply;
mod fetch;
mod host;
mod release;
mod saved;
#[cfg(test)]
mod tests;

use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail, ensure};

use apply::Reason;
use fetch::Source;
use host::{Host, System, command, run as run_command, version_of};
use release::{Archive, RELEASE_KEYS, Scratch, Version};

const SSH_KEYGEN: &str = "/usr/bin/ssh-keygen";
/// The systemd unit that installs; its name also keeps two from running.
const UNIT: &str = "keelhost-update.service";
const LOG: &str = "update.log";
/// Room for the download and the unpacked release.
const DOWNLOAD_BYTES: u64 = 600 * 1024 * 1024;

const USAGE: &str = "usage: keel update [--check] [--version X.Y.Z] [--from DIR]
       keel update rollback [--yes]";

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    check: bool,
    version: Option<Version>,
    from: Option<PathBuf>,
}

fn parse(args: &[&str]) -> anyhow::Result<Options> {
    let mut out = Options::default();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match *word {
            "--check" => out.check = true,
            "--version" => {
                let v = words.next().context("--version needs a version")?;
                out.version = Some(v.strip_prefix('v').unwrap_or(v).parse()?);
            }
            "--from" => {
                out.from = Some(words.next().context("--from needs a directory")?.into());
            }
            _ => bail!("unknown option {word}\n{USAGE}"),
        }
    }
    Ok(out)
}

/// Runs `keel update ARGS`.
pub(crate) fn run(args: &[&str]) -> anyhow::Result<()> {
    let host = System::new();
    match args {
        // Started by an older or this `keel` inside the update unit.
        ["apply", dir] => {
            ensure_root()?;
            apply::apply(&host, Path::new(dir), Version::own()?)
        }
        ["rollback", "--now"] => {
            ensure_root()?;
            apply::roll_back(&host, Reason::Asked)
        }
        ["rollback"] => ask_roll_back(&host, false),
        ["rollback", "--yes"] => ask_roll_back(&host, true),
        _ => update(&host, &parse(args)?),
    }
}

fn ensure_root() -> anyhow::Result<()> {
    let uid = std::fs::metadata("/proc/self").map(|m| m.uid()).ok();
    ensure!(uid == Some(0), "run this as root (sudo keel update)");
    Ok(())
}

fn update(host: &System, opts: &Options) -> anyhow::Result<()> {
    let source = match &opts.from {
        Some(dir) => Source::Directory(dir.clone()),
        None => Source::web(fetch::RELEASES_URL, true)?,
    };
    if opts.check {
        let archive = super::block_on(newest(&source, opts.version, &std::env::temp_dir()))?;
        host.out(&describe(Version::own()?, archive.version));
        return Ok(());
    }

    ensure_root()?;
    ensure_not_running(host)?;
    apply::ensure_not_interrupted(host)?;
    let releases = host.releases_dir();
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&releases)
        .with_context(|| format!("creating {}", releases.display()))?;
    release::remove_stale(&releases)?;
    let archive = super::block_on(newest(&source, opts.version, &releases))?;
    let installed = host.installed_version().unwrap_or(Version::ZERO);
    if archive.version == installed && opts.version.is_none() {
        host.out(&describe(installed, archive.version));
        return Ok(());
    }
    check_newer(archive.version, installed)?;

    let free = host.free_bytes(&releases)?;
    ensure!(
        free >= DOWNLOAD_BYTES,
        "{} MB must be free in {}; only {} MB are",
        DOWNLOAD_BYTES / 1024 / 1024,
        releases.display(),
        free / 1024 / 1024
    );
    host.out(&format!("Downloading Keelhost {}.", archive.version));
    let scratch = Scratch::new(&releases)?;
    let dir = super::block_on(unpack(&source, &archive, scratch.path()))?;
    let keel = dir.join("bundle/keel");
    ensure!(
        version_of(&keel) == Some(archive.version),
        "the new version does not run on this server, so nothing was changed"
    );
    host.out(
        "Checked. The panel is away for about a minute; your apps keep running. The update goes \
         on by itself if you get disconnected.",
    );
    let dir = dir.to_str().context("the release directory is not UTF-8")?;
    let result = in_unit(host, &keel, &["update", "apply", dir]);
    if host.is_active(UNIT) {
        // Only the watching stopped. The unit still needs the files; the
        // next update removes them.
        std::mem::forget(scratch);
    }
    result
}

fn ensure_not_running(host: &System) -> anyhow::Result<()> {
    ensure!(
        !host.is_active(UNIT),
        "an update is running. Follow it with: sudo tail -f {}",
        host.releases_dir().join(LOG).display()
    );
    Ok(())
}

fn describe(installed: Version, newest: Version) -> String {
    if newest > installed {
        format!(
            "Keelhost {newest} is out; this server runs {installed}. Install it with: sudo keel update"
        )
    } else {
        format!("Keelhost {installed} is up to date (newest release: {newest}).")
    }
}

/// An attacker who can only replay old, validly signed releases must not
/// be able to bring back a fixed hole.
fn check_newer(version: Version, installed: Version) -> anyhow::Result<()> {
    ensure!(
        version > installed,
        "{version} is not newer than the installed version {installed}. To undo the last \
         update, run: sudo keel update rollback"
    );
    Ok(())
}

/// The archive that the signed checksums of `version` (or of the newest
/// release) name for this machine.
async fn newest(
    source: &Source,
    version: Option<Version>,
    scratch: &Path,
) -> anyhow::Result<Archive> {
    signed_archive(source, version, RELEASE_KEYS, scratch).await
}

async fn signed_archive(
    source: &Source,
    version: Option<Version>,
    keys: &str,
    scratch: &Path,
) -> anyhow::Result<Archive> {
    let (sums, signature) = source.sums(version).await?;
    release::verify_signature(Path::new(SSH_KEYGEN), keys, &sums, &signature, scratch)?;
    let sums = std::str::from_utf8(&sums).context("the signed checksums are not text")?;
    let archive = release::find_archive(sums, release::arch())?;
    if let Some(wanted) = version {
        ensure!(
            archive.version == wanted,
            "asked for {wanted}, but the signed release is {}",
            archive.version
        );
    }
    Ok(archive)
}

/// Downloads and unpacks `archive` into `into`; returns its top directory.
async fn unpack(source: &Source, archive: &Archive, into: &Path) -> anyhow::Result<PathBuf> {
    let file = into.join("release.tar.gz");
    source.archive(archive, &file).await?;
    let mut tar = command("/usr/bin/tar");
    tar.args(["--extract", "--gzip", "--no-same-owner", "--file"])
        .arg(&file)
        .arg("--directory")
        .arg(into)
        .arg(archive.top_dir());
    run_command(tar, "unpacking the release")?;
    std::fs::remove_file(&file)?;
    Ok(into.join(archive.top_dir()))
}

fn ask_roll_back(host: &System, yes: bool) -> anyhow::Result<()> {
    ensure_root()?;
    ensure_not_running(host)?;
    let from = apply::previous(host)?;
    if !yes {
        eprint!(
            "Go back to Keelhost {from}? If the update changed the panel's database, the panel \
             forgets what was changed in it since. [y/N] "
        );
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        ensure!(
            matches!(answer.trim(), "y" | "Y" | "yes"),
            "stopped; nothing was changed"
        );
    }
    let keel = std::env::current_exe().context("finding the keel binary")?;
    in_unit(host, &keel, &["update", "rollback", "--now"])
}

/// Runs `keel ARGS` in its own systemd unit and shows its log until it is
/// done. The unit goes on when this process or its terminal goes away.
fn in_unit(host: &System, keel: &Path, args: &[&str]) -> anyhow::Result<()> {
    let log = host.releases_dir().join(LOG);
    std::fs::File::create(&log).with_context(|| format!("creating {}", log.display()))?;
    let mut child = command("/usr/bin/systemd-run")
        .args(["--wait", "--collect", "--quiet"])
        .arg(format!("--unit={UNIT}"))
        .arg("--description=Keelhost update")
        .arg(format!(
            "--property=StandardOutput=append:{}",
            log.display()
        ))
        .arg(format!("--property=StandardError=append:{}", log.display()))
        .arg("--")
        .arg(keel)
        .args(args)
        .stderr(Stdio::inherit())
        .spawn()
        .context("running systemd-run")?;
    let mut shown = 0;
    let status = loop {
        let done = child.try_wait()?;
        shown = show_new(&log, shown);
        if let Some(status) = done {
            break status;
        }
        std::thread::sleep(Duration::from_millis(300));
    };
    ensure!(
        status.success(),
        "it did not work; the full log is {}",
        log.display()
    );
    Ok(())
}

/// Prints what was added to `log` after byte `from`; returns the new end.
fn show_new(log: &Path, from: u64) -> u64 {
    let mut text = Vec::new();
    let read = std::fs::File::open(log).and_then(|mut f| {
        f.seek(SeekFrom::Start(from))?;
        f.read_to_end(&mut text)
    });
    match read {
        Ok(n) => {
            let _ = std::io::stderr().write_all(&text);
            from + n as u64
        }
        Err(_) => from,
    }
}
