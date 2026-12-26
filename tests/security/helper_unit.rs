//! Security regression tests for the systemd units that run the helper.
//!
//! The helper opens build contexts with `openat2` (`RESOLVE_BENEATH`, no
//! symlinks), see `bins/keelhost-helper/src/context.rs`. systemd enforces
//! `RestrictSUIDSGID=yes` with a seccomp filter that makes `openat2` fail
//! with ENOSYS, because it cannot inspect `openat2`'s mode. With that
//! setting every Git and static-site build failed on a real Ubuntu 24.04
//! server ("cannot open the build context: Function not implemented"),
//! found by the first run of the Vultr e2e workflow on 2026-12-18. These
//! tests keep the unit from combining the two again, and keep the rest of
//! its hardening in place.

// Test-only crate: panicking on unexpected values is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

fn unit(name: &str) -> Vec<(String, String)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../packaging/systemd")
        .join(name);
    let text = std::fs::read_to_string(&path).expect("read the unit");
    // A trailing backslash continues the line.
    text.replace("\\\n", " ")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with(';'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect()
}

fn values_of(name: &str, key: &str) -> Vec<String> {
    unit(name)
        .into_iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v)
        .collect()
}

fn values(key: &str) -> Vec<String> {
    values_of("keelhost-helper.service", key)
}

#[test]
fn restrict_suid_sgid_is_off_because_it_blocks_openat2() {
    for v in values("RestrictSUIDSGID") {
        let on = matches!(v.to_ascii_lowercase().as_str(), "yes" | "true" | "on" | "1");
        assert!(
            !on,
            "RestrictSUIDSGID={v} makes openat2 fail with ENOSYS; build contexts cannot be opened"
        );
    }
}

#[test]
fn the_syscall_filter_allows_openat2() {
    for v in values("SystemCallFilter") {
        if let Some(denied) = v.strip_prefix('~') {
            assert!(
                !denied
                    .split_whitespace()
                    .any(|s| s == "openat2" || s == "@file-system"),
                "SystemCallFilter={v} denies openat2"
            );
        }
    }
}

#[test]
fn the_rest_of_the_hardening_stays() {
    let expect = [
        ("NoNewPrivileges", "yes"),
        ("ProtectSystem", "strict"),
        ("ProtectHome", "yes"),
        ("PrivateDevices", "yes"),
        ("MemoryDenyWriteExecute", "yes"),
        ("SystemCallFilter", "@system-service"),
    ];
    for (key, value) in expect {
        assert!(
            values(key).iter().any(|v| v == value),
            "{key}={value} is missing from the helper unit"
        );
    }
    let caps = values("CapabilityBoundingSet").join(" ");
    assert!(
        !caps.is_empty(),
        "the helper unit must set a capability bounding set"
    );
    assert!(
        !caps.contains("CAP_FSETID") && !caps.contains("CAP_SYS_ADMIN"),
        "bounding set grew: {caps}"
    );
}

/// The volume unit is the only one that may mount. It gets what mounting and
/// enlarging a mounted ext4 need, and nothing else.
#[test]
fn the_volume_unit_can_mount_and_resize_but_no_more() {
    let values = |key| values_of("keelhost-volumes.service", key);
    assert_eq!(
        values("CapabilityBoundingSet"),
        ["CAP_SYS_ADMIN CAP_SYS_RESOURCE"]
    );
    assert_eq!(values("SystemCallFilter"), ["@system-service @mount"]);
    assert_eq!(values("NoNewPrivileges"), ["yes"]);
    assert_eq!(values("MemoryDenyWriteExecute"), ["yes"]);
    assert_eq!(values("StartLimitIntervalSec"), ["0"]);
    let start = values("ExecStart");
    assert_eq!(start.len(), 1);
    assert!(
        start[0].starts_with("/usr/lib/keelhost/keelhost-helper mount-volumes "),
        "it runs one fixed command: {start:?}"
    );
}

/// The panel's user must not be able to write the firewall's saved rules,
/// and the service, the boot unit and `keel` must mean the same directory.
#[test]
fn firewall_rules_live_in_one_directory_for_root_only() {
    const DIR: &str = "/var/lib/keelhost-firewall";
    let flag = format!("--firewall-dir {DIR}");
    assert!(values("ExecStart").iter().any(|v| v.contains(&flag)));
    assert_eq!(values("StateDirectory"), ["keelhost-firewall"]);
    assert_eq!(values("StateDirectoryMode"), ["0700"]);
    let boot = unit("keelhost-hostfw.service");
    let has = |key: &str, part: &str| boot.iter().any(|(k, v)| k == key && v.contains(part));
    assert!(has("ExecStart", &format!("firewall load {flag}")));
    assert!(has("Before", "network-pre.target"));
    assert!(
        !boot.iter().any(|(k, _)| k == "ExecStop"),
        "stopping the boot unit must not open the server"
    );
    let keel = Path::new(env!("CARGO_MANIFEST_DIR")).join("../bins/keel/src/main.rs");
    let keel = std::fs::read_to_string(keel).expect("read keel");
    assert!(keel.contains(&format!("FIREWALL_DIR: &str = \"{DIR}\"")));
}
